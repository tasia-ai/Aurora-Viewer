//! Ordered material-page planning and browser material bindings. The scene
//! pipeline remains gated until its matching shader and resources are wired.
//!
//! A plan is a snapshot: rebuild it and its bind groups after texture table
//! maintenance, compaction, or a sampler change. Draws must use the same
//! record and texture snapshots used to make it.

use super::{LAYER_BITS, TextureTable};
use crate::types::{DrawCmd, DrawRecord};
use std::ops::Range;

/// Direct indexed draws retain the record in the instance index without the
/// optional indirect-first-instance feature. Reject overflow before encoding.
#[derive(Debug, PartialEq, Eq)]
pub struct DirectDraw {
    pub indices: Range<u32>,
    pub base_vertex: i32,
    pub instances: Range<u32>,
}

impl DirectDraw {
    /// The caller sets the pipeline, buffers and material group first.
    pub fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.draw_indexed(self.indices.clone(), self.base_vertex, self.instances.clone());
    }
}

pub fn direct_draw(draw: &DrawCmd) -> Option<DirectDraw> {
    Some(DirectDraw {
        indices: draw.first_index..draw.first_index.checked_add(draw.index_count)?,
        base_vertex: draw.base_vertex,
        instances: draw.record..draw.record.checked_add(1)?,
    })
}

#[cfg(test)]
mod direct_draw_tests {
    use super::*;

    #[test]
    fn portable_scene_requires_all_four_bind_groups() {
        assert_eq!(
            check_scene_groups(3),
            Err(Error::InsufficientBindGroups { available: 3, required: 4 })
        );
        assert_eq!(check_scene_groups(4), Ok(()));
    }

    #[test]
    fn probe_layers_are_bounded_without_truncating_the_request() {
        assert_eq!(check_probe_layers(256, 42), Ok(()));
        assert_eq!(
            check_probe_layers(256, 43),
            Err(Error::InsufficientProbeLayers {
                available: 256,
                required: 258,
            })
        );
        assert_eq!(
            check_probe_layers(5, 1),
            Err(Error::InsufficientProbeLayers { available: 5, required: 6 })
        );
        assert_eq!(check_probe_layers(256, 0), Err(Error::InvalidPlan));
        assert_eq!(check_probe_layers(u32::MAX, u32::MAX), Err(Error::InvalidPlan));
    }

    #[test]
    fn preserves_record_and_geometry_and_rejects_overflow() {
        let mut draw = DrawCmd {
            index_count: 6,
            first_index: 7,
            base_vertex: -2,
            record: 42,
            bounds: [0.0; 4],
        };
        assert_eq!(
            direct_draw(&draw),
            Some(DirectDraw {
                indices: 7..13,
                base_vertex: -2,
                instances: 42..43
            })
        );
        draw.record = u32::MAX;
        assert_eq!(direct_draw(&draw), None);
        draw.record = 0;
        draw.first_index = u32::MAX;
        assert_eq!(direct_draw(&draw), None);
    }
}

/// One page per material channel, in `DrawRecord::tex` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaterialPages(pub [u32; 4]);

/// Snapshot of the pages and layers needed by one environment draw. Pages
/// are deduplicated in first-use order; the caller must budget the entire
/// pipeline before creating a matching layout.
#[derive(Debug, PartialEq, Eq)]
pub struct EnvironmentPages {
    pub pages: Vec<u32>,
    /// For each requested slot, (index into `pages`, array layer).
    pub locations: Vec<(u32, u32)>,
}

/// Texture slots read by sky_pixel: white fallback, sun, moon, rainbow and
/// halo. Capture all four dynamic fields even when their effect is disabled:
/// they can become visible when the frame parameters change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkySlots {
    pub sun: u32,
    pub moon: u32,
    pub rainbow: u32,
    pub halo: u32,
}

/// A frame-bound sky environment plan; the native star buffer and Milky Way
/// texture are separate group-0 resources and are not represented here.
#[derive(Debug, PartialEq, Eq)]
pub struct SkyResources {
    pub frame: u64,
    pub slots: [u32; 5],
    pub pages: EnvironmentPages,
}

impl SkyResources {
    pub fn validate(&self, frame: u64, textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
        if self.frame != frame {
            return Err(Error::InvalidFrame);
        }
        unified_budget(self.pages.pages.len(), textures, samplers, bindings)
    }

    /// Generate the real sky entry points against the captured unified group.
    /// Material locations still include slot 4, as required by the shared
    /// scene module's rez helper even though the sky does not call it.
    pub fn scene_wgsl(&self, material_locations: &[(u32, u32)]) -> Result<String, Error> {
        let environment = unified_environment_shader(&self.slots, &self.pages)?;
        scene_wgsl(&environment, material_locations)
    }
}

/// Plan against the same material/environment budget as the portable scene.
/// The limits are the resources remaining after every other sky binding,
/// including the integer Milky Way texture, has been accounted for.
#[allow(clippy::too_many_arguments)]
pub fn sky_resources(
    frame: u64,
    expected_frame: u64,
    sky: SkySlots,
    locations: &[u32],
    allocated: impl Fn(u32) -> bool,
    page_present: impl Fn(u32) -> bool,
    textures: u32,
    samplers: u32,
    bindings: u32,
) -> Result<SkyResources, Error> {
    if frame != expected_frame {
        return Err(Error::InvalidFrame);
    }
    let slots = [0, sky.sun, sky.moon, sky.rainbow, sky.halo];
    for &slot in &slots {
        if !allocated(slot) {
            return Err(Error::UnresolvedSlot(slot));
        }
    }
    let pages = environment_pages(&slots, locations, u32::MAX)?;
    unified_budget(pages.pages.len(), textures, samplers, bindings)?;
    for &page in &pages.pages {
        if !page_present(page) {
            return Err(Error::MissingPage(page));
        }
    }
    Ok(SkyResources { frame, slots, pages })
}

/// One PBR terrain draw's paint map and four material records. Channel order
/// is base colour, normal, metallic-roughness, emissive, as in env.wgsl.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainResources {
    pub slots: [u32; 17],
    /// Binding index and array layer, in the same order as `slots`.
    pub locations: [(u32, u32); 17],
    pub pages: Vec<u32>,
}

#[cfg(any(test, target_arch = "wasm32"))]
fn classic_terrain_slots(slots: &[u32]) -> Result<Vec<u32>, Error> {
    if slots.len() != 4 {
        return Err(Error::InvalidPlan);
    }
    let mut padded = vec![0; 17];
    padded[1..5].copy_from_slice(slots);
    Ok(padded)
}

/// Complete sampled slots for a lit PBR terrain draw, captured with its frame.
/// The first 17 entries retain the terrain mapping order; the remainder
/// covers the dynamically indexed projector and snow paths and white fallback.
#[derive(Debug, PartialEq, Eq)]
pub struct LitTerrainResources {
    pub frame: u64,
    pub slots: Vec<u32>,
    pub pages: EnvironmentPages,
}

impl LitTerrainResources {
    /// Validate against the frame being submitted and the limits left after
    /// the other shader groups. Call before creating any terrain GPU objects.
    pub fn validate(&self, frame: u64, textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
        if self.frame != frame {
            return Err(Error::InvalidFrame);
        }
        unified_budget(self.pages.pages.len(), textures, samplers, bindings)
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
fn lit_terrain_resources(
    frame: u64,
    expected_frame: u64,
    terrain: &[u32],
    projectors: &[Option<u32>],
    snow: &[u32],
    locations: &[u32],
    allocated: impl Fn(u32) -> bool,
    page_present: impl Fn(u32) -> bool,
    textures: u32,
    samplers: u32,
    bindings: u32,
) -> Result<LitTerrainResources, Error> {
    if frame != expected_frame {
        return Err(Error::InvalidFrame);
    }
    if terrain.len() != 17 {
        return Err(Error::InvalidPlan);
    }
    let mut slots = terrain.to_vec();
    slots.push(0);
    slots.extend(projectors.iter().flatten().copied());
    slots.extend_from_slice(snow);
    for &slot in &slots {
        if !allocated(slot) {
            return Err(Error::UnresolvedSlot(slot));
        }
    }
    let pages = environment_pages(&slots, locations, u32::MAX)?;
    // The unified group reserves four material textures and one sampler.
    unified_budget(pages.pages.len(), textures, samplers, bindings)?;
    for &page in &pages.pages {
        if !page_present(page) {
            return Err(Error::MissingPage(page));
        }
    }
    Ok(LitTerrainResources { frame, slots, pages })
}

#[derive(Debug, PartialEq, Eq)]
pub struct TerrainBatch {
    pub draws: Range<usize>,
    pub resources: TerrainResources,
}

/// Draw commands and resource mappings captured together, never reconstructed
/// from the live record store or texture table during submission.
#[derive(Debug)]
pub struct TerrainPlan {
    pub frame: u64,
    pub draws: Vec<DrawCmd>,
    pub batches: Vec<TerrainBatch>,
    pub terrain_offset: usize,
}

#[cfg(any(test, target_arch = "wasm32"))]
fn captured_terrain_plan(
    frame: u64,
    draws: &[DrawCmd],
    captured: &[LitTerrainResources],
    terrain_offset: usize,
) -> Result<TerrainPlan, Error> {
    let end = terrain_offset.checked_add(draws.len()).ok_or(Error::InvalidPlan)?;
    let entries = captured.get(terrain_offset..end).ok_or(Error::InvalidPlan)?;
    let mut batches: Vec<TerrainBatch> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.frame != frame {
            return Err(Error::InvalidFrame);
        }
        let slots: [u32; 17] = entry
            .slots
            .get(..17)
            .ok_or(Error::InvalidPlan)?
            .try_into()
            .map_err(|_| Error::InvalidPlan)?;
        let locations: [(u32, u32); 17] = entry
            .pages
            .locations
            .get(..17)
            .ok_or(Error::InvalidPlan)?
            .try_into()
            .map_err(|_| Error::InvalidPlan)?;
        // Terrain pages precede all lighting pages in the captured list.
        let page_count = locations
            .iter()
            .map(|(page, _)| *page as usize + 1)
            .max()
            .ok_or(Error::InvalidPlan)?;
        let pages = entry.pages.pages.get(..page_count).ok_or(Error::InvalidPlan)?.to_vec();
        let resources = TerrainResources { slots, locations, pages };
        if let Some(last) = batches.last_mut() {
            if last.resources == resources && entries[index - 1] == *entry {
                last.draws.end += 1;
                continue;
            }
        }
        batches.push(TerrainBatch {
            draws: index..index + 1,
            resources,
        });
    }
    terrain_direct_draws(draws, &batches)?;
    Ok(TerrainPlan {
        frame,
        draws: draws.to_vec(),
        batches,
        terrain_offset,
    })
}

/// Validate the complete ordered submission before starting a render pass.
/// A malformed batch must never cause a partially rendered terrain.
pub fn terrain_direct_draws(draws: &[DrawCmd], batches: &[TerrainBatch]) -> Result<Vec<DirectDraw>, Error> {
    let mut next = 0;
    for batch in batches {
        if batch.draws.start != next || batch.draws.end <= next || batch.draws.end > draws.len() {
            return Err(Error::InvalidPlan);
        }
        next = batch.draws.end;
    }
    if next != draws.len() {
        return Err(Error::InvalidPlan);
    }
    draws.iter().map(|draw| direct_draw(draw).ok_or(Error::InvalidPlan)).collect()
}

/// One terrain pipeline and its snapshot-specific bindings. The frame and
/// records groups and vertex/index buffers are set by the caller.
struct TerrainSubmissionBatch {
    draws: Range<usize>,
    bindings: TerrainBindings,
    pipeline: wgpu::RenderPipeline,
}

/// Ordered direct draws with matching, snapshot-specific pipelines and groups.
pub struct TerrainSubmission {
    frame: u64,
    draws: Vec<DirectDraw>,
    batches: Vec<TerrainSubmissionBatch>,
}

impl TerrainSubmission {
    /// Bindings and pipelines must be built in plan order from the same
    /// snapshot; keep that snapshot's scene alive for the entire pass.
    pub fn new(
        device: &wgpu::Device,
        frame: u64,
        draws: &[DrawCmd],
        plan: &[TerrainBatch],
        resources: Vec<(TerrainBindings, wgpu::RenderPipeline)>,
        textures: u32,
        samplers: u32,
    ) -> Result<Self, Error> {
        if resources.iter().any(|(bindings, _)| bindings.frame != frame) {
            return Err(Error::InvalidFrame);
        }
        let limits = device.limits();
        for (bindings, _) in &resources {
            unified_budget(
                bindings.materials.environment.len(),
                textures.min(limits.max_sampled_textures_per_shader_stage),
                samplers.min(limits.max_samplers_per_shader_stage),
                limits.max_bindings_per_bind_group,
            )?;
        }
        let draws = terrain_direct_draws(draws, plan)?;
        if resources.len() != plan.len()
            || plan
                .iter()
                .zip(&resources)
                .any(|(batch, (bindings, _))| !bindings.matches_submission(&batch.resources))
        {
            return Err(Error::InvalidPlan);
        }
        let batches = plan
            .iter()
            .zip(resources)
            .map(|(batch, (bindings, pipeline))| TerrainSubmissionBatch {
                draws: batch.draws.clone(),
                bindings,
                pipeline,
            })
            .collect();
        Ok(Self { frame, draws, batches })
    }

    pub fn encode(&self, frame: u64, pass: &mut wgpu::RenderPass<'_>) -> Result<(), Error> {
        if self.frame != frame {
            return Err(Error::InvalidFrame);
        }
        for batch in &self.batches {
            pass.set_pipeline(&batch.pipeline);
            pass.set_bind_group(2, &batch.bindings.group, &[]);
            pass.set_bind_group(3, &batch.bindings.mapping_group, &[]);
            for draw in &self.draws[batch.draws.clone()] {
                draw.encode(pass);
            }
        }
        Ok(())
    }
}

/// Plan only adjacent identical resource mappings. Each batch can supply its
/// slots and pages to the environment binding/shader machinery. This is not
/// a terrain render pass; all inputs must be from the same texture snapshot.
#[allow(clippy::too_many_arguments)]
pub fn terrain_pbr_batches(
    draws: &[DrawCmd],
    records: &[DrawRecord],
    locations: &[u32],
    allocated: impl Fn(u32) -> bool,
    page_present: impl Fn(u32) -> bool,
    textures: u32,
    samplers: u32,
    bindings: u32,
) -> Result<Vec<TerrainBatch>, Error> {
    terrain_pbr_batches_with(
        draws,
        |id| records.get(id as usize).map(|record| (record.tex, record.flags[2])),
        locations,
        allocated,
        page_present,
        textures,
        samplers,
        bindings,
    )
}

#[allow(clippy::too_many_arguments)]
fn terrain_pbr_batches_with(
    draws: &[DrawCmd],
    mut record: impl FnMut(u32) -> Option<([u32; 4], u32)>,
    locations: &[u32],
    allocated: impl Fn(u32) -> bool,
    page_present: impl Fn(u32) -> bool,
    textures: u32,
    samplers: u32,
    bindings: u32,
) -> Result<Vec<TerrainBatch>, Error> {
    let mut batches: Vec<TerrainBatch> = Vec::new();
    for (index, draw) in draws.iter().enumerate() {
        let (layers, paint) = record(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
        let mut slots = [0; 17];
        // terrain_mix_weights uses the alpha ramp when the paint map is absent.
        slots[0] = if paint == 0 { 6 } else { paint };
        for (i, id) in layers.into_iter().enumerate() {
            let (channels, _) = record(id).ok_or(Error::RecordOutOfRange(id))?;
            slots[1 + i * 4..1 + (i + 1) * 4].copy_from_slice(&channels);
        }
        for &slot in &slots {
            if !allocated(slot) {
                return Err(Error::UnresolvedSlot(slot));
            }
        }
        let plan = environment_pages(&slots, locations, textures)?;
        environment_budget(plan.pages.len(), textures, samplers, bindings)?;
        for &page in &plan.pages {
            if !page_present(page) {
                return Err(Error::MissingPage(page));
            }
        }
        let mapped = plan.locations.try_into().map_err(|_| Error::InvalidPlan)?;
        let resources = TerrainResources {
            slots,
            locations: mapped,
            pages: plan.pages,
        };
        match batches.last_mut() {
            Some(batch) if batch.resources == resources => batch.draws.end = index + 1,
            _ => batches.push(TerrainBatch {
                draws: index..index + 1,
                resources,
            }),
        }
    }
    Ok(batches)
}

/// Dynamic slots from the lists and parameters handed to one view.
/// Particle order and light indices are retained; lights without a projector
/// have no texture. Terrain entries retain draw order.
#[derive(Debug, PartialEq, Eq)]
pub struct DynamicSlots {
    pub particles: Vec<u32>,
    pub projectors: Vec<Option<u32>>,
    /// Texture slots for each classic and PBR terrain draw, in draw order.
    pub terrain: Vec<Vec<u32>>,
    pub sky: Vec<u32>,
    pub water: Vec<u32>,
    pub snow: Vec<u32>,
}

impl DynamicSlots {
    pub fn collect(particles: &[crate::types::ParticleInstance], lights: &[crate::types::PointLight]) -> Self {
        Self {
            particles: particles.iter().map(|p| p.texture).collect(),
            projectors: lights.iter().map(|l| l.projector.map(|p| p.texture)).collect(),
            terrain: Vec::new(),
            sky: Vec::new(),
            water: Vec::new(),
            snow: Vec::new(),
        }
    }

    /// Include every projector potentially sampled by a lit draw and the
    /// particles in that draw's instance range, without changing draw order.
    pub fn for_draw(&self, particles: Range<usize>, include_projectors: bool) -> Result<Vec<u32>, Error> {
        let instances = self.particles.get(particles).ok_or(Error::InvalidDraw)?;
        let mut slots = instances.to_vec();
        if include_projectors {
            slots.extend(self.projectors.iter().flatten().copied());
        }
        Ok(slots)
    }
}

/// Match the packed snow slots consumed by `snow_cover_lit` in env.wgsl.
#[cfg(any(test, target_arch = "wasm32"))]
fn snow_slots(packed: u32) -> Vec<u32> {
    [packed % 4096, packed / 4096].into_iter().filter(|&slot| slot != 0).collect()
}

/// Validate actual allocated slots, rather than accepting a stale zeroed
/// location as page zero. Location zero itself is valid for an allocated slot.
#[cfg(any(test, target_arch = "wasm32"))]
fn validate_dynamic_slots(slots: &DynamicSlots, allocated: impl Fn(u32) -> bool) -> Result<(), Error> {
    for slot in slots
        .particles
        .iter()
        .copied()
        .chain(slots.projectors.iter().flatten().copied())
        .chain(slots.terrain.iter().flatten().copied())
        .chain(slots.sky.iter().copied())
        .chain(slots.water.iter().copied())
        .chain(slots.snow.iter().copied())
    {
        if !allocated(slot) {
            return Err(Error::UnresolvedSlot(slot));
        }
    }
    Ok(())
}

#[cfg(test)]
mod dynamic_slot_tests {
    use super::*;

    #[test]
    fn draw_slots_preserve_instances_and_all_projectors() {
        let particles = [
            crate::types::ParticleInstance {
                texture: 7,
                ..Default::default()
            },
            crate::types::ParticleInstance {
                texture: 2,
                ..Default::default()
            },
            crate::types::ParticleInstance {
                texture: 7,
                ..Default::default()
            },
        ];
        let slots = DynamicSlots::collect(&particles, &[]);
        let slots = DynamicSlots {
            projectors: vec![None, Some(9), Some(2)],
            ..slots
        };
        assert_eq!(slots.for_draw(1..3, true), Ok(vec![2, 7, 9, 2]));
        assert_eq!(slots.for_draw(0..1, false), Ok(vec![7]));
        assert_eq!(slots.for_draw(0..4, true), Err(Error::InvalidDraw));
    }

    #[test]
    fn missing_slot_fails_even_when_location_would_be_zero() {
        let slots = DynamicSlots {
            particles: vec![0, 3],
            projectors: vec![Some(5)],
            terrain: vec![],
            sky: vec![],
            water: vec![],
            snow: vec![],
        };
        assert_eq!(validate_dynamic_slots(&slots, |s| s != 3), Err(Error::UnresolvedSlot(3)));
        assert_eq!(validate_dynamic_slots(&slots, |s| s != 5), Err(Error::UnresolvedSlot(5)));
        assert_eq!(validate_dynamic_slots(&slots, |_| true), Ok(()));
    }

    #[test]
    fn environment_slots_are_checked_alongside_dynamic_slots() {
        let slots = DynamicSlots {
            particles: vec![],
            projectors: vec![],
            terrain: vec![vec![6, 12], vec![13]],
            sky: vec![14],
            water: vec![0, 15],
            snow: vec![16, 17],
        };
        for missing in [0, 6, 12, 13, 14, 15, 16, 17] {
            assert_eq!(
                validate_dynamic_slots(&slots, |s| s != missing),
                Err(Error::UnresolvedSlot(missing))
            );
        }
        assert_eq!(validate_dynamic_slots(&slots, |_| true), Ok(()));
    }

    #[test]
    fn packed_snow_slots_are_independent_and_zero_is_absent() {
        assert_eq!(snow_slots(0), Vec::<u32>::new());
        assert_eq!(snow_slots(8), vec![8]);
        assert_eq!(snow_slots(9 * 4096), vec![9]);
        assert_eq!(snow_slots(9 * 4096 + 8), vec![8, 9]);
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn water_environment_slots(slots: &DynamicSlots) -> Vec<u32> {
    let mut result = vec![0];
    for slot in slots
        .water
        .iter()
        .chain(&slots.sky)
        .copied()
        .chain(slots.projectors.iter().flatten().copied())
        .chain(slots.snow.iter().copied())
    {
        if !result.contains(&slot) {
            result.push(slot);
        }
    }

    result
}

#[cfg(test)]
#[test]
fn water_snapshot_preserves_order_and_refuses_stale_or_invalid_draws() {
    let draw = |first_index, record| DrawCmd {
        index_count: 3,
        first_index,
        base_vertex: -2,
        record,
        bounds: [0.0; 4],
    };
    let plan = WaterPlan {
        frame: 9,
        draws: vec![draw(6, 2), draw(0, 1), draw(6, 2)],
    };
    let direct = plan.direct_draws(9, 9, 3).unwrap();
    assert_eq!(direct.iter().map(|d| d.indices.clone()).collect::<Vec<_>>(), vec![6..9, 0..3, 6..9]);
    assert_eq!(
        direct.iter().map(|d| d.instances.clone()).collect::<Vec<_>>(),
        vec![2..3, 1..2, 2..3]
    );
    assert_eq!(plan.direct_draws(10, 9, 3), Err(Error::InvalidFrame));
    assert_eq!(plan.direct_draws(9, 8, 3), Err(Error::InvalidDraw));
    assert_eq!(plan.direct_draws(9, 9, 2), Err(Error::InvalidDraw));
    let overflow = WaterPlan {
        frame: 9,
        draws: vec![draw(u32::MAX, 0)],
    };
    assert_eq!(overflow.direct_draws(9, u64::MAX, 3), Err(Error::InvalidDraw));
}

/// Ordered water geometry captured with the environment pages of one frame.
#[derive(Debug)]
pub struct WaterPlan {
    pub frame: u64,
    pub draws: Vec<DrawCmd>,
}

impl WaterPlan {
    pub fn direct_draws(&self, frame: u64, index_count: u64, record_count: usize) -> Result<Vec<DirectDraw>, Error> {
        if self.frame != frame {
            return Err(Error::InvalidFrame);
        }
        self.draws
            .iter()
            .map(|draw| {
                let direct = direct_draw(draw).ok_or(Error::InvalidDraw)?;
                if u64::from(direct.indices.end) > index_count || draw.record as usize >= record_count {
                    return Err(Error::InvalidDraw);
                }
                Ok(direct)
            })
            .collect()
    }
}

#[cfg(test)]
#[test]
fn water_captures_unique_environment_slots_including_white() {
    let slots = DynamicSlots {
        particles: vec![99],
        projectors: vec![None, Some(7)],
        terrain: vec![],
        sky: vec![0, 3, 7],
        water: vec![5, 3],
        snow: vec![8, 5],
    };
    assert_eq!(water_environment_slots(&slots), vec![0, 5, 3, 7, 8]);
    let pages = environment_pages(&water_environment_slots(&slots), &[0, 0, 0, 3, 0, 65538, 0, 65539, 4], 2).unwrap();
    assert_eq!(pages.pages, vec![0, 1]);
    assert_eq!(pages.locations, vec![(0, 0), (1, 2), (0, 3), (1, 3), (0, 4)]);
}

/// Owned texture locations and page views from the same frame as the lists.
/// This snapshot is not yet a complete environment snapshot: other passes and
/// secondary views still need their own slot collection.
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
pub(crate) struct DynamicFrame {
    pub frame: u64,
    pub slots: DynamicSlots,
    pub locations: Vec<u32>,
    pub pages: Vec<(u32, wgpu::TextureView)>,
    pub sampler: wgpu::Sampler,
    pub sky: SkyResources,
    pub lit_terrain: Vec<LitTerrainResources>,
    pub terrain_classic: TerrainPlan,
    pub terrain_pbr: TerrainPlan,
    pub terrain_mask: TerrainPlan,
    pub water: WaterPlan,
}

/// Resolve the actual slots used by a terrain, sky, or water draw. A draw
/// that exceeds the remaining budget must be split or refused, never
/// silently mapped to a different texture.
pub fn environment_pages(slots: &[u32], locations: &[u32], remaining_textures: u32) -> Result<EnvironmentPages, Error> {
    let mut pages = Vec::new();
    let mut resolved = Vec::with_capacity(slots.len());
    for &slot in slots {
        let location = *locations.get(slot as usize).ok_or(Error::SlotOutOfRange(slot))?;
        let page = location >> LAYER_BITS;
        let layer = location & ((1 << LAYER_BITS) - 1);
        let index = match pages.iter().position(|&existing| existing == page) {
            Some(index) => index,
            None => {
                pages.push(page);
                pages.len() - 1
            }
        };
        resolved.push((index as u32, layer));
    }
    if pages.len() > remaining_textures as usize {
        return Err(Error::InsufficientSampledTextures {
            available: remaining_textures,
            required: pages.len() as u32,
        });
    }
    Ok(EnvironmentPages {
        pages,
        locations: resolved,
    })
}

/// A draw-specific environment layout and shader. Rebuild whenever the
/// texture table or the set of slots used by the draw changes.
pub struct EnvironmentBindings {
    pub layout: wgpu::BindGroupLayout,
    pub group: wgpu::BindGroup,
    pub shader: String,
    pub plan: EnvironmentPages,
}

fn environment_budget(pages: usize, textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
    if pages > textures as usize {
        return Err(Error::InsufficientSampledTextures {
            available: textures,
            required: pages as u32,
        });
    }
    if samplers == 0 {
        return Err(Error::InsufficientSamplers);
    }
    let required = u32::try_from(pages).ok().and_then(|n| n.checked_add(1)).ok_or(Error::InvalidPlan)?;
    if required > bindings {
        return Err(Error::InsufficientBindings {
            available: bindings,
            required,
        });
    }
    Ok(())
}

/// Generate static page accesses, not a feature-gated binding array. The
/// slot-to-layer mapping is embedded in the same snapshot as the bind group.
fn environment_shader(slots: &[u32], plan: &EnvironmentPages, group: u32) -> Result<String, Error> {
    if slots.len() != plan.locations.len() {
        return Err(Error::InvalidPlan);
    }
    let mut source = String::new();
    for i in 0..plan.pages.len() {
        source.push_str(&format!("@group({group}) @binding({i}) var env_page_{i}: texture_2d_array<f32>;\n"));
    }
    source.push_str(&format!(
        "@group({group}) @binding({}) var env_sampler: sampler;\n",
        plan.pages.len()
    ));
    for (name, args, sample) in [
        ("env_sample_level", "lod: f32", "textureSampleLevel"),
        (
            "env_sample_grad_with_sampler",
            "gx: vec2<f32>, gy: vec2<f32>, image_sampler: sampler",
            "textureSampleGrad",
        ),
    ] {
        source.push_str(&format!(
            "fn {name}(slot: u32, uv: vec2<f32>, {args}) -> vec4<f32> {{\n switch slot {{\n"
        ));
        let mut seen = Vec::new();
        for (&slot, &(page, layer)) in slots.iter().zip(&plan.locations) {
            if page as usize >= plan.pages.len() {
                return Err(Error::InvalidPlan);
            }
            if let Some((_, old)) = seen.iter().find(|(s, _)| *s == slot) {
                if *old != (page, layer) {
                    return Err(Error::InvalidPlan);
                }
                continue;
            }
            seen.push((slot, (page, layer)));
            let tail = if sample == "textureSampleLevel" {
                "env_sampler, uv, LAYER, lod"
            } else {
                "image_sampler, uv, LAYER, gx, gy"
            };
            let tail = tail.replace("LAYER", &format!("{layer}u"));
            source.push_str(&format!(" case {slot}u: {{ return {sample}(env_page_{page}, {tail}); }}\n"));
        }
        source.push_str(" default: { return vec4<f32>(1.0, 0.0, 1.0, 1.0); }\n }\n}\n");
    }
    for (name, result, expression, fallback) in [
        ("env_levels", "f32", "f32(textureNumLevels(PAGE)) - 1.0", "0.0"),
        (
            "env_dimensions",
            "vec2<f32>",
            "vec2<f32>(textureDimensions(PAGE))",
            "vec2<f32>(1.0)",
        ),
    ] {
        source.push_str(&format!("fn {name}(slot: u32) -> {result} {{\n switch slot {{\n"));
        let mut seen = Vec::new();
        for (&slot, &(page, _)) in slots.iter().zip(&plan.locations) {
            if seen.contains(&slot) {
                continue;
            }
            seen.push(slot);
            let value = expression.replace("PAGE", &format!("env_page_{page}"));
            source.push_str(&format!(" case {slot}u: {{ return {value}; }}\n"));
        }
        source.push_str(&format!(" default: {{ return {fallback}; }}\n }}\n}}\n"));
    }
    source.push_str("fn env_sample_grad(slot: u32, uv: vec2<f32>, gx: vec2<f32>, gy: vec2<f32>) -> vec4<f32> { return env_sample_grad_with_sampler(slot, uv, gx, gy, env_sampler); }\n");
    source.push_str("fn env_sample(slot: u32, uv: vec2<f32>) -> vec4<f32> { let bias = exp2(frame.tex_lod.x); return env_sample_grad(slot, uv, dpdx(uv) * bias, dpdy(uv) * bias); }\n");
    Ok(source)
}

/// Adapt the real environment shader, leaving native shader text untouched.
pub fn portable_environment_wgsl(shader: &str) -> String {
    shader
        .replace("sample_tex_grad_with_sampler(", "env_sample_grad_with_sampler(")
        .replace("sample_tex_grad(", "env_sample_grad(")
        .replace("sample_tex_level(", "env_sample_level(")
        .replace("sample_tex(", "env_sample(")
}

impl EnvironmentBindings {
    /// Budgets are what remains after every other resource in this pipeline.
    /// All referenced pages are resolved before any GPU object is created.
    pub fn new(
        device: &wgpu::Device,
        table: &TextureTable,
        slots: &[u32],
        group_index: u32,
        textures: u32,
        samplers: u32,
    ) -> Result<Self, Error> {
        let limits = device.limits();
        if group_index >= limits.max_bind_groups {
            return Err(Error::InvalidPlan);
        }
        for &slot in slots {
            if !table.store.slots.get(slot as usize).is_some_and(Option::is_some) {
                return Err(Error::UnresolvedSlot(slot));
            }
        }
        let textures = textures.min(limits.max_sampled_textures_per_shader_stage);
        let plan = environment_pages(slots, &table.store.loc, textures)?;
        environment_budget(
            plan.pages.len(),
            textures,
            samplers.min(limits.max_samplers_per_shader_stage),
            limits.max_bindings_per_bind_group,
        )?;
        let shader = environment_shader(slots, &plan, group_index)?;
        let views = plan
            .pages
            .iter()
            .map(|&page| table.store.page(page).map(|p| &p.view).ok_or(Error::MissingPage(page)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut layouts: Vec<_> = (0..views.len())
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding: binding as u32,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        layouts.push(wgpu::BindGroupLayoutEntry {
            binding: views.len() as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable environment pages"),
            entries: &layouts,
        });
        let mut entries: Vec<_> = views
            .iter()
            .enumerate()
            .map(|(binding, view)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: wgpu::BindingResource::TextureView(view),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: views.len() as u32,
            resource: wgpu::BindingResource::Sampler(&table.sampler),
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable environment pages"),
            layout: &layout,
            entries: &entries,
        });
        Ok(Self {
            layout,
            group,
            shader,
            plan,
        })
    }
}

/// Draw-specific terrain resources. The mapping uniform and page bindings
/// must be rebuilt together after any texture-table maintenance.
pub struct TerrainBindings {
    pub materials: Bindings,
    pub group: wgpu::BindGroup,
    pub mapping_layout: wgpu::BindGroupLayout,
    pub mapping_group: wgpu::BindGroup,
    /// Append to the adapted environment shader. `terrain_sample` must call
    /// `terrain_mapped_sample` instead of `env_sample_grad`.
    pub mapping_shader: String,
    resources: TerrainResources,
    frame: u64,
    environment_group_index: u32,
    mapping_group_index: u32,
}

#[cfg(any(test, target_arch = "wasm32"))]
const TERRAIN_MAPPING_ENTRIES: usize = 17;
#[cfg(any(test, target_arch = "wasm32"))]
const TERRAIN_MAPPING_BYTES: usize = TERRAIN_MAPPING_ENTRIES * std::mem::size_of::<[u32; 4]>();
// Group 3 binding 0 belongs to native shadow/rain entry points in the same
// module; binding 6 is the portable material layer uniform.
#[cfg(any(test, target_arch = "wasm32"))]
const TERRAIN_MAPPING_BINDING: u32 = 7;

// Reject incomplete or oversized plans instead of silently truncating a zip.
#[cfg(any(test, target_arch = "wasm32"))]
fn terrain_mapping(slots: &[u32], locations: &[(u32, u32)]) -> Result<[[u32; 4]; TERRAIN_MAPPING_ENTRIES], Error> {
    if slots.len() != TERRAIN_MAPPING_ENTRIES || locations.len() != TERRAIN_MAPPING_ENTRIES {
        return Err(Error::InvalidPlan);
    }
    let mut mapping = [[u32::MAX, u32::MAX, u32::MAX, 0]; TERRAIN_MAPPING_ENTRIES];
    for (entry, (&slot, &(page, layer))) in mapping.iter_mut().zip(slots.iter().zip(locations)) {
        *entry = [slot, page, layer, 1];
    }
    Ok(mapping)
}

impl TerrainBindings {
    fn matches_submission(&self, resources: &TerrainResources) -> bool {
        terrain_submission_bindings_match(resources, &self.resources, self.environment_group_index, self.mapping_group_index)
    }

    /// Build from the captured draw, page views and sampler, never the live table.
    #[cfg(target_arch = "wasm32")]
    #[allow(clippy::too_many_arguments, dead_code)]
    pub(crate) fn new(
        device: &wgpu::Device,
        snapshot: &DynamicFrame,
        frame: u64,
        terrain_index: usize,
        resources: &TerrainResources,
        environment_group: u32,
        mapping_group: u32,
        textures: u32,
        samplers: u32,
    ) -> Result<Self, Error> {
        use wgpu::util::DeviceExt;

        if snapshot.frame != frame {
            return Err(Error::InvalidFrame);
        }
        if environment_group != 2 || mapping_group != 3 || mapping_group >= device.limits().max_bind_groups {
            return Err(Error::InvalidPlan);
        }
        let captured = snapshot.lit_terrain.get(terrain_index).ok_or(Error::InvalidPlan)?;
        let limits = device.limits();
        captured.validate(
            frame,
            textures.min(limits.max_sampled_textures_per_shader_stage),
            samplers.min(limits.max_samplers_per_shader_stage),
            limits.max_bindings_per_bind_group,
        )?;
        if environment_pages(&captured.slots, &snapshot.locations, u32::MAX)? != captured.pages {
            return Err(Error::InvalidPlan);
        }
        if captured.slots.get(..17) != Some(resources.slots.as_slice())
            || captured.pages.locations.get(..17) != Some(resources.locations.as_slice())
        {
            return Err(Error::InvalidPlan);
        }
        let current = environment_pages(&resources.slots, &snapshot.locations, u32::MAX)?;
        if current.pages != resources.pages || current.locations.as_slice() != resources.locations {
            return Err(Error::InvalidPlan);
        }
        let mapping = terrain_mapping(&resources.slots, &resources.locations)?;
        let mapping_shader = terrain_mapping_shader(mapping_group);
        let materials = Bindings::with_environment(
            device,
            textures,
            samplers,
            &captured.slots,
            &snapshot.locations,
            &snapshot.pages,
            Some(frame),
        )?;
        let page = *resources.pages.first().ok_or(Error::InvalidPlan)?;
        let view = snapshot
            .pages
            .iter()
            .find(|(id, _)| *id == page)
            .map(|(_, view)| view)
            .ok_or(Error::MissingPage(page))?;
        let mut entries: Vec<_> = (0..4)
            .map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::Sampler(&snapshot.sampler),
        });
        entries.extend(materials.environment.iter().enumerate().map(|(index, view)| wgpu::BindGroupEntry {
            binding: 5 + index as u32,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable terrain pages"),
            layout: &materials.layout,
            entries: &entries,
        });
        // vec4 alignment is required for uniform arrays; retain the slot as
        // well as its page and layer to detect an unexpected shader access.
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("portable terrain mapping"),
            contents: bytemuck::cast_slice(&mapping),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mapping_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable terrain mapping layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: TERRAIN_MAPPING_BINDING,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(TERRAIN_MAPPING_BYTES as u64),
                },
                count: None,
            }],
        });
        let mapping_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable terrain mapping"),
            layout: &mapping_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: TERRAIN_MAPPING_BINDING,
                resource: buffer.as_entire_binding(),
            }],
        });
        Ok(Self {
            materials,
            group,
            mapping_layout,
            mapping_group: mapping_bind_group,
            mapping_shader,
            resources: resources.clone(),
            frame,
            environment_group_index: environment_group,
            mapping_group_index: mapping_group,
        })
    }
}

// TerrainSubmission::encode binds these fixed groups. Refuse snapshots made
// for another plan or layout rather than rendering with unrelated textures.
fn terrain_submission_bindings_match(
    planned: &TerrainResources,
    bound: &TerrainResources,
    environment_group: u32,
    mapping_group: u32,
) -> bool {
    environment_group == 2 && mapping_group == 3 && planned == bound
}

#[cfg(any(test, target_arch = "wasm32"))]
fn terrain_mapping_shader(group: u32) -> String {
    format!(
        "struct PortableTerrainMapping {{ entries: array<vec4<u32>, {TERRAIN_MAPPING_ENTRIES}>, }};\n\
         @group({group}) @binding({TERRAIN_MAPPING_BINDING}) var<uniform> portable_terrain: PortableTerrainMapping;\n\
         fn terrain_mapped_sample(slot: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {{\n\
             for (var i = 1u; i < {TERRAIN_MAPPING_ENTRIES}u; i++) {{\n\
                 if (portable_terrain.entries[i].w == 1u && portable_terrain.entries[i].x == slot) {{ return env_sample_grad(slot, uv, dx, dy); }}\n\
             }}\n\
             return vec4<f32>(1.0, 0.0, 1.0, 1.0);\n\
         }}\n"
    )
}

/// Adapt only the terrain material helper, leaving native shader text intact.
pub fn portable_terrain_wgsl(shader: &str) -> Result<String, Error> {
    let shader = shader.replace("\r\n", "\n");
    let anchor = "fn terrain_sample(slot: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {\n    return env_sample_grad(slot, uv, dx, dy);";
    if shader.matches(anchor).count() != 1 {
        return Err(Error::InvalidPlan);
    }
    Ok(shader.replacen(
        anchor,
        &anchor.replace("return env_sample_grad(", "return terrain_mapped_sample("),
        1,
    ))
}

/// Assemble terrain against the same combined material/environment group as
/// the scene. The caller must include every environment slot reachable by the
/// terrain pass, not just its four terrain layers.
pub fn terrain_scene_wgsl(bindings: &TerrainBindings, material_locations: &[(u32, u32)]) -> Result<String, Error> {
    let scene = scene_wgsl(&bindings.materials.environment_shader, material_locations)?;
    Ok(format!("{}\n{}", portable_terrain_wgsl(&scene)?, bindings.mapping_shader))
}

#[cfg(test)]
mod terrain_binding_tests {
    use super::*;

    #[test]
    fn sky_capture_checks_every_dynamic_slot_page_budget_and_frame() {
        let sky = SkySlots {
            sun: 1,
            moon: 2,
            rainbow: 3,
            halo: 4,
        };
        let locations: Vec<_> = (0..5).map(|i| i << LAYER_BITS).collect();
        let capture = sky_resources(7, 7, sky, &locations, |_| true, |_| true, 9, 1, 10).unwrap();
        assert_eq!(capture.slots, [0, 1, 2, 3, 4]);
        assert_eq!(capture.pages.pages, vec![0, 1, 2, 3, 4]);
        assert_eq!(capture.validate(8, 9, 1, 10), Err(Error::InvalidFrame));
        assert!(capture.validate(7, 8, 1, 10).is_err());
        assert!(capture.validate(7, 9, 0, 10).is_err());
        assert!(capture.validate(7, 9, 1, 9).is_err());
        assert_eq!(
            sky_resources(7, 8, sky, &locations, |_| true, |_| true, 9, 1, 10),
            Err(Error::InvalidFrame)
        );
        assert_eq!(
            sky_resources(7, 7, sky, &locations, |s| s != 4, |_| true, 9, 1, 10),
            Err(Error::UnresolvedSlot(4))
        );
        assert_eq!(
            sky_resources(7, 7, sky, &locations, |_| true, |p| p != 3, 9, 1, 10),
            Err(Error::MissingPage(3))
        );
    }

    #[test]
    fn sky_capture_reuses_the_white_fallback_for_absent_effects() {
        let sky = SkySlots {
            sun: 1,
            moon: 0,
            rainbow: 0,
            halo: 0,
        };
        let locations = [3 << LAYER_BITS | 2, 5 << LAYER_BITS | 7];
        let capture = sky_resources(9, 9, sky, &locations, |_| true, |_| true, 6, 1, 7).unwrap();
        assert_eq!(capture.slots, [0, 1, 0, 0, 0]);
        assert_eq!(capture.pages.pages, vec![3, 5]);
        assert_eq!(capture.pages.locations, vec![(0, 2), (1, 7), (0, 2), (0, 2), (0, 2)]);
    }

    #[test]
    fn sky_entry_points_use_the_unified_environment_shader() {
        let capture = SkyResources {
            frame: 7,
            slots: [0, 1, 2, 3, 4],
            pages: EnvironmentPages {
                pages: vec![0],
                locations: (0..5).map(|i| (0, i)).collect(),
            },
        };
        let source = capture.scene_wgsl(&[(4, 4)]).unwrap();
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        for name in ["vs_sky", "fs_sky", "fs_sky_g"] {
            assert!(module.entry_points.iter().any(|entry| entry.name == name));
        }
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES
                | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32
                | naga::valid::Capabilities::MULTISAMPLED_SHADING,
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        let native = include_str!("../shaders/env.wgsl");
        for field in [
            "frame.tex_slots.y",
            "frame.tex_slots.z",
            "frame.sky_optics_tex.x",
            "frame.sky_optics_tex.y",
        ] {
            assert!(native.contains(field));
        }
    }

    #[test]
    fn classic_terrain_captures_four_detail_slots() {
        let slots = classic_terrain_slots(&[8, 3, 8, 12]).unwrap();
        assert_eq!(&slots[..5], &[0, 8, 3, 8, 12]);
        assert_eq!(slots.len(), 17);
        assert_eq!(classic_terrain_slots(&[1, 2, 3]), Err(Error::InvalidPlan));
        assert_eq!(classic_terrain_slots(&[1, 2, 3, 4, 5]), Err(Error::InvalidPlan));
        let shader = portable_environment_wgsl(include_str!("../shaders/env.wgsl"));
        for component in ["x", "y", "z", "w"] {
            assert!(shader.contains(&format!("env_sample(rec.tex.{component}, tc)")));
        }
    }

    #[test]
    fn lit_terrain_capture_includes_dynamic_slots_and_checks_limits_and_frame() {
        let terrain = [1; 17];
        let locations: Vec<_> = (0..24).map(|i| i << LAYER_BITS).collect();
        let capture = lit_terrain_resources(
            9,
            9,
            &terrain,
            &[Some(2), None, Some(3)],
            &[4, 5],
            &locations,
            |_| true,
            |_| true,
            10,
            1,
            11,
        )
        .unwrap();
        assert_eq!(&capture.slots[17..], &[0, 2, 3, 4, 5]);
        assert_eq!(capture.pages.pages, vec![1, 0, 2, 3, 4, 5]);
        assert_eq!(capture.validate(10, 10, 1, 11), Err(Error::InvalidFrame));
        assert!(capture.validate(9, 9, 1, 11).is_err());
        assert!(capture.validate(9, 10, 0, 11).is_err());
        assert!(capture.validate(9, 10, 1, 10).is_err());
        assert_eq!(capture.validate(9, 10, 1, 11), Ok(()));
        assert_eq!(
            lit_terrain_resources(9, 10, &terrain, &[], &[], &locations, |_| true, |_| true, 10, 1, 11),
            Err(Error::InvalidFrame)
        );
        assert_eq!(
            lit_terrain_resources(9, 9, &terrain, &[Some(2)], &[], &locations, |slot| slot != 2, |_| true, 10, 1, 11),
            Err(Error::UnresolvedSlot(2))
        );
        assert_eq!(
            lit_terrain_resources(9, 9, &terrain, &[], &[4], &locations, |_| true, |page| page != 4, 10, 1, 11),
            Err(Error::MissingPage(4))
        );
        assert_eq!(
            lit_terrain_resources(9, 9, &terrain[..16], &[], &[], &locations, |_| true, |_| true, 10, 1, 11),
            Err(Error::InvalidPlan)
        );
    }

    #[test]
    fn terrain_shader_uses_uploaded_mapping_and_rejects_missing_anchor() {
        let native = include_str!("../shaders/env.wgsl");
        let environment = portable_environment_wgsl(native);
        let portable = portable_terrain_wgsl(&environment).expect("terrain helper");
        assert!(portable.contains("return terrain_mapped_sample(slot, uv, dx, dy);"));
        assert!(native.contains("return sample_tex_grad(slot, uv, dx, dy);"));
        assert_eq!(portable_terrain_wgsl(""), Err(Error::InvalidPlan));
        let mapping = terrain_mapping_shader(3);
        assert!(mapping.contains("@group(3) @binding(7)"));
        assert!(mapping.contains("array<vec4<u32>, 17>"));
        assert!(mapping.contains("i = 1u; i < 17u"));
        assert!(mapping.contains("entries[i].w == 1u"));
    }

    #[test]
    fn terrain_mapping_coexists_with_the_unified_scene_bindings() {
        let slots = [0, 4, 7];
        let plan = EnvironmentPages {
            pages: vec![0, 1],
            locations: vec![(0, 0), (0, 4), (1, 2)],
        };
        let env = unified_environment_shader(&slots, &plan).expect("environment");
        let scene = scene_wgsl(&env, &[(4, 4), (7, 4)]).expect("scene");
        let source = format!("{}\n{}", portable_terrain_wgsl(&scene).expect("terrain"), terrain_mapping_shader(3));
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        assert!(module.entry_points.iter().any(|entry| entry.name == "fs_terrain_pbr"));
        assert_eq!(
            module
                .global_variables
                .iter()
                .filter(|(_, variable)| {
                    variable
                        .binding
                        .as_ref()
                        .is_some_and(|binding| binding.group == 3 && binding.binding == TERRAIN_MAPPING_BINDING)
                })
                .count(),
            1
        );
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES
                | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32
                | naga::valid::Capabilities::MULTISAMPLED_SHADING,
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
    }

    #[test]
    fn terrain_mapping_upload_has_the_full_shader_size_and_rejects_missing_entries() {
        let slots = std::array::from_fn::<_, TERRAIN_MAPPING_ENTRIES, _>(|i| i as u32);
        let locations = std::array::from_fn::<_, TERRAIN_MAPPING_ENTRIES, _>(|i| (i as u32, i as u32 + 1));
        let mapping = terrain_mapping(&slots, &locations).expect("complete mapping");
        assert_eq!(bytemuck::cast_slice::<_, u8>(&mapping).len(), 272);
        assert_eq!(TERRAIN_MAPPING_BYTES, 272);
        for (i, entry) in mapping.iter().enumerate() {
            assert_eq!(*entry, [i as u32, i as u32, i as u32 + 1, 1]);
        }
        assert_eq!(terrain_mapping(&slots[..16], &locations), Err(Error::InvalidPlan));
        assert_eq!(terrain_mapping(&slots, &locations[..16]), Err(Error::InvalidPlan));
        assert_eq!(terrain_mapping(&[0; 18], &locations), Err(Error::InvalidPlan));
        assert_eq!(terrain_mapping(&slots, &[(0, 0); 18]), Err(Error::InvalidPlan));
    }

    #[test]
    fn terrain_submission_requires_the_exact_snapshot_and_group_indices() {
        let snapshot = TerrainResources {
            slots: [1; 17],
            locations: [(0, 0); 17],
            pages: vec![3],
        };
        assert!(terrain_submission_bindings_match(&snapshot, &snapshot, 2, 3));
        assert!(!terrain_submission_bindings_match(&snapshot, &snapshot, 3, 2));
        let mut stale = snapshot.clone();
        stale.locations[4] = (0, 1);
        assert!(!terrain_submission_bindings_match(&snapshot, &stale, 2, 3));
        stale = snapshot.clone();
        stale.pages[0] = 4;
        assert!(!terrain_submission_bindings_match(&snapshot, &stale, 2, 3));
    }
}

/// WGSL material sampling functions for a browser scene pipeline. Append this
/// to the consuming shader and pass each draw's `Plan::layers` in tex order.
pub const MATERIAL_WGSL: &str = include_str!("../shaders/portable_material.wgsl");

// Bindings 0–5 are used by the shared scene and GI shaders.
#[cfg(any(test, target_arch = "wasm32"))]
const DRAW_LAYERS_BINDING: u32 = 6;

/// A contiguous run in the original draw list; never sorted, including alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub draws: Range<usize>,
    pub pages: MaterialPages,
}

/// Per-draw layer indices, in the same order as the input draw list. The
/// shader must read these alongside the corresponding draw, not infer
/// a layer from a page or a material identity.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub batches: Vec<Batch>,
    pub layers: Vec<[u32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    RecordOutOfRange(u32),
    SlotOutOfRange(u32),
    UnresolvedSlot(u32),
    MissingPage(u32),
    InsufficientSampledTextures { available: u32, required: u32 },
    InsufficientSamplers,
    InsufficientBindings { available: u32, required: u32 },
    InsufficientBindGroups { available: u32, required: u32 },
    InsufficientProbeLayers { available: u32, required: u32 },
    UnsupportedSkyTarget,
    UnsupportedWaterTarget,
    UnsupportedWaterReflection,
    InvalidFrame,
    InvalidPlan,
    InvalidDraw,
    MissingFrame,
}

/// The ordered scene pass needs frame, records, material and draw-layer
/// groups. Refuse before creating a pipeline layout on a smaller device.
pub(crate) fn check_scene_groups(available: u32) -> Result<(), Error> {
    const REQUIRED: u32 = 4;
    if available < REQUIRED {
        return Err(Error::InsufficientBindGroups {
            available,
            required: REQUIRED,
        });
    }
    Ok(())
}

/// Reject an incomplete probe allocation instead of silently dropping probes.
/// Each radiance and irradiance cube requires six layers in its own texture.
pub fn check_probe_layers(available: u32, probes: u32) -> Result<(), Error> {
    let required = probes.checked_mul(6).ok_or(Error::InvalidPlan)?;
    if probes == 0 {
        return Err(Error::InvalidPlan);
    }
    if available < required {
        return Err(Error::InsufficientProbeLayers { available, required });
    }
    Ok(())
}

/// Validate the entire ordered transaction before recording any GPU commands.
#[cfg(any(test, target_arch = "wasm32"))]
fn validate_draws(
    frame: u64,
    expected_frame: u64,
    draws: &[DrawCmd],
    plan: &Plan,
    page_count: usize,
    index_count: u64,
    record_count: usize,
) -> Result<Vec<DirectDraw>, Error> {
    if frame != expected_frame {
        return Err(Error::InvalidFrame);
    }
    if plan.layers.len() != draws.len() || plan.batches.len() != page_count {
        return Err(Error::InvalidPlan);
    }
    let mut end = 0;
    for batch in &plan.batches {
        if batch.draws.start != end || batch.draws.end <= end || batch.draws.end > draws.len() {
            return Err(Error::InvalidPlan);
        }
        end = batch.draws.end;
    }
    if end != draws.len() {
        return Err(Error::InvalidPlan);
    }
    draws
        .iter()
        .map(|draw| {
            let direct = direct_draw(draw).ok_or(Error::InvalidDraw)?;
            if u64::from(direct.indices.end) > index_count || draw.record as usize >= record_count {
                return Err(Error::InvalidDraw);
            }
            Ok(direct)
        })
        .collect()
}

pub(crate) fn check_budget(textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
    if textures < 4 {
        return Err(Error::InsufficientSampledTextures {
            available: textures,
            required: 4,
        });
    }
    if samplers == 0 {
        return Err(Error::InsufficientSamplers);
    }
    if bindings < 5 {
        return Err(Error::InsufficientBindings {
            available: bindings,
            required: 5,
        });
    }
    Ok(())
}

/// Builds only adjacent runs: even A/B/A must stay A/B/A for blended
/// surfaces and for passes with other ordering constraints.
pub fn plan(draws: &[DrawCmd], records: &[DrawRecord], locations: &[u32]) -> Result<Plan, Error> {
    plan_with(draws, locations, |id| records.get(id as usize).map(|record| record.tex))
}

fn plan_with(draws: &[DrawCmd], locations: &[u32], mut textures: impl FnMut(u32) -> Option<[u32; 4]>) -> Result<Plan, Error> {
    let mut result = Plan {
        batches: Vec::<Batch>::new(),
        layers: Vec::with_capacity(draws.len()),
    };
    for (index, draw) in draws.iter().enumerate() {
        let tex = textures(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
        let mut pages = [0; 4];
        let mut layers = [0; 4];
        for (channel, &slot) in tex.iter().enumerate() {
            let loc = *locations.get(slot as usize).ok_or(Error::SlotOutOfRange(slot))?;
            pages[channel] = loc >> LAYER_BITS;
            layers[channel] = loc & ((1 << LAYER_BITS) - 1);
        }
        let pages = MaterialPages(pages);
        match result.batches.last_mut() {
            Some(batch) if batch.pages == pages => batch.draws.end = index + 1,
            _ => result.batches.push(Batch {
                draws: index..index + 1,
                pages,
            }),
        }
        result.layers.push(layers);
    }
    Ok(result)
}

pub(crate) fn unified_budget(pages: usize, textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
    check_budget(textures, samplers, bindings)?;
    let pages = u32::try_from(pages).map_err(|_| Error::InvalidPlan)?;
    let required = pages.checked_add(4).ok_or(Error::InvalidPlan)?;
    if textures < required {
        return Err(Error::InsufficientSampledTextures {
            available: textures,
            required,
        });
    }
    if samplers == 0 {
        return Err(Error::InsufficientSamplers);
    }
    let required = pages.checked_add(5).ok_or(Error::InvalidPlan)?;
    if bindings < required {
        return Err(Error::InsufficientBindings {
            available: bindings,
            required,
        });
    }
    Ok(())
}

fn unified_environment_shader(slots: &[u32], plan: &EnvironmentPages) -> Result<String, Error> {
    let source = environment_shader(slots, plan, 2)?;
    let mut result = String::new();
    for line in source.lines() {
        if line.contains("var env_sampler: sampler;") {
            continue;
        }
        if let Some(index) = (0..plan.pages.len()).find(|i| line.contains(&format!("var env_page_{i}:"))) {
            result.push_str(&format!(
                "@group(2) @binding({}) var env_page_{index}: texture_2d_array<f32>;\n",
                5 + index
            ));
        } else {
            result.push_str(&line.replace("env_sampler", "material_sampler"));
            result.push('\n');
        }
    }
    Ok(result)
}

/// Assemble the complete scene module against the unified material/environment
/// group. This deliberately fails if a native shader anchor changes: leaving a
/// native texture operation behind would otherwise produce a misleading module.
pub fn scene_wgsl(environment: &str, material_locations: &[(u32, u32)]) -> Result<String, Error> {
    for required in [
        "fn env_sample(",
        "fn env_sample_level(",
        "fn env_sample_grad(",
        "fn env_sample_grad_with_sampler(",
    ] {
        if !environment.contains(required) {
            return Err(Error::InvalidPlan);
        }
    }
    fn replace_one(source: &mut String, from: &str, to: &str) -> Result<(), Error> {
        if source.matches(from).count() != 1 {
            return Err(Error::InvalidPlan);
        }
        *source = source.replacen(from, to, 1);
        Ok(())
    }
    fn remove_between(source: &mut String, start: &str, end: &str) -> Result<(), Error> {
        if source.matches(start).count() != 1 || source.matches(end).count() != 1 {
            return Err(Error::InvalidPlan);
        }
        let a = source.find(start).ok_or(Error::InvalidPlan)?;
        let b = source.find(end).ok_or(Error::InvalidPlan)?;
        if b <= a {
            return Err(Error::InvalidPlan);
        }
        source.replace_range(a..b, "");
        Ok(())
    }

    let mut common = crate::COMMON_SHADER.replace("\r\n", "\n");
    replace_one(&mut common, "enable wgpu_binding_array;\n", "")?;
    remove_between(&mut common, "// Bindless textures pooled in pages", "// Local lights of a fragment")?;
    remove_between(&mut common, "fn sample_tex(idx:", "// Keep the material evaluation itself")?;
    remove_between(&mut common, "fn sample_material(tex:", "// Individual material reads")?;
    remove_between(&mut common, "fn sample_tex_unbiased(idx:", "fn in_reflection_pass()")?;
    replace_one(
        &mut common,
        "return sample_tex(slot, uv);\n}\n\nfn sample_material_emissive",
        "return portable_base_sample(slot, uv, frame.tex_lod.x);\n}\n\nfn sample_material_emissive",
    )?;
    replace_one(
        &mut common,
        "fn sample_material_emissive(slot: u32, uv: vec2<f32>) -> vec4<f32> {\n    return sample_tex(slot, uv);",
        "fn sample_material_emissive(slot: u32, uv: vec2<f32>) -> vec4<f32> {\n    return portable_emissive_sample(slot, uv, frame.tex_lod.x);",
    )?;
    for channel in ["base", "normal", "specular"] {
        replace_one(
            &mut common,
            &format!(
                "fn sample_material_{channel}_level(slot: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {{\n    return sample_tex_level(slot, uv, lod);"
            ),
            &format!(
                "fn sample_material_{channel}_level(slot: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {{\n    return portable_{channel}_level(slot, uv, lod);"
            ),
        )?;
    }
    replace_one(
        &mut common,
        "return sample_tex_unbiased(slot, uv);",
        "return portable_base_unbiased(slot, uv);",
    )?;
    replace_one(
        &mut common,
        "return sample_tex_grad(slot, uv, dx, dy);",
        "return portable_base_grad(slot, uv, dx, dy);",
    )?;
    replace_one(
        &mut common,
        "let loc = tex_loc.values[slot];\n    return f32(textureNumLevels(tex_pages[texture_page_index(loc)])) - 1.0;",
        "return env_levels(slot);",
    )?;
    replace_one(
        &mut common,
        "let loc = tex_loc.values[slot];\n    let size = vec2<f32>(textureDimensions(tex_pages[texture_page_index(loc)]));",
        "let size = env_dimensions(slot);",
    )?;
    replace_one(
        &mut common,
        "textureSampleLevel(tex_pages[texture_page_index(loc)], tex_sampler, uv, loc & 0xffffu, lod)",
        "env_sample_level(slot, uv, lod)",
    )?;
    common = common.replace("tex_sampler", "material_sampler");
    let mut material = MATERIAL_WGSL.replace("\r\n", "\n");
    remove_between(&mut material, "struct MaterialSamples {", "fn portable_material_sample(")?;
    // The rez effect compares the base slot's physical location with slot 4,
    // not its numeric slot. Require an explicit location for every material
    // slot used by the frame, including the placeholder.
    let placeholder = material_locations
        .iter()
        .find(|(slot, _)| *slot == 4)
        .ok_or(Error::UnresolvedSlot(4))?
        .1;
    let mut grey = String::from("fn portable_rez_still_grey(slot: u32) -> bool {\n switch slot {\n");
    for (i, &(slot, location)) in material_locations.iter().enumerate() {
        if material_locations[..i].iter().any(|&(prior, _)| prior == slot) {
            return Err(Error::InvalidPlan);
        }
        grey.push_str(&format!(" case {slot}u: {{ return {}; }}\n", location == placeholder));
    }
    // An unplanned slot must never masquerade as loaded.
    grey.push_str(" default: { return true; }\n }\n}\n");
    let mut object = crate::object_shader_source(wgpu::Features::empty());
    replace_one(
        &mut object,
        "return tex_loc.values[rec.tex.x] == tex_loc.values[4u];",
        "return portable_rez_still_grey(rec.tex.x);",
    )?;
    replace_one(
        &mut object,
        "sample_tex(select(rec.tex.x, 0u, terrain_pbr), in.uv)",
        "select(portable_base_sample(rec.tex.x, in.uv, frame.tex_lod.x), env_sample(0u, in.uv), terrain_pbr)",
    )?;
    let env = include_str!("../shaders/env.wgsl");
    let scene = format!(
        "{common}\n{material}\n{environment}\n{grey}\n\
         fn sample_material(tex: vec4<u32>, uv: vec2<f32>, uv_n: vec2<f32>, uv_s: vec2<f32>, uv_e: vec2<f32>) -> MaterialSamples {{\n\
             return portable_material_sample(portable_draw_layers, uv, uv_n, uv_s, uv_e, frame.tex_lod.x);\n\
         }}\n{object}\n{env}"
    );
    // All non-material native slot accesses go through the explicit snapshot.
    let scene = portable_environment_wgsl(&scene);
    if scene.contains("binding_array") || scene.contains("tex_pages") || scene.contains("tex_loc") {
        return Err(Error::InvalidPlan);
    }
    Ok(scene)
}

/// A retired slot can retain a location whose page has since been reused.
/// Checking that page alone would bind another texture without reporting it.
#[cfg(any(test, target_arch = "wasm32"))]
fn validate_material_slots(
    draws: &[DrawCmd],
    mut textures: impl FnMut(u32) -> Option<[u32; 4]>,
    allocated: impl Fn(u32) -> bool,
) -> Result<(), Error> {
    for draw in draws {
        let slots = textures(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
        for slot in slots {
            if !allocated(slot) {
                return Err(Error::UnresolvedSlot(slot));
            }
        }
    }
    Ok(())
}

/// One frame's ordered blended draws and the exact page views they reference.
/// Views and sampler retain their resources even if the table replaces a page.
/// This is rebuilt for every packet, after scene maintenance: no cached plan
/// can survive a slot remap, record edit, page reuse or sampler replacement.
#[cfg(target_arch = "wasm32")]
pub(crate) struct FrameBlend {
    pub frame: u64,
    pub draws: Vec<DrawCmd>,
    pub plan: Plan,
    /// One entry per batch, in the same order and channel order as the plan.
    pub pages: Vec<[wgpu::TextureView; 4]>,
    pub sampler: wgpu::Sampler,
    pub material_locations: Vec<(u32, u32)>,
}

#[cfg(any(test, target_arch = "wasm32"))]
fn draw_double_sided(all_double: bool, sided: &[bool], index: usize) -> bool {
    all_double || sided.get(index).copied().unwrap_or(false)
}

#[cfg(test)]
mod sided_draw_tests {
    #[test]
    fn sidedness_follows_draw_order_across_material_batches() {
        let flags = [false, true, true, false];
        assert_eq!(
            (0..5).map(|i| super::draw_double_sided(false, &flags, i)).collect::<Vec<_>>(),
            [false, true, true, false, false]
        );
        assert!(super::draw_double_sided(true, &flags, 0));
    }
}

/// An executable ordered blend pass. The caller must provide a matching scene
/// pipeline: groups 0 and 1 are scene resources, group 2 is `Bindings`, and
/// group 3 binding 6 is the per-draw `vec4<u32>` layer uniform. Preparing
/// this pass does not make the incomplete browser renderer safe to start.
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)] // Kept unreachable until the portable scene pipeline exists.
pub(crate) struct BlendPass {
    batches: Vec<Batch>,
    draws: Vec<DirectDraw>,
    materials: Vec<wgpu::BindGroup>,
    layers: Vec<wgpu::BindGroup>,
}

#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
impl BlendPass {
    pub(crate) fn prepare_packet(
        device: &wgpu::Device,
        bindings: &Bindings,
        layer_layout: &wgpu::BindGroupLayout,
        packet: &crate::packet::FramePacket,
    ) -> Result<Self, Error> {
        let frame = packet
            .portable_blend
            .as_ref()
            .ok_or(Error::MissingFrame)?
            .as_ref()
            .map_err(Clone::clone)?;
        Self::prepare(device, bindings, layer_layout, frame, packet.index, &packet.scene)
    }

    pub(crate) fn prepare(
        device: &wgpu::Device,
        bindings: &Bindings,
        layer_layout: &wgpu::BindGroupLayout,
        frame: &FrameBlend,
        expected_frame: u64,
        scene: &crate::packet::SceneGpu,
    ) -> Result<Self, Error> {
        use wgpu::util::DeviceExt;

        if bindings.environment_frame.is_some_and(|snapshot| snapshot != frame.frame) {
            return Err(Error::InvalidFrame);
        }
        let draws = validate_draws(
            frame.frame,
            expected_frame,
            &frame.draws,
            &frame.plan,
            frame.pages.len(),
            scene.indices.size() / 2,
            scene.record_slots,
        )?;
        let materials = frame
            .pages
            .iter()
            .map(|pages| {
                let mut entries: Vec<_> = pages
                    .iter()
                    .enumerate()
                    .map(|(binding, view)| wgpu::BindGroupEntry {
                        binding: binding as u32,
                        resource: wgpu::BindingResource::TextureView(view),
                    })
                    .collect();
                entries.push(wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&frame.sampler),
                });
                entries.extend(bindings.environment.iter().enumerate().map(|(index, view)| wgpu::BindGroupEntry {
                    binding: 5 + index as u32,
                    resource: wgpu::BindingResource::TextureView(view),
                }));
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("portable frame material"),
                    layout: &bindings.layout,
                    entries: &entries,
                })
            })
            .collect();
        let layers = frame
            .plan
            .layers
            .iter()
            .map(|layer| {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("portable draw layers"),
                    contents: bytemuck::cast_slice(layer),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("portable draw layers"),
                    layout: layer_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: DRAW_LAYERS_BINDING,
                        resource: buffer.as_entire_binding(),
                    }],
                })
            })
            .collect();
        Ok(Self {
            batches: frame.plan.batches.clone(),
            draws,
            materials,
            layers,
        })
    }

    /// Encode within an existing render pass, preserving the original blend
    /// order, including repeated non-adjacent material pages.
    pub(crate) fn encode(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        pipeline_2s: &wgpu::RenderPipeline,
        scene: &crate::packet::SceneGpu,
        globals: &wgpu::BindGroup,
        records: &wgpu::BindGroup,
        sided: &[bool],
        all_double: bool,
    ) {
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, records, &[]);
        pass.set_vertex_buffer(0, scene.vertices.slice(..));
        pass.set_vertex_buffer(1, scene.skin.slice(..));
        pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint16);
        for (batch, material) in self.batches.iter().zip(&self.materials) {
            pass.set_bind_group(2, material, &[]);
            for index in batch.draws.clone() {
                pass.set_pipeline(if draw_double_sided(all_double, sided, index) {
                    pipeline_2s
                } else {
                    pipeline
                });
                pass.set_bind_group(3, &self.layers[index], &[]);
                self.draws[index].encode(pass);
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl TextureTable {
    pub(crate) fn snapshot_dynamic(
        &self,
        frame: u64,
        lists: &crate::types::DrawLists,
        params: &crate::types::FrameParams,
        records: &crate::arena::RecordStore,
    ) -> Result<DynamicFrame, Error> {
        let mut slots = DynamicSlots::collect(&lists.particles, &params.lights);
        // The specialized scene shader can sample the built-in white texture.
        slots.sky.push(0);
        let s = &params.sky;
        slots.sky.extend(
            [s.cloud_texture, s.sun_texture, s.moon_texture, s.rainbow_texture, s.halo_texture]
                .into_iter()
                .filter(|&s| s != 0),
        );
        if !lists.water.is_empty() {
            // The water shader samples slot zero too, even for analytic waves.
            slots.water.push(params.water.normal_texture);
            if params.rain_look.water_foam != 0 {
                slots.water.push(params.rain_look.water_foam);
            }
        }
        // The frame uniform packs normal/height and colour slots in base
        // 4096; env.wgsl samples both independently when nonzero.
        slots.snow = snow_slots(params.rain_look.snow_detail);
        for draw in &lists.terrain {
            let record = records.get(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
            slots.terrain.push(record.tex.to_vec());
        }
        for draw in lists.terrain_pbr.iter().chain(&lists.terrain_mask) {
            let record = records.get(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
            let mut used = vec![if record.flags[2] == 0 { 6 } else { record.flags[2] }];
            for id in record.tex {
                let layer = records.get(id).ok_or(Error::RecordOutOfRange(id))?;
                used.extend(layer.tex);
            }
            slots.terrain.push(used);
        }
        validate_dynamic_slots(&slots, |slot| {
            self.store.slots.get(slot as usize).is_some_and(Option::is_some) && self.store.loc.get(slot as usize).is_some()
        })?;
        // Capture the exact sky mapping with the page views below, rather
        // than reconstructing it from a later texture table.
        let sky = sky_resources(
            frame,
            frame,
            SkySlots {
                sun: s.sun_texture,
                moon: s.moon_texture,
                rainbow: s.rainbow_texture,
                halo: s.halo_texture,
            },
            &self.store.loc,
            |slot| self.store.slots.get(slot as usize).is_some_and(Option::is_some),
            |page| self.store.page(page).is_some(),
            u32::MAX,
            u32::MAX,
            u32::MAX,
        )?;
        // Build from the same authoritative capture as the lists, including
        // masked PBR terrain. Never consult a later live texture table.
        let classic = slots.terrain[..lists.terrain.len()]
            .iter()
            .map(|terrain| classic_terrain_slots(terrain))
            .collect::<Result<Vec<_>, _>>()?;
        let lit_terrain = classic
            .into_iter()
            .chain(slots.terrain[lists.terrain.len()..].iter().cloned())
            .map(|terrain| {
                lit_terrain_resources(
                    frame,
                    frame,
                    &terrain,
                    &slots.projectors,
                    &slots.snow,
                    &self.store.loc,
                    |slot| self.store.slots.get(slot as usize).is_some_and(Option::is_some),
                    |page| self.store.page(page).is_some(),
                    u32::MAX,
                    u32::MAX,
                    u32::MAX,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let terrain_classic = captured_terrain_plan(frame, &lists.terrain, &lit_terrain, 0)?;
        let terrain_pbr = captured_terrain_plan(frame, &lists.terrain_pbr, &lit_terrain, lists.terrain.len())?;
        let terrain_mask = captured_terrain_plan(
            frame,
            &lists.terrain_mask,
            &lit_terrain,
            lists.terrain.len() + lists.terrain_pbr.len(),
        )?;
        let mut all = slots.for_draw(0..slots.particles.len(), true)?;
        all.extend(slots.terrain.iter().flatten().copied());
        all.extend(slots.sky.iter().copied());
        all.extend(slots.water.iter().copied());
        all.extend(slots.snow.iter().copied());
        let plan = environment_pages(&all, &self.store.loc, u32::MAX)?;
        let pages = plan
            .pages
            .into_iter()
            .map(|id| {
                self.store
                    .page(id)
                    .map(|page| (id, page.view.clone()))
                    .ok_or(Error::MissingPage(id))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(DynamicFrame {
            frame,
            slots,
            locations: self.store.loc.clone(),
            pages,
            sampler: self.sampler.clone(),
            sky,
            lit_terrain,
            terrain_classic,
            terrain_pbr,
            terrain_mask,
            water: WaterPlan {
                frame,
                draws: lists.water.clone(),
            },
        })
    }

    pub(crate) fn snapshot_blend(&self, frame: u64, draws: &[DrawCmd], records: &crate::arena::RecordStore) -> Result<FrameBlend, Error> {
        validate_material_slots(
            draws,
            |id| records.get(id).map(|record| record.tex),
            |slot| self.store.slots.get(slot as usize).is_some_and(Option::is_some),
        )?;
        let plan = plan_with(draws, &self.store.loc, |id| records.get(id).map(|record| record.tex))?;
        let mut slots = vec![4];
        for draw in draws {
            let record = records.get(draw.record).ok_or(Error::RecordOutOfRange(draw.record))?;
            slots.extend(record.tex);
        }
        slots.sort_unstable();
        slots.dedup();
        let material_locations = slots
            .into_iter()
            .map(|slot| {
                if !self.store.slots.get(slot as usize).is_some_and(Option::is_some) {
                    return Err(Error::UnresolvedSlot(slot));
                }
                self.store
                    .loc
                    .get(slot as usize)
                    .copied()
                    .map(|location| (slot, location))
                    .ok_or(Error::UnresolvedSlot(slot))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut pages = Vec::with_capacity(plan.batches.len());
        for batch in &plan.batches {
            let [a, b, c, d] = batch.pages.0;
            let view = |page| self.store.page(page).map(|page| page.view.clone()).ok_or(Error::MissingPage(page));
            pages.push([view(a)?, view(b)?, view(c)?, view(d)?]);
        }
        Ok(FrameBlend {
            frame,
            draws: draws.to_vec(),
            plan,
            pages,
            sampler: self.sampler.clone(),
            material_locations,
        })
    }
}

/// The caller supplies the remaining fragment-stage budget after all other
/// groups in the intended pipeline have been accounted for.
pub struct Bindings {
    pub layout: wgpu::BindGroupLayout,
    /// Environment pages occupy bindings 5 onward in the same group as the
    /// four material channels. Both use the material sampler at binding 4.
    environment: Vec<wgpu::TextureView>,
    pub environment_shader: String,
    pub environment_frame: Option<u64>,
}

/// One bind group for each ordered batch; the corresponding draw layers
/// remain in `plan.layers` in original draw order.
pub struct BoundPlan {
    pub plan: Plan,
    pub groups: Vec<wgpu::BindGroup>,
}

impl Bindings {
    /// Bind the sky's captured pages, with the white page filling the four
    /// unused material channels required by the shared scene layout.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn sky(
        device: &wgpu::Device,
        snapshot: &DynamicFrame,
        frame: u64,
        textures: u32,
        samplers: u32,
    ) -> Result<(Self, wgpu::BindGroup), Error> {
        let sky = &snapshot.sky;
        if snapshot.frame != frame {
            return Err(Error::InvalidFrame);
        }
        let limits = device.limits();
        sky.validate(
            frame,
            textures.min(limits.max_sampled_textures_per_shader_stage),
            samplers.min(limits.max_samplers_per_shader_stage),
            limits.max_bindings_per_bind_group,
        )?;
        if environment_pages(&sky.slots, &snapshot.locations, u32::MAX)? != sky.pages {
            return Err(Error::InvalidPlan);
        }
        let materials = Self::with_environment(
            device,
            textures,
            samplers,
            &sky.slots,
            &snapshot.locations,
            &snapshot.pages,
            Some(frame),
        )?;
        let white_page = *sky.pages.pages.first().ok_or(Error::InvalidPlan)?;
        let white = snapshot
            .pages
            .iter()
            .find(|(page, _)| *page == white_page)
            .map(|(_, view)| view)
            .ok_or(Error::MissingPage(white_page))?;
        let mut entries: Vec<_> = (0..4)
            .map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(white),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::Sampler(&snapshot.sampler),
        });
        entries.extend(materials.environment.iter().enumerate().map(|(index, view)| wgpu::BindGroupEntry {
            binding: 5 + index as u32,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable sky pages"),
            layout: &materials.layout,
            entries: &entries,
        });
        Ok((materials, group))
    }

    /// Build the water group exclusively from the frame's captured pages.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn water(
        device: &wgpu::Device,
        snapshot: &DynamicFrame,
        frame: u64,
        textures: u32,
        samplers: u32,
    ) -> Result<(Self, wgpu::BindGroup), Error> {
        if snapshot.frame != frame {
            return Err(Error::InvalidFrame);
        }
        let slots = water_environment_slots(&snapshot.slots);
        let materials = Self::with_environment(
            device,
            textures,
            samplers,
            &slots,
            &snapshot.locations,
            &snapshot.pages,
            Some(frame),
        )?;
        let white_page = snapshot.locations.first().ok_or(Error::UnresolvedSlot(0))? >> LAYER_BITS;
        let white = snapshot
            .pages
            .iter()
            .find(|(page, _)| *page == white_page)
            .map(|(_, view)| view)
            .ok_or(Error::MissingPage(white_page))?;
        let mut entries: Vec<_> = (0..4)
            .map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(white),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::Sampler(&snapshot.sampler),
        });
        entries.extend(materials.environment.iter().enumerate().map(|(index, view)| wgpu::BindGroupEntry {
            binding: 5 + index as u32,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable water pages"),
            layout: &materials.layout,
            entries: &entries,
        });
        Ok((materials, group))
    }

    /// Layout for the group 3 per-draw layer uniform used by `BlendPass`.
    #[cfg(target_arch = "wasm32")]
    #[allow(dead_code)]
    pub(crate) fn layer_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portable draw layer layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: DRAW_LAYERS_BINDING,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        })
    }

    pub fn new(device: &wgpu::Device, sampled_texture_budget: u32, sampler_budget: u32) -> Result<Self, Error> {
        Self::with_environment(device, sampled_texture_budget, sampler_budget, &[], &[], &[], None)
    }

    /// The budgets exclude all other groups in the pipeline. The environment
    /// snapshot and the material batches must come from the same frame.
    pub(crate) fn with_environment(
        device: &wgpu::Device,
        sampled_texture_budget: u32,
        sampler_budget: u32,
        slots: &[u32],
        locations: &[u32],
        pages: &[(u32, wgpu::TextureView)],
        frame: Option<u64>,
    ) -> Result<Self, Error> {
        if !slots.is_empty() && frame.is_none() {
            return Err(Error::InvalidFrame);
        }
        let limits = device.limits();
        let sampled_texture_budget = sampled_texture_budget.min(limits.max_sampled_textures_per_shader_stage);
        let sampler_budget = sampler_budget.min(limits.max_samplers_per_shader_stage);
        let plan = environment_pages(slots, locations, u32::MAX)?;
        unified_budget(
            plan.pages.len(),
            sampled_texture_budget,
            sampler_budget,
            limits.max_bindings_per_bind_group,
        )?;
        let environment = plan
            .pages
            .iter()
            .map(|id| {
                pages
                    .iter()
                    .find(|(page, _)| page == id)
                    .map(|(_, view)| view.clone())
                    .ok_or(Error::MissingPage(*id))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let environment_shader = unified_environment_shader(slots, &plan)?;
        let mut entries: Vec<_> = (0..4)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        entries.extend((0..environment.len()).map(|index| wgpu::BindGroupLayoutEntry {
            binding: 5 + index as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        }));
        Ok(Self {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("portable material pages"),
                entries: &entries,
            }),
            environment,
            environment_shader,
            environment_frame: frame,
        })
    }

    /// Resolve against the live page store, refusing stale page references.
    pub fn bind(&self, device: &wgpu::Device, table: &TextureTable, pages: MaterialPages) -> Result<wgpu::BindGroup, Error> {
        let mut entries = Vec::with_capacity(5);
        for (binding, page) in pages.0.into_iter().enumerate() {
            let view = &table.store.page(page).ok_or(Error::MissingPage(page))?.view;
            entries.push(wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::Sampler(&table.sampler),
        });
        entries.extend(self.environment.iter().enumerate().map(|(index, view)| wgpu::BindGroupEntry {
            binding: 5 + index as u32,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable material pages"),
            layout: &self.layout,
            entries: &entries,
        }))
    }

    /// Resolve a complete snapshot before issuing any draws. If a page is
    /// missing, return an error instead of producing a partially bound plan.
    pub fn bind_plan(
        &self,
        device: &wgpu::Device,
        table: &TextureTable,
        draws: &[DrawCmd],
        records: &[DrawRecord],
    ) -> Result<BoundPlan, Error> {
        let plan = table.portable_plan(draws, records)?;
        let groups = plan
            .batches
            .iter()
            .map(|batch| self.bind(device, table, batch.pages))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(BoundPlan { plan, groups })
    }
}

impl TextureTable {
    /// Resolve a PBR terrain plan against live allocated slots and page views.
    /// The caller must rebuild it after texture or record maintenance.
    pub fn portable_terrain_pbr_plan(
        &self,
        draws: &[DrawCmd],
        records: &[DrawRecord],
        textures: u32,
        samplers: u32,
        bindings: u32,
    ) -> Result<Vec<TerrainBatch>, Error> {
        terrain_pbr_batches(
            draws,
            records,
            &self.store.loc,
            |slot| self.store.slots.get(slot as usize).is_some_and(Option::is_some),
            |page| self.store.page(page).is_some(),
            textures,
            samplers,
            bindings,
        )
    }

    /// Plan against the same CPU slot-to-page mapping used by the native
    /// location buffer. Missing pages are errors, never silently remapped.
    pub fn portable_plan(&self, draws: &[DrawCmd], records: &[DrawRecord]) -> Result<Plan, Error> {
        let plan = plan(draws, records, &self.store.loc)?;
        for batch in &plan.batches {
            for page in batch.pages.0 {
                if self.store.page(page).is_none() {
                    return Err(Error::MissingPage(page));
                }
            }
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(record: u32) -> DrawCmd {
        DrawCmd {
            index_count: 3,
            first_index: 0,
            base_vertex: 0,
            record,
            bounds: [0.0; 4],
        }
    }

    #[test]
    fn terrain_plan_owns_draws_and_rejects_stale_or_incomplete_capture() {
        let captured = || LitTerrainResources {
            frame: 7,
            slots: vec![0; 18],
            pages: EnvironmentPages {
                pages: vec![3],
                locations: vec![(0, 0); 18],
            },
        };
        let mut draws = vec![draw(1), draw(2)];
        let mut entries = vec![captured(), captured()];
        let plan = captured_terrain_plan(7, &draws, &entries, 0).unwrap();
        assert_eq!(plan.batches.len(), 1);
        draws[0].record = 9;
        entries[0].slots[0] = 5;
        assert_eq!(plan.draws[0].record, 1);
        assert_eq!(plan.batches[0].resources.slots[0], 0);
        assert!(matches!(captured_terrain_plan(8, &draws, &entries, 0), Err(Error::InvalidFrame)));
        assert!(matches!(captured_terrain_plan(7, &draws, &entries, 1), Err(Error::InvalidPlan)));
        entries[1].pages.locations.truncate(16);
        assert!(matches!(captured_terrain_plan(7, &draws, &entries, 0), Err(Error::InvalidPlan)));
    }

    #[test]
    fn terrain_pbr_maps_each_layer_channel_and_preserves_order() {
        let mut records = vec![DrawRecord::default(); 7];
        records[0].tex = [1, 2, 3, 4];
        records[5].tex = [1, 2, 3, 6];
        for (i, record) in records[1..5].iter_mut().enumerate() {
            record.tex = [7 + i as u32 * 4, 8 + i as u32 * 4, 9 + i as u32 * 4, 10 + i as u32 * 4];
        }
        records[6].tex = [7, 8, 9, 23];
        let locations: Vec<_> = (0..24).map(|i| ((i % 3) << LAYER_BITS) | i).collect();
        let batches = terrain_pbr_batches(
            &[draw(0), draw(0), draw(5), draw(0)],
            &records,
            &locations,
            |_| true,
            |_| true,
            3,
            1,
            4,
        )
        .unwrap();
        assert_eq!(batches.iter().map(|b| b.draws.clone()).collect::<Vec<_>>(), [0..2, 2..3, 3..4]);
        let a = &batches[0].resources;
        assert_eq!(a.slots, [6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22]);
        for (&slot, &(page, layer)) in a.slots.iter().zip(&a.locations) {
            assert_eq!(a.pages[page as usize], slot % 3);
            assert_eq!(layer, slot);
        }
        assert_eq!(batches[1].resources.slots[16], 23);
        assert_eq!(batches[2].resources, *a);
        let draws = [draw(0), draw(0), draw(5), draw(0)];
        let direct = terrain_direct_draws(&draws, &batches).unwrap();
        assert_eq!(direct.iter().map(|d| d.instances.start).collect::<Vec<_>>(), [0, 0, 5, 0]);
    }

    #[test]
    fn terrain_submission_rejects_gaps_overlap_and_overflow_before_encoding() {
        let resources = TerrainResources {
            slots: [0; 17],
            locations: [(0, 0); 17],
            pages: vec![0],
        };
        let batch = |draws| TerrainBatch {
            draws,
            resources: resources.clone(),
        };
        let draws = [draw(0), draw(1), draw(2)];
        assert!(terrain_direct_draws(&draws, &[batch(0..1), batch(2..3)]).is_err());
        assert!(terrain_direct_draws(&draws, &[batch(0..2), batch(1..3)]).is_err());
        assert!(terrain_direct_draws(&draws, &[batch(0..4)]).is_err());
        assert!(terrain_direct_draws(&draws, &[batch(0..0), batch(0..3)]).is_err());
        assert!(terrain_direct_draws(&[draw(u32::MAX)], &[batch(0..1)]).is_err());
        assert!(terrain_direct_draws(&[], &[]).is_ok());
    }

    #[test]
    fn terrain_pbr_rejects_missing_resources_and_insufficient_budgets() {
        let mut records = vec![DrawRecord::default(); 5];
        records[0].tex = [1, 2, 3, 4];
        records[0].flags[2] = 9;
        for record in &mut records[1..] {
            record.tex = [1, 2, 3, 4];
        }
        let locations = [0, 0x10001, 0x20002, 0x10003, 0x20004, 0, 0, 0, 0, 0x30009];
        let run = |draws: &[DrawCmd], records: &[DrawRecord], loc: &[u32], missing_slot, missing_page, textures, samplers, bindings| {
            terrain_pbr_batches(
                draws,
                records,
                loc,
                |s| s != missing_slot,
                |p| p != missing_page,
                textures,
                samplers,
                bindings,
            )
        };
        let draws = [draw(0)];
        assert_eq!(run(&draws, &records, &locations, 2, 99, 3, 1, 4), Err(Error::UnresolvedSlot(2)));
        assert_eq!(run(&draws, &records, &locations, 99, 2, 3, 1, 4), Err(Error::MissingPage(2)));
        assert_eq!(
            run(&draws, &records, &locations, 99, 99, 2, 1, 4),
            Err(Error::InsufficientSampledTextures { available: 2, required: 3 })
        );
        assert_eq!(run(&draws, &records, &locations, 99, 99, 3, 0, 4), Err(Error::InsufficientSamplers));
        assert_eq!(
            run(&draws, &records, &locations, 99, 99, 3, 1, 3),
            Err(Error::InsufficientBindings { available: 3, required: 4 })
        );
        assert_eq!(
            run(&draws, &records, &locations[..9], 99, 99, 3, 1, 4),
            Err(Error::SlotOutOfRange(9))
        );
        records[0].tex[2] = 99;
        assert_eq!(run(&draws, &records, &locations, 99, 99, 3, 1, 4), Err(Error::RecordOutOfRange(99)));
    }

    #[test]
    fn ordered_runs_keep_channel_layers_and_repeated_pages() {
        let a = DrawRecord {
            tex: [0, 1, 2, 3],
            ..Default::default()
        };
        let b = DrawRecord {
            tex: [4, 1, 2, 3],
            ..Default::default()
        };
        let loc = [0x10001, 0x20002, 0x10003, 0x30004, 0x40005];
        let plan = plan(&[draw(0), draw(0), draw(1), draw(0)], &[a, b], &loc).unwrap();
        assert_eq!(
            plan.batches.iter().map(|b| b.draws.clone()).collect::<Vec<_>>(),
            vec![0..2, 2..3, 3..4]
        );
        assert_eq!(plan.batches[0].pages, MaterialPages([1, 2, 1, 3]));
        assert_eq!(plan.layers, vec![[1, 2, 3, 4], [1, 2, 3, 4], [5, 2, 3, 4], [1, 2, 3, 4]]);
    }

    #[test]
    fn bad_records_and_slots_are_errors() {
        assert_eq!(plan(&[draw(1)], &[DrawRecord::default()], &[0; 4]), Err(Error::RecordOutOfRange(1)));
        assert_eq!(
            plan(
                &[draw(0)],
                &[DrawRecord {
                    tex: [9; 4],
                    ..Default::default()
                }],
                &[0; 4]
            ),
            Err(Error::SlotOutOfRange(9))
        );
        assert_eq!(
            plan(&[], &[], &[]),
            Ok(Plan {
                batches: vec![],
                layers: vec![]
            })
        );
    }

    #[test]
    fn retired_material_slot_is_rejected_even_if_its_location_still_exists() {
        let draws = [draw(0), draw(1)];
        let records = [[0, 1, 2, 3], [0, 4, 2, 3]];
        let textures = |id: u32| records.get(id as usize).copied();
        assert_eq!(
            validate_material_slots(&draws, textures, |slot| slot != 4),
            Err(Error::UnresolvedSlot(4))
        );
        assert_eq!(validate_material_slots(&draws, textures, |_| true), Ok(()));
        assert_eq!(
            validate_material_slots(&[draw(2)], textures, |_| true),
            Err(Error::RecordOutOfRange(2))
        );
    }

    #[test]
    fn blend_transaction_rejects_stale_incomplete_and_out_of_bounds_draws() {
        let draws = [draw(0), draw(1), draw(0)];
        let records = [
            DrawRecord {
                tex: [0; 4],
                ..Default::default()
            },
            DrawRecord {
                tex: [0; 4],
                ..Default::default()
            },
        ];
        let mut plan = plan(&draws, &records, &[0]).unwrap();
        assert_eq!(validate_draws(4, 5, &draws, &plan, 1, 3, 2), Err(Error::InvalidFrame));
        assert_eq!(validate_draws(5, 5, &draws, &plan, 1, 3, 2).unwrap().len(), 3);
        assert_eq!(validate_draws(5, 5, &draws, &plan, 1, 2, 2), Err(Error::InvalidDraw));
        assert_eq!(validate_draws(5, 5, &draws, &plan, 1, 3, 1), Err(Error::InvalidDraw));
        plan.batches[0].draws.start = 1;
        assert_eq!(validate_draws(5, 5, &draws, &plan, 1, 3, 2), Err(Error::InvalidPlan));
    }

    #[test]
    fn snapshots_recompute_after_record_and_location_changes() {
        let draws = [draw(0), draw(1), draw(0)];
        let mut records = [
            DrawRecord {
                tex: [0; 4],
                ..Default::default()
            },
            DrawRecord {
                tex: [1; 4],
                ..Default::default()
            },
        ];
        let mut loc = [0x10001, 0x20002];
        let first = plan(&draws, &records, &loc).unwrap();
        records[0].tex = [1; 4];
        loc[1] = 0x30004;
        let second = plan(&draws, &records, &loc).unwrap();
        assert_eq!(first.batches.len(), 3);
        assert_eq!(first.layers, vec![[1; 4], [2; 4], [1; 4]]);
        assert_eq!(second.batches.len(), 1);
        assert_eq!(second.batches[0].draws, 0..3);
        assert_eq!(second.batches[0].pages, MaterialPages([3; 4]));
        assert_eq!(second.layers, vec![[4; 4]; 3]);
        assert_eq!(first.batches[0].pages, MaterialPages([1; 4]));
    }

    #[test]
    fn binding_limits_fail_explicitly() {
        assert_eq!(
            check_budget(3, 1, 5),
            Err(Error::InsufficientSampledTextures { available: 3, required: 4 })
        );
        assert_eq!(check_budget(4, 0, 5), Err(Error::InsufficientSamplers));
        assert_eq!(
            check_budget(4, 1, 4),
            Err(Error::InsufficientBindings { available: 4, required: 5 })
        );
        assert_eq!(check_budget(4, 1, 5), Ok(()));
    }

    #[test]
    fn unified_scene_group_reserves_material_and_environment_resources() {
        assert_eq!(unified_budget(2, 6, 1, 7), Ok(()));
        assert_eq!(
            unified_budget(2, 5, 1, 7),
            Err(Error::InsufficientSampledTextures { available: 5, required: 6 })
        );
        assert_eq!(
            unified_budget(2, 6, 1, 6),
            Err(Error::InsufficientBindings { available: 6, required: 7 })
        );
        assert_eq!(unified_budget(2, 6, 0, 7), Err(Error::InsufficientSamplers));
        let slots = [0, 1];
        let plan = environment_pages(&slots, &[0x10001, 0x20002], 2).unwrap();
        let env = unified_environment_shader(&slots, &plan).unwrap();
        let source = format!(
            "struct Frame {{ tex_lod: vec4<f32> }}\n@group(0) @binding(0) var<uniform> frame: Frame;\n{MATERIAL_WGSL}\n{env}\n@fragment fn test(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{ return portable_base_level(0u, uv, 0.0) + env_sample_level(1u, uv, 0.0); }}"
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap();
        let mut group: Vec<_> = module
            .global_variables
            .iter()
            .filter_map(|(_, variable)| {
                variable
                    .binding
                    .as_ref()
                    .filter(|binding| binding.group == 2)
                    .map(|binding| binding.binding)
            })
            .collect();
        group.sort_unstable();
        assert_eq!(group, vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn browser_material_shader_validates_and_matches_the_layout() {
        let source = format!(
            "{MATERIAL_WGSL}\n{}",
            r#"
@fragment
fn test_material(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let m = portable_material_sample(portable_draw_layers, uv, uv, uv, uv, 0.0);
    return m.base + m.normal + m.specular + m.emissive
        + portable_base_sample(0u, uv, 0.0) + portable_emissive_sample(0u, uv, 0.0)
        + portable_base_level(0u, uv, 16.0) + portable_normal_level(0u, uv, 16.0)
        + portable_specular_level(0u, uv, 16.0) + portable_base_unbiased(0u, uv)
        + portable_base_grad(0u, uv, dpdx(uv), dpdy(uv));
}
"#
        );
        let module = naga::front::wgsl::parse_str(&source).expect("portable WGSL parses");
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .expect("portable WGSL validates without optional capabilities");
        let mut bindings: Vec<_> = module
            .global_variables
            .iter()
            .filter_map(|(_, variable)| variable.binding.as_ref().map(|b| (b.group, b.binding)))
            .collect();
        bindings.sort_unstable();
        assert_eq!(bindings, vec![(2, 0), (2, 1), (2, 2), (2, 3), (2, 4), (3, DRAW_LAYERS_BINDING)]);
    }

    #[test]
    fn environment_pages_deduplicate_without_remapping_and_enforce_budget() {
        let loc = [0x10001, 0x20002, 0x10003];
        assert_eq!(
            environment_pages(&[2, 1, 0, 2], &loc, 2),
            Ok(EnvironmentPages {
                pages: vec![1, 2],
                locations: vec![(0, 3), (1, 2), (0, 1), (0, 3)],
            })
        );
        assert_eq!(
            environment_pages(&[0, 1], &loc, 1),
            Err(Error::InsufficientSampledTextures { available: 1, required: 2 })
        );
        assert_eq!(environment_pages(&[3], &loc, 10), Err(Error::SlotOutOfRange(3)));
        assert_eq!(
            environment_pages(&[], &loc, 0),
            Ok(EnvironmentPages {
                pages: vec![],
                locations: vec![]
            })
        );
    }

    #[test]
    fn environment_shader_preserves_slots_layers_and_native_environment() {
        let slots = [2, 1, 0, 2];
        let plan = environment_pages(&slots, &[0x10001, 0x20002, 0x10003], 2).unwrap();
        let generated = environment_shader(&slots, &plan, 2).unwrap();
        assert!(generated.contains("case 2u: { return textureSampleLevel(env_page_0, env_sampler, uv, 3u, lod); }"));
        assert!(generated.contains("case 1u: { return textureSampleLevel(env_page_1, env_sampler, uv, 2u, lod); }"));
        assert_eq!(generated.matches("case 2u:").count(), 4);
        assert!(generated.contains("case 2u: { return f32(textureNumLevels(env_page_0)) - 1.0; }"));
        assert!(generated.contains("case 1u: { return vec2<f32>(textureDimensions(env_page_1)); }"));
        let source = format!(
            "struct Frame {{ tex_lod: vec4<f32> }}\n@group(0) @binding(0) var<uniform> frame: Frame;\n{generated}\n@fragment fn test(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{ return env_sample(2u, uv) + env_sample_level(1u, uv, 0.0); }}"
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap();
        let native = include_str!("../shaders/env.wgsl");
        let portable = portable_environment_wgsl(native);
        assert!(native.contains("sample_tex(rec.tex.x, tc)"));
        assert!(portable.contains("env_sample(rec.tex.x, tc)"));
        assert!(portable.contains("env_sample_level(slot, vec2<f32>(rad + 0.5"));
        assert!(portable.contains("env_sample(slot, big)"));
        assert!(portable.contains("env_sample_grad_with_sampler(6u, uv"));
    }

    #[test]
    fn environment_binding_budget_and_snapshot_validation_fail_closed() {
        assert_eq!(
            environment_budget(2, 1, 1, 3),
            Err(Error::InsufficientSampledTextures { available: 1, required: 2 })
        );
        assert_eq!(environment_budget(2, 2, 0, 3), Err(Error::InsufficientSamplers));
        assert_eq!(
            environment_budget(2, 2, 1, 2),
            Err(Error::InsufficientBindings { available: 2, required: 3 })
        );
        assert_eq!(environment_budget(2, 2, 1, 3), Ok(()));
        let invalid = EnvironmentPages {
            pages: vec![0],
            locations: vec![(0, 1), (0, 2)],
        };
        assert_eq!(environment_shader(&[4, 4], &invalid, 2), Err(Error::InvalidPlan));
    }

    #[test]
    fn individual_material_reads_preserve_channels_and_sampling_modes() {
        let shader = MATERIAL_WGSL.replace("\r\n", "\n");
        for (channel, layer) in [("base", "x"), ("normal", "y"), ("specular", "z")] {
            assert!(
                shader.contains(&format!(
                    "textureSampleLevel(material_{channel}, material_sampler, uv, portable_draw_layers.{layer}, lod)"
                )),
                "wrong explicit LOD binding for {channel}"
            );
        }
        assert!(shader.contains("textureSample(material_base, material_sampler, uv, portable_draw_layers.x)"));
        assert!(shader.contains("textureSampleGrad(material_base, material_sampler, uv, portable_draw_layers.x, dx, dy)"));
        let object = include_str!("../shaders/object.wgsl");
        for channel in ["x", "y", "z", "w"] {
            assert!(!object.contains(&format!("sample_tex_level(rec.tex.{channel},")));
            assert!(!object.contains(&format!("sample_tex_unbiased(rec.tex.{channel},")));
        }
        assert!(object.contains("sample_material_base_grad(idx, uv, dx * bias, dy * bias)"));
    }

    // This hybrid validates the real object material evaluator with the
    // portable four-channel sampler. The native table is moved out of the
    // way for all the other scene functions: it is NOT a WebGPU pipeline.
    #[test]
    fn shared_scene_material_evaluator_accepts_portable_sampling() {
        let common = crate::COMMON_SHADER.replace("\r\n", "\n");
        let begin = common.find("fn sample_material(").expect("native material sampler");
        let end = common[begin..].find("\n}\n").expect("end of sampler") + begin + 3;
        let mut common = format!("{}{}", &common[..begin], &common[end..]);
        common = common.replace(
            "return sample_tex(slot, uv);\n}\n\nfn sample_material_emissive",
            "return portable_base_sample(slot, uv, frame.tex_lod.x);\n}\n\nfn sample_material_emissive",
        );
        common = common.replace(
            "fn sample_material_emissive(slot: u32, uv: vec2<f32>) -> vec4<f32> {\n    return sample_tex(slot, uv);",
            "fn sample_material_emissive(slot: u32, uv: vec2<f32>) -> vec4<f32> {\n    return portable_emissive_sample(slot, uv, frame.tex_lod.x);",
        );
        assert!(common.contains("return portable_base_sample(slot, uv, frame.tex_lod.x);"));
        assert!(common.contains("return portable_emissive_sample(slot, uv, frame.tex_lod.x);"));
        for channel in ["base", "normal", "specular"] {
            let native = format!(
                "fn sample_material_{channel}_level(slot: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {{\n    return sample_tex_level(slot, uv, lod);"
            );
            let portable = format!(
                "fn sample_material_{channel}_level(slot: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {{\n    return portable_{channel}_level(slot, uv, lod);"
            );
            assert!(common.contains(&native), "missing native {channel} level helper");
            common = common.replace(&native, &portable);
        }
        let native = "return sample_tex_unbiased(slot, uv);";
        assert!(common.contains(native));
        common = common.replace(native, "return portable_base_unbiased(slot, uv);");
        let native = "return sample_tex_grad(slot, uv, dx, dy);";
        assert!(common.contains(native));
        common = common.replace(native, "return portable_base_grad(slot, uv, dx, dy);");
        common = common.replace("@group(2)", "@group(4)");
        let portable = MATERIAL_WGSL.replace("\r\n", "\n");
        let begin = portable.find("struct MaterialSamples {").expect("material samples");
        let end = portable[begin..].find("\n}\n").expect("end of samples") + begin + 3;
        let portable = format!("{}{}", &portable[..begin], &portable[end..]);
        let source = format!(
            "{common}\n{portable}\n{}\n{}\n{}",
            r#"
fn sample_material(tex: vec4<u32>, uv: vec2<f32>, uv_n: vec2<f32>,
                   uv_s: vec2<f32>, uv_e: vec2<f32>) -> MaterialSamples {
    return portable_material_sample(portable_draw_layers, uv, uv_n, uv_s, uv_e, frame.tex_lod.x);
}
"#,
            include_str!("../shaders/object.wgsl"),
            include_str!("../shaders/env.wgsl")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        let layer_binding = (3, DRAW_LAYERS_BINDING);
        assert_eq!(
            module
                .global_variables
                .iter()
                .filter(|(_, variable)| {
                    variable
                        .binding
                        .as_ref()
                        .is_some_and(|binding| (binding.group, binding.binding) == layer_binding)
                })
                .count(),
            1,
            "portable layer uniform conflicts with another scene resource"
        );
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
    }

    #[test]
    fn full_portable_scene_has_no_native_binding_array_and_validates() {
        let slots = [0, 4, 7];
        let plan = EnvironmentPages {
            pages: vec![0, 1],
            locations: vec![(0, 0), (0, 4), (1, 2)],
        };
        let env = unified_environment_shader(&slots, &plan).unwrap();
        let source = scene_wgsl(&env, &[(4, 4), (7, 4), (8, 65538)]).unwrap();
        assert!(!source.contains("binding_array"));
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        assert!(module.entry_points.iter().any(|entry| entry.name == "fs_opaque"));
        assert!(module.entry_points.iter().any(|entry| entry.name == "fs_blend"));
        let mut bindings = std::collections::HashSet::new();
        for (_, variable) in module.global_variables.iter() {
            if let Some(binding) = &variable.binding {
                assert!(binding.group < 4);
                if binding.group == 2 {
                    assert!(bindings.insert(binding.binding), "duplicate unified material/environment binding");
                }
            }
        }
        // Cube arrays are part of core WebGPU, not an optional binding-array
        // feature. An empty Naga capability set models a downlevel target,
        // and incorrectly rejects the scene's reflection and irradiance probes.
        // Likewise, unpack2x16float is a core packing builtin, independent of
        // the optional f16 scalar and arithmetic feature.
        // The module also contains native sample_index entry points, which are
        // core WebGPU but not supported by the separate compatibility mode.
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::CUBE_ARRAY_TEXTURES
                | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32
                | naga::valid::Capabilities::MULTISAMPLED_SHADING,
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        assert_eq!(scene_wgsl("", &[(4, 4)]), Err(Error::InvalidPlan));
        assert_eq!(scene_wgsl(&env, &[(7, 7)]), Err(Error::UnresolvedSlot(4)));
        assert_eq!(scene_wgsl(&env, &[(4, 4), (4, 5)]), Err(Error::InvalidPlan));
    }
}
