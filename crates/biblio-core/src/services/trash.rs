use std::{fs, io::ErrorKind, path::Path};

/// Puts files and folders in the user's Trash.
pub(crate) trait Trash: Send + Sync {
    /// Moves the whole path to the Trash. Missing paths are already gone.
    /// An error leaves the source in place. Never deletes permanently.
    fn put(&self, path: &Path) -> Result<(), String>;
}

/// The platform Trash through the `trash` crate.
pub(crate) struct SystemTrash;

impl Trash for SystemTrash {
    fn put(&self, path: &Path) -> Result<(), String> {
        if !path_present(path)? {
            return Ok(());
        }
        trash::delete(path).map_err(trash_error)
    }
}

fn path_present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(trash_error(error)),
    }
}

fn trash_error(error: impl std::fmt::Display) -> String {
    let message = error.to_string();
    let lower = message.to_lowercase();
    if lower.contains("permission") {
        "PERMISSION_DENIED".to_owned()
    } else if lower.contains("being used") || lower.contains("locked") {
        "FILE_LOCKED".to_owned()
    } else {
        format!("Failed to move source file to Trash: {message}")
    }
}

#[cfg(test)]
mod fake {
    use super::*;
    use std::{path::PathBuf, sync::Mutex};

    /// Moves each source into its own slot in a disposable Trash directory.
    pub(crate) struct FakeTrash {
        dir: Option<PathBuf>,
        paths: Mutex<Vec<PathBuf>>,
    }

    impl FakeTrash {
        pub(crate) fn new(dir: PathBuf) -> Self {
            Self {
                dir: Some(dir),
                paths: Mutex::default(),
            }
        }

        pub(crate) fn failing() -> Self {
            Self {
                dir: None,
                paths: Mutex::default(),
            }
        }

        /// The original paths of successfully moved sources, in order.
        pub(crate) fn put_paths(&self) -> Vec<PathBuf> {
            self.paths.lock().unwrap().clone()
        }
    }

    impl Trash for FakeTrash {
        fn put(&self, path: &Path) -> Result<(), String> {
            if !path_present(path)? {
                return Ok(());
            }
            let dir = self.dir.as_ref().ok_or("Trash is unavailable")?;
            let name = path.file_name().ok_or("Missing source name")?;
            let mut paths = self.paths.lock().unwrap();
            let slot = tempfile::tempdir_in(dir).map_err(trash_error)?;
            fs::rename(path, slot.path().join(name)).map_err(trash_error)?;
            let _ = slot.keep();
            paths.push(path.to_path_buf());
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) use fake::FakeTrash;
