//! Android does not enumerate desktop HID devices. Touch input is separate.

use super::Snapshot;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Use {
    Off,
    List,
    On,
    Gamepad,
}

#[derive(Default)]
pub struct Backend;

impl Backend {
    pub fn poll(&self, _mode: Use, latest: &mut Snapshot) {
        *latest = Snapshot::default();
    }
}
