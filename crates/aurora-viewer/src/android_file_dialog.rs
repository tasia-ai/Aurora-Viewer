//! Until Android's document picker is integrated, file requests cancel rather
//! than inventing a filesystem path or reporting a successful operation.
use std::path::{Path, PathBuf};

pub struct FileDialog;

impl Default for FileDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl FileDialog {
    pub fn new() -> Self {
        Self
    }

    pub fn set_title(self, _title: impl Into<String>) -> Self {
        self
    }

    pub fn set_directory(self, _path: impl AsRef<Path>) -> Self {
        self
    }

    pub fn set_file_name(self, _name: impl Into<String>) -> Self {
        self
    }

    pub fn add_filter(self, _name: impl Into<String>, _extensions: &[impl ToString]) -> Self {
        self
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        unavailable()
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        unavailable()
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        unavailable()
    }

    pub fn save_file(self) -> Option<PathBuf> {
        unavailable()
    }
}

fn unavailable<T>() -> Option<T> {
    log::warn!("Android document picker is not available; file request cancelled");
    None
}

#[cfg(test)]
mod tests {
    use super::FileDialog;

    #[test]
    fn unsupported_dialogs_cancel_without_a_path() {
        assert!(
            FileDialog::new()
                .set_title("test")
                .set_directory(".")
                .set_file_name("test")
                .add_filter("text", &["txt"])
                .pick_file()
                .is_none()
        );
        assert!(FileDialog::new().pick_files().is_none());
        assert!(FileDialog::new().pick_folder().is_none());
        assert!(FileDialog::new().save_file().is_none());
    }
}
