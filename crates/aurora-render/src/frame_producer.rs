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
        let mut lists = DrawLists::default();
        lists.portal_clipping = true;
        let packet = seal_scene(&mut writes, &mut spare, &lists);
        lists.portal_clipping = false;
        assert!(packet.lists.portal_clipping);
    }
}
