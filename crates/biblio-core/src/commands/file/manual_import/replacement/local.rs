use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use cap_primitives::fs as cap;
use serde::{Deserialize, Serialize};

use super::{
    LocalObject,
    disk::{self, Object},
    error,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IsolatedCopy {
    original: PathBuf,
    expected: Object,
    original_parent: Object,
    workspace: PathBuf,
    workspace_identity: Object,
}

impl IsolatedCopy {
    pub(super) fn reserve(local: &LocalObject, name: &str) -> Result<Self, String> {
        let expected = local
            .object
            .clone()
            .ok_or("Missing previous file identity")?;
        let (parent, leaf) = disk::parent(&local.path).map_err(error)?;
        expected
            .check(&disk::open_at(&parent, leaf).map_err(error)?)
            .map_err(error)?;
        let workspace = disk::create_dir(&parent, Path::new(name), true).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        Ok(Self {
            original: local.path.clone(),
            expected,
            original_parent: Object::of(&parent).map_err(error)?,
            workspace: local.path.with_file_name(name),
            workspace_identity: Object::of(&workspace).map_err(error)?,
        })
    }

    pub(super) fn path(&self) -> PathBuf {
        self.workspace.join("file")
    }

    pub(super) fn stage(&self) -> Result<(), String> {
        let (parent, leaf, workspace, staged) = self
            .open()?
            .ok_or("The previous book's private directory is missing")?;
        let source = disk::open_at(&parent, leaf).map_err(error)?;
        self.expected.check(&source).map_err(error)?;
        disk::rename_exclusive(&parent, leaf, &workspace, staged).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        disk::sync(&workspace).map_err(error)?;
        let isolated = disk::open_at(&workspace, staged).map_err(error)?;
        if self.expected.check(&isolated).is_err() {
            disk::rename_exclusive(&workspace, staged, &parent, leaf).map_err(|e| {
                format!(
                    "Could not restore {} from {}: {e}",
                    self.original.display(),
                    self.path().display()
                )
            })?;
            disk::sync(&parent).map_err(error)?;
            disk::sync(&workspace).map_err(error)?;
            return Err("The previous file changed during isolation".into());
        }
        Ok(())
    }

    pub(super) fn settle(&self, restore: bool) -> Result<(), String> {
        let Some((parent, leaf, workspace, staged)) = self.open()? else {
            if restore {
                let (parent, leaf) = disk::parent(&self.original).map_err(error)?;
                self.original_parent.check(&parent).map_err(error)?;
                self.expected
                    .check(&disk::open_at(&parent, leaf).map_err(error)?)
                    .map_err(error)?;
            }
            return Ok(());
        };
        match disk::open_at(&workspace, staged) {
            Ok(file) => {
                self.expected.check(&file).map_err(error)?;
                if restore {
                    disk::rename_exclusive(&workspace, staged, &parent, leaf).map_err(|e| {
                        format!(
                            "Could not restore {} from {}: {e}",
                            self.original.display(),
                            self.path().display()
                        )
                    })?;
                    disk::sync(&parent).map_err(error)?;
                } else {
                    cap::remove_file(&workspace, staged).map_err(error)?;
                }
                disk::sync(&workspace).map_err(error)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if restore {
                    self.expected
                        .check(&disk::open_at(&parent, leaf).map_err(error)?)
                        .map_err(error)?;
                }
            }
            Err(e) => return Err(error(e)),
        }
        let directory = self
            .workspace
            .file_name()
            .map(Path::new)
            .ok_or("Invalid isolation directory")?;
        self.workspace_identity
            .check(&disk::open_at(&parent, directory).map_err(error)?)
            .map_err(error)?;
        cap::remove_dir(&parent, directory).map_err(error)?;
        disk::sync(&parent).map_err(error)
    }

    fn open(&self) -> Result<Option<(File, &Path, File, &Path)>, String> {
        let (parent, leaf) = disk::parent(&self.original).map_err(error)?;
        self.original_parent.check(&parent).map_err(error)?;
        if self.workspace.parent() != self.original.parent() {
            return Err("Isolation directory is outside the previous book's parent".into());
        }
        let name = self
            .workspace
            .file_name()
            .map(Path::new)
            .ok_or("Invalid isolation directory")?;
        let workspace = match disk::open_at(&parent, name) {
            Ok(workspace) => workspace,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        self.workspace_identity.check(&workspace).map_err(error)?;
        Ok(Some((parent, leaf, workspace, Path::new("file"))))
    }
}
