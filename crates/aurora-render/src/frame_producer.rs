//! Scene-side preparation shared by frame packet producers.
//!
//! The caller must pass stores, upload queue and journal from the same
//! device. Preparation does not submit GPU work or consume the journal.

use crate::arena::RecordStore;
use crate::gpu_cull::CullTables;
use crate::packet::Spent;
use crate::textures::TextureTable;
use crate::types::DrawLists;
use crate::upload::{FrameUploads, UploadQueue};
use crate::writes::GpuWrites;

/// Browser scene state and its journal stay tied to the device that made them.
/// This prepares packets only; it does not open the portable presentation gate.
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
pub(crate) struct PortableProducer {
    device: wgpu::Device,
    pub(crate) stores: crate::main_thread::SceneStores,
    uploads: UploadQueue,
    spare: Vec<Spent>,
    index: u64,
}

#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
impl PortableProducer {
    pub(crate) fn new(device: &wgpu::Device, stores: crate::main_thread::SceneStores) -> Self {
        Self {
            device: device.clone(),
            stores,
            uploads: UploadQueue::new(device, true),
            spare: Vec::new(),
            index: 0,
        }
    }

    /// Snapshot caller-supplied world inputs. Call only when a consumer can
    /// accept the packet: sealing moves the initial and subsequent journal.
    pub(crate) fn packet(
        &mut self,
        params: crate::types::FrameParams,
        lists: &DrawLists,
        settings: crate::types::RenderSettings,
        surface: crate::packet::SurfaceState,
    ) -> crate::packet::FramePacket {
        let stores = &mut self.stores;
        let uploads = flush_scene(
            &self.device,
            &mut stores.records,
            &mut stores.cull,
            &mut stores.textures,
            &mut stores.writes,
            &mut self.uploads,
        );
        let spent = seal_scene(&mut stores.writes, &mut self.spare, lists);
        let index = self.index;
        self.index = self.index.wrapping_add(1);
        let scene = crate::main_thread::scene_gpu(
            &stores.records,
            &stores.cull,
            &stores.textures,
            &stores.geometry,
            &stores.palette_buffer,
            &stores.prev_palette_buffer,
            &stores.skin_bind_buffer,
            &stores.avatar_wet_buffer,
            0,
        );
        crate::packet::FramePacket {
            portable_dynamic: Some(stores.textures.snapshot_dynamic(index, &spent.lists, &params, &stores.records)),
            portable_blend: Some(stores.textures.snapshot_blend(index, &spent.lists.blend, &stores.records)),
            portable_opaque: [
                &spent.lists.opaque,
                &spent.lists.opaque_two_sided,
                &spent.lists.mask,
                &spent.lists.mask_two_sided,
            ]
            .map(|draws| Some(stores.textures.snapshot_blend(index, draws, &stores.records))),
            output: None,
            index,
            writes: spent.writes,
            uploads,
            scene,
            params,
            lists: spent.lists,
            ui: None,
            outside: Default::default(),
            surface,
            settings,
            hover: None,
            picks: Vec::new(),
            drawn: Vec::new(),
            drawn_forgotten: Vec::new(),
            capture: None,
            equirect: None,
            histogram: None,
            thumbnail: None,
            second_view: None,
            motion_cut: false,
            world_shift: [0.0; 2],
            rt: None,
            input_at: None,
        }
    }
}

/// Flush the scene mirrors in native packet order and take this frame's uploads.
pub(crate) fn flush_scene(
    device: &wgpu::Device,
    records: &mut RecordStore,
    cull: &mut CullTables,
    textures: &mut TextureTable,
    writes: &mut GpuWrites,
    uploads: &mut UploadQueue,
) -> FrameUploads {
    records.flush(device, writes);
    cull.objects.flush(device, writes);
    cull.boxes.flush(device, writes);
    textures.maintain(device, writes, uploads, false);
    uploads.take_frame()
}

/// Transfer the journal and snapshot the draw lists into reusable packet storage.
/// Call only after deciding that a frame will actually be handed off.
pub(crate) fn seal_scene(writes: &mut GpuWrites, spare: &mut Vec<Spent>, lists: &DrawLists) -> Spent {
    let mut spent = spare.pop().unwrap_or_default();
    std::mem::swap(writes, &mut spent.writes);
    spent.lists.copy_from(lists);
    spent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_snapshots_lists_and_reuses_spare() {
        let mut writes = GpuWrites::default();
        let mut spare = vec![Spent::default()];
        spare[0].lists.portal_clipping = true;
        let lists = DrawLists::default();
        let packet = seal_scene(&mut writes, &mut spare, &lists);
        assert!(spare.is_empty());
        assert!(!packet.lists.portal_clipping);
        assert!(writes.is_empty());
        assert!(packet.writes.is_empty());
    }

    #[test]
    fn sealing_without_spare_snapshots_independently() {
        let mut writes = GpuWrites::default();
        let mut spare = Vec::new();
        let mut lists = DrawLists {
            portal_clipping: true,
            ..Default::default()
        };
        let packet = seal_scene(&mut writes, &mut spare, &lists);
        lists.portal_clipping = false;
        assert!(packet.lists.portal_clipping);
    }

    #[test]
    fn successive_seals_do_not_replace_an_in_flight_snapshot() {
        let mut writes = GpuWrites::default();
        let mut spare = Vec::new();
        let mut lists = DrawLists {
            portal_clipping: true,
            ..Default::default()
        };
        let first = seal_scene(&mut writes, &mut spare, &lists);
        lists.portal_clipping = false;
        let second = seal_scene(&mut writes, &mut spare, &lists);
        assert!(first.lists.portal_clipping);
        assert!(!second.lists.portal_clipping);
    }
}
