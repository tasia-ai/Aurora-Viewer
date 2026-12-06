//! Ordered material-page planning and individual bindings for a future
//! portable scene pipeline. This does not change the native draw path.
//!
//! A plan is a snapshot: rebuild it and its bind groups after texture table
//! maintenance, compaction, or a sampler change. Draws must use the same
//! record and texture snapshots used to make it.

use super::{LAYER_BITS, TextureTable};
use crate::types::{DrawCmd, DrawRecord};
use std::ops::Range;

/// One page per material channel, in `DrawRecord::tex` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaterialPages(pub [u32; 4]);

/// A contiguous run in the original draw list; never sorted, including alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub draws: Range<usize>,
    pub pages: MaterialPages,
}

/// Per-draw layer indices, in the same order as the input draw list. The
/// future shader must read these alongside the corresponding draw, not infer
/// a layer from a page or a material identity.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub batches: Vec<Batch>,
    pub layers: Vec<[u32; 4]>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    RecordOutOfRange(u32),
    SlotOutOfRange(u32),
    MissingPage(u32),
    InsufficientSampledTextures { available: u32, required: u32 },
    InsufficientSamplers,
    InsufficientBindings { available: u32, required: u32 },
}

fn check_budget(textures: u32, samplers: u32, bindings: u32) -> Result<(), Error> {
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
    let mut result = Plan {
        batches: Vec::<Batch>::new(),
        layers: Vec::with_capacity(draws.len()),
    };
    for (index, draw) in draws.iter().enumerate() {
        let record = records.get(draw.record as usize).ok_or(Error::RecordOutOfRange(draw.record))?;
        let mut pages = [0; 4];
        let mut layers = [0; 4];
        for (channel, &slot) in record.tex.iter().enumerate() {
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

/// The caller supplies the remaining fragment-stage budget after all other
/// groups in the intended pipeline have been accounted for.
pub struct Bindings {
    pub layout: wgpu::BindGroupLayout,
}

impl Bindings {
    pub fn new(device: &wgpu::Device, sampled_texture_budget: u32, sampler_budget: u32) -> Result<Self, Error> {
        let limits = device.limits();
        let sampled_texture_budget = sampled_texture_budget.min(limits.max_sampled_textures_per_shader_stage);
        let sampler_budget = sampler_budget.min(limits.max_samplers_per_shader_stage);
        check_budget(sampled_texture_budget, sampler_budget, limits.max_bindings_per_bind_group)?;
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
        Ok(Self {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("portable material pages"),
                entries: &entries,
            }),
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
        Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portable material pages"),
            layout: &self.layout,
            entries: &entries,
        }))
    }
}

impl TextureTable {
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
}
