use std::{fs::File, io, path::{Path, PathBuf}};

use super::{metadata_at, parent_and_name};
use super::super::identity::{FileIdentity, checked_open, is_link, reopen_directory};

#[derive(Debug, Clone)]
pub struct SourceCandidate {
    pub(super) path: PathBuf,
    pub(super) read_path: PathBuf,
    pub(super) selected_root: PathBuf,
    pub(super) identity: FileIdentity,
    pub(super) may_alias: bool,
    pub(super) kind: SourceKind,
}

#[derive(Debug, Clone)]
pub(super) enum SourceKind {
    File {
        parent: FileIdentity,
        link: Option<FileLink>,
        from_folder: bool,
    },
    Directory(DirectoryInventory),
}

#[derive(Debug, Clone)]
pub(super) struct FileLink {
    pub(super) path: PathBuf,
    pub(super) identity: FileIdentity,
    pub(super) parent: FileIdentity,
}

impl SourceCandidate {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read_path(&self) -> &Path {
        &self.read_path
    }

    pub fn selected_root(&self) -> &Path {
        &self.selected_root
    }

    pub fn folder_root(&self) -> Option<&Path> {
        match self.kind {
            SourceKind::File {
                from_folder: false, ..
            } => None,
            _ => Some(self.selected_root()),
        }
    }

    pub fn identity(&self) -> FileIdentity {
        self.identity
    }

    pub(crate) fn may_alias(&self) -> bool {
        self.may_alias
    }

    pub fn link_identity(&self) -> Option<FileIdentity> {
        match &self.kind {
            SourceKind::File {
                link: Some(link), ..
            } => Some(link.identity),
            _ => None,
        }
    }

    pub fn entry_path(&self) -> &Path {
        match &self.kind {
            SourceKind::File {
                link: Some(link), ..
            } => &link.path,
            _ => &self.read_path,
        }
    }

    pub fn directory(&self) -> Option<&DirectoryInventory> {
        match &self.kind {
            SourceKind::Directory(inventory) => Some(inventory),
            SourceKind::File { .. } => None,
        }
    }

    pub(crate) fn check_directory(&self) -> io::Result<()> {
        reopen_directory(&self.read_path, self.identity).map(drop)
    }

    /// Reopen a standalone source and verify that it is still the scanned
    /// object. File links are only admitted by a Copy scan.
    pub fn open_file(&self) -> io::Result<File> {
        let SourceKind::File { parent, link, .. } = &self.kind else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Source is a directory",
            ));
        };
        if let Some(link) = link {
            let (parent_path, name) = parent_and_name(&link.path)?;
            let dir = reopen_directory(parent_path, link.parent)?;
            let metadata = metadata_at(&dir, name)?;
            if !is_link(&metadata)
                || FileIdentity::from_metadata(&metadata)? != link.identity
                || link.path.canonicalize()? != self.read_path
            {
                return Err(io::Error::other("Source link changed since scanning"));
            }
        }
        let (parent_path, name) = parent_and_name(&self.read_path)?;
        let dir = reopen_directory(parent_path, *parent)?;
        checked_open(&dir, name, self.identity, false)
    }
}

#[derive(Debug, Clone)]
pub struct DirectoryInventory {
    pub(super) read_path: PathBuf,
    pub(super) identity: FileIdentity,
    pub(super) members: std::sync::Arc<[DirectoryMember]>,
}

#[derive(Debug, Clone)]
pub struct DirectoryMember {
    pub path: PathBuf,
    pub identity: FileIdentity,
    pub kind: DirectoryMemberKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryMemberKind {
    File,
    Directory,
}

impl DirectoryInventory {
    /// The stable, root-relative archive entries. Empty game directories
    /// appear here alongside files. Only files can be opened for reading.
    pub fn members(&self) -> &[DirectoryMember] {
        &self.members
    }

    /// Reopen a listed file under the scanned directory, verifying the
    /// directory and every intervening member before returning a handle.
    pub fn open_file(&self, path: &Path) -> io::Result<File> {
        let member = self.member(path)?;
        if member.kind != DirectoryMemberKind::File {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Member is a directory",
            ));
        }
        let mut dir = reopen_directory(&self.read_path, self.identity)?;
        let mut prefix = PathBuf::new();
        let mut components = member.path.components().peekable();
        while let Some(component) = components.next() {
            let name = component.as_os_str();
            prefix.push(name);
            if components.peek().is_none() {
                return checked_open(&dir, Path::new(name), member.identity, false);
            }
            let ancestor = self.member(&prefix)?;
            dir = checked_open(&dir, Path::new(name), ancestor.identity, true)?;
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Member path is empty",
        ))
    }

    fn member(&self, path: &Path) -> io::Result<&DirectoryMember> {
        self.members
            .binary_search_by(|member| member.path.as_path().cmp(path))
            .map(|index| &self.members[index])
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "File was not in the scanned directory",
                )
            })
    }
}
