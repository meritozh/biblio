use super::identity::{FileIdentity, checked_open, is_link, open_absolute_dir, reopen_directory};
use crate::{
    commands::schemas::SchemaRow,
    pipeline::{
        archive::{is_ignorable_metadata, is_image_filename},
        nodes::FileKind,
    },
};
use cap_primitives::fs::{self as cap_fs, FollowSymlinks, Metadata};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    Copy,
    Move,
}

#[derive(Debug)]
pub struct SourceScan {
    pub root: PathBuf,
    pub candidates: Vec<SourceCandidate>,
    pub skipped: Vec<ScanSkip>,
}

#[derive(Debug)]
pub struct ScanSkip {
    pub path: PathBuf,
    pub reason: ScanSkipReason,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanSkipReason {
    Missing,
    ReadFailed(String),
    EmptyDirectory,
    UnsupportedFormat,
    DirectoryLink,
    FileLinkRequiresCopy,
    ArchiveMemberLink,
    InsideStorage,
    ContainsStorage,
    CoveredByDirectory(PathBuf),
}

#[derive(Debug, Clone)]
pub struct SourceCandidate {
    path: PathBuf,
    read_path: PathBuf,
    selected_root: PathBuf,
    identity: FileIdentity,
    may_alias: bool,
    kind: SourceKind,
}

#[derive(Debug, Clone)]
enum SourceKind {
    File {
        parent: FileIdentity,
        link: Option<FileLink>,
        from_folder: bool,
    },
    Directory(DirectoryInventory),
}

#[derive(Debug, Clone)]
struct FileLink {
    path: PathBuf,
    identity: FileIdentity,
    parent: FileIdentity,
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
    read_path: PathBuf,
    identity: FileIdentity,
    members: std::sync::Arc<[DirectoryMember]>,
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

/// Scan each selected path against the captured category's schema and
/// storage root. An unavailable storage root invalidates the whole request;
/// unreadable source roots and entries are reported alongside usable ones.
pub async fn scan_sources(
    paths: Vec<PathBuf>,
    schema: &SchemaRow,
    storage: PathBuf,
    mode: ImportMode,
) -> Result<Vec<SourceScan>, String> {
    scan_for_target(paths, schema, storage, mode, None).await
}

pub(crate) async fn scan_for_target(
    paths: Vec<PathBuf>,
    schema: &SchemaRow,
    storage: PathBuf,
    mode: ImportMode,
    expected: Option<FileIdentity>,
) -> Result<Vec<SourceScan>, String> {
    let policy = ScanPolicy {
        legacy_directory: false,
        template: FileKind::for_template(&schema.pipeline_template),
        extensions: Some(
            serde_json::from_str(&schema.accepted_extensions)
                .map_err(|e| format!("Invalid schema extensions: {e}"))?,
        ),
        mode,
    };
    tokio::task::spawn_blocking(move || {
        let storage =
            StorageScope::open(&storage).map_err(|e| format!("Storage path unavailable: {e}"))?;
        if expected.is_some_and(|identity| identity != last_identity(&storage.ancestors)) {
            return Err("STORAGE_ROOT_CHANGED".into());
        }
        Ok(scan(paths, &policy, Some(&storage)))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn storage_identity(path: &Path) -> io::Result<FileIdentity> {
    Ok(last_identity(&StorageScope::open(path)?.ancestors))
}

pub(crate) fn source_footprint(path: &Path) -> io::Result<(PathBuf, PathBuf, FileIdentity, bool)> {
    let absolute = std::path::absolute(path)?;
    let (parent, name) = parent_and_name(&absolute)?;
    let entry_path = parent.canonicalize()?.join(name);
    let resolved = entry_path.canonicalize()?;
    let (parent, name) = parent_and_name(&resolved)?;
    let (dir, _) = open_absolute_dir(parent)?;
    let metadata = metadata_at(&dir, name)?;
    Ok((
        entry_path,
        resolved,
        FileIdentity::from_metadata(&metadata)?,
        metadata.is_dir(),
    ))
}

/// Legacy analysis can be given an explicit directory by its callers. Keep
/// that shape while giving the pipeline the same checked member reader.
pub(crate) fn directory_inventory(path: &Path) -> Result<SourceCandidate, String> {
    let source = expand_legacy(vec![path.into()], Some(crate::schema::GALGAME))
        .pop()
        .expect("one scan per root");
    source
        .candidates
        .into_iter()
        .find(|candidate| candidate.directory().is_some())
        .ok_or_else(|| format!("Could not read folder {}", path.display()))
}

pub(super) fn expand_legacy(paths: Vec<PathBuf>, template: Option<&str>) -> Vec<SourceScan> {
    let template = template.unwrap_or_default().to_ascii_lowercase();
    let policy = ScanPolicy {
        legacy_directory: false,
        template: if template == crate::schema::GALGAME {
            FileKind::Galgame
        } else {
            FileKind::Comic
        },
        extensions: None,
        mode: ImportMode::Copy,
    };
    scan(paths, &policy, None)
}

pub(in crate::commands::file) fn legacy_commit_source(
    path: PathBuf,
    template: &str,
    storage: &Path,
    mode: ImportMode,
) -> Result<SourceCandidate, String> {
    let storage = StorageScope::open(storage).map_err(|e| e.to_string())?;
    let policy = ScanPolicy {
        legacy_directory: true,
        template: if template == crate::schema::GALGAME {
            FileKind::Galgame
        } else {
            FileKind::Comic
        },
        extensions: None,
        mode,
    };
    let mut results = scan(vec![path.clone()], &policy, Some(&storage));
    let result = results.pop().expect("one result for one selected source");
    result
        .candidates
        .into_iter()
        .find(|source| source.path() == path)
        .ok_or_else(|| match result.skipped.first().map(|skip| &skip.reason) {
            Some(ScanSkipReason::Missing) => "SOURCE_FILE_NOT_FOUND".into(),
            Some(ScanSkipReason::InsideStorage | ScanSkipReason::ContainsStorage) => {
                "SOURCE_ALREADY_IN_STORAGE".into()
            }
            Some(reason) => format!("Cannot import {}: {reason:?}", path.display()),
            None => format!("Cannot import {} as one resource", path.display()),
        })
}

struct ScanPolicy {
    legacy_directory: bool,
    template: FileKind,
    // Legacy callers filter extensions after expanding.
    extensions: Option<Vec<String>>,
    mode: ImportMode,
}

impl ScanPolicy {
    fn accepts_file(&self, path: &Path) -> bool {
        let Some(extensions) = &self.extensions else {
            return true;
        };
        self.template.accepts_input(path, false)
            && (extensions.is_empty()
                || path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        extensions
                            .iter()
                            .any(|allowed| allowed.eq_ignore_ascii_case(ext))
                    }))
    }
}

struct ScanRoot<'a> {
    policy: &'a ScanPolicy,
    storage: Option<&'a StorageScope>,
    result: SourceScan,
}

struct StorageScope {
    selected_path: PathBuf,
    read_path: PathBuf,
    ancestors: Vec<FileIdentity>,
}

impl StorageScope {
    fn open(path: &Path) -> io::Result<Self> {
        let selected_path = std::path::absolute(path)?;
        let read_path = selected_path.canonicalize()?;
        let (_, ancestors) = open_absolute_dir(&read_path)?;
        Ok(Self {
            selected_path,
            read_path,
            ancestors,
        })
    }
}

struct Directory {
    file: File,
    identity: FileIdentity,
    path: PathBuf,
    read_path: PathBuf,
}

struct Entry {
    name: OsString,
    metadata: Metadata,
}

fn scan(
    paths: Vec<PathBuf>,
    policy: &ScanPolicy,
    storage: Option<&StorageScope>,
) -> Vec<SourceScan> {
    let mut results: Vec<_> = paths
        .into_iter()
        .map(|root| {
            let mut scanner = ScanRoot {
                policy,
                storage,
                result: SourceScan {
                    root: root.clone(),
                    candidates: Vec::new(),
                    skipped: Vec::new(),
                },
            };
            if let Err(error) = scanner.scan_selected(&root) {
                scanner.read_failed(root.clone(), error);
            }
            scanner
                .result
                .candidates
                .sort_by(|a, b| a.path.cmp(&b.path));
            scanner.result
        })
        .collect();
    if policy.extensions.is_some() {
        prefer_whole_directories(&mut results);
    }
    results
}

impl ScanRoot<'_> {
    fn skip(&mut self, path: PathBuf, reason: ScanSkipReason) {
        self.result.skipped.push(ScanSkip { path, reason });
    }

    fn read_failed(&mut self, path: PathBuf, error: io::Error) {
        let reason = if error.kind() == io::ErrorKind::NotFound {
            ScanSkipReason::Missing
        } else {
            ScanSkipReason::ReadFailed(error.to_string())
        };
        self.skip(path, reason);
    }

    fn scan_selected(&mut self, path: &Path) -> io::Result<()> {
        // Drop trailing separators before looking up the last component:
        // a selected directory symlink remains a link with a trailing slash.
        let path = std::path::absolute(path)?;
        if path.file_name().is_none() {
            let read_path = fs::canonicalize(&path)?;
            let (file, ancestors) = open_absolute_dir(&read_path)?;
            let identity = last_identity(&ancestors);
            let path = self.result.root.clone();
            if !self.overlaps_storage(&path, &ancestors, Some(identity)) {
                self.scan_directory(Directory {
                    file,
                    identity,
                    path,
                    read_path,
                });
            }
            return Ok(());
        }

        let (parent_path, name) = parent_and_name(&path)?;
        let parent_path = fs::canonicalize(parent_path)?;
        let (parent, ancestors) = open_absolute_dir(&parent_path)?;
        let read_path = parent_path.join(name);
        let metadata = metadata_at(&parent, name)?;
        let identity = FileIdentity::from_metadata(&metadata)?;
        let selected = self.result.root.clone();
        if self.overlaps_storage(&selected, &ancestors, metadata.is_dir().then_some(identity)) {
            return Ok(());
        }
        if is_link(&metadata) {
            self.scan_link(
                selected,
                read_path,
                identity,
                last_identity(&ancestors),
                false,
            )
        } else if metadata.is_dir() {
            let file = checked_open(&parent, name, identity, true)?;
            self.scan_directory(Directory {
                file,
                identity,
                path: selected,
                read_path,
            });
            Ok(())
        } else {
            self.scan_file(
                selected,
                read_path,
                &metadata,
                last_identity(&ancestors),
                None,
                false,
            )
        }
    }

    fn overlaps_storage(
        &mut self,
        path: &Path,
        ancestors: &[FileIdentity],
        directory: Option<FileIdentity>,
    ) -> bool {
        if let Some(storage) = self.storage {
            let storage_id = last_identity(&storage.ancestors);
            let selected = std::path::absolute(path).ok();
            if ancestors.contains(&storage_id)
                || directory == Some(storage_id)
                || selected.as_ref().is_some_and(|p| {
                    p.starts_with(&storage.selected_path) || p.starts_with(&storage.read_path)
                })
            {
                self.skip(path.into(), ScanSkipReason::InsideStorage);
                return true;
            }
            if directory.is_some_and(|dir| {
                storage.ancestors.contains(&dir)
                    || selected
                        .as_ref()
                        .is_some_and(|p| storage.selected_path.starts_with(p))
            }) {
                self.skip(path.into(), ScanSkipReason::ContainsStorage);
                return true;
            }
        }
        false
    }

    fn scan_file(
        &mut self,
        path: PathBuf,
        read_path: PathBuf,
        metadata: &Metadata,
        parent: FileIdentity,
        link: Option<FileLink>,
        from_folder: bool,
    ) -> io::Result<()> {
        if !metadata.is_file() || !self.policy.accepts_file(&path) {
            self.skip(path, ScanSkipReason::UnsupportedFormat);
        } else {
            self.result.candidates.push(SourceCandidate {
                path,
                read_path,
                selected_root: self.result.root.clone(),
                identity: FileIdentity::from_metadata(metadata)?,
                may_alias: has_multiple_links(metadata),
                kind: SourceKind::File {
                    parent,
                    link,
                    from_folder,
                },
            });
        }
        Ok(())
    }

    fn scan_link(
        &mut self,
        path: PathBuf,
        link_path: PathBuf,
        identity: FileIdentity,
        link_parent: FileIdentity,
        from_folder: bool,
    ) -> io::Result<()> {
        let read_path = fs::canonicalize(&link_path)?;
        // A target with no basename can only be a filesystem root.
        if read_path.file_name().is_none() {
            self.skip(path, ScanSkipReason::DirectoryLink);
            return Ok(());
        }
        let (parent, name) = parent_and_name(&read_path)?;
        let (dir, ancestors) = open_absolute_dir(parent)?;
        let metadata = metadata_at(&dir, name)?;
        if metadata.is_dir() {
            self.skip(path, ScanSkipReason::DirectoryLink);
        } else if is_link(&metadata) {
            return Err(io::Error::other(
                "Source link target changed since scanning",
            ));
        } else if self.policy.mode == ImportMode::Move {
            self.skip(path, ScanSkipReason::FileLinkRequiresCopy);
        } else if !self.overlaps_storage(&path, &ancestors, None) {
            self.scan_file(
                path,
                read_path,
                &metadata,
                last_identity(&ancestors),
                Some(FileLink {
                    path: link_path,
                    identity,
                    parent: link_parent,
                }),
                from_folder,
            )?;
        }
        Ok(())
    }

    fn scan_directory(&mut self, dir: Directory) {
        let candidates_before = self.result.candidates.len();
        let skips_before = self.result.skipped.len();
        let Ok(entries) = self.entries(&dir) else {
            return;
        };
        let complete = skips_before == self.result.skipped.len();
        let archive = match self.policy.template {
            FileKind::Galgame => true,
            FileKind::Comic => {
                complete && (self.policy.legacy_directory || is_image_leaf(&entries))
            }
            FileKind::Novel => false,
        };
        if archive {
            let mut members = Vec::new();
            if !complete || !self.archive_members(&dir, &dir.read_path, entries, &mut members) {
                return;
            }
            if members
                .iter()
                .any(|member| member.kind == DirectoryMemberKind::File)
            {
                members.sort_by(|a, b| a.path.cmp(&b.path));
                self.result.candidates.push(SourceCandidate {
                    path: dir.path,
                    read_path: dir.read_path.clone(),
                    selected_root: self.result.root.clone(),
                    identity: dir.identity,
                    may_alias: true,
                    kind: SourceKind::Directory(DirectoryInventory {
                        read_path: dir.read_path,
                        identity: dir.identity,
                        members: members.into(),
                    }),
                });
                return;
            }
        } else {
            for Entry { name, metadata } in entries {
                let path = dir.path.join(&name);
                let read_path = dir.read_path.join(&name);
                let expanded = if is_link(&metadata) {
                    FileIdentity::from_metadata(&metadata).and_then(|identity| {
                        self.scan_link(path.clone(), read_path, identity, dir.identity, true)
                    })
                } else if metadata.is_dir() {
                    self.child_directory(&dir, path.clone(), read_path, Path::new(&name), &metadata)
                        .map(|child| self.scan_directory(child))
                } else {
                    self.scan_file(path.clone(), read_path, &metadata, dir.identity, None, true)
                };
                if let Err(error) = expanded {
                    self.read_failed(path, error);
                }
            }
        }
        if self.result.candidates.len() == candidates_before
            && !self.result.skipped[skips_before..].iter().any(|skip| {
                matches!(
                    skip.reason,
                    ScanSkipReason::ReadFailed(_) | ScanSkipReason::Missing
                )
            })
        {
            self.skip(dir.path, ScanSkipReason::EmptyDirectory);
        }
    }

    fn entries(&mut self, dir: &Directory) -> Result<Vec<Entry>, ()> {
        let entries = cap_fs::read_base_dir(&dir.file)
            .map_err(|error| self.read_failed(dir.path.clone(), error))?;
        let mut visible = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.read_failed(dir.path.clone(), error);
                    continue;
                }
            };
            let name = entry.file_name();
            if is_ignorable_metadata(&name.to_string_lossy()) {
                continue;
            }
            match metadata_at(&dir.file, Path::new(&name)) {
                Ok(metadata) => visible.push(Entry { name, metadata }),
                Err(error) => self.read_failed(dir.path.join(name), error),
            }
        }
        visible.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(visible)
    }

    fn child_directory(
        &self,
        dir: &Directory,
        path: PathBuf,
        read_path: PathBuf,
        name: &Path,
        metadata: &Metadata,
    ) -> io::Result<Directory> {
        let identity = FileIdentity::from_metadata(metadata)?;
        let file = checked_open(&dir.file, name, identity, true)?;
        Ok(Directory {
            file,
            identity,
            path,
            read_path,
        })
    }

    fn archive_members(
        &mut self,
        dir: &Directory,
        root: &Path,
        entries: Vec<Entry>,
        members: &mut Vec<DirectoryMember>,
    ) -> bool {
        let mut complete = true;
        for Entry { name, metadata } in entries {
            let path = dir.path.join(&name);
            let read_path = dir.read_path.join(&name);
            if is_link(&metadata) {
                self.skip(path, ScanSkipReason::ArchiveMemberLink);
                continue;
            }
            if self.policy.legacy_directory
                && self.policy.template == FileKind::Comic
                && metadata.is_file()
                && !crate::pipeline::archive::is_image_filename(&name.to_string_lossy())
            {
                self.skip(path, ScanSkipReason::UnsupportedFormat);
                continue;
            }
            let kind = if metadata.is_dir() {
                DirectoryMemberKind::Directory
            } else if metadata.is_file() {
                DirectoryMemberKind::File
            } else {
                self.skip(path, ScanSkipReason::UnsupportedFormat);
                continue;
            };
            let member_path = read_path
                .strip_prefix(root)
                .expect("member is below its root");
            let identity = match FileIdentity::from_metadata(&metadata) {
                Ok(identity) => identity,
                Err(error) => {
                    self.read_failed(path, error);
                    complete = false;
                    continue;
                }
            };
            members.push(DirectoryMember {
                path: member_path.into(),
                identity,
                kind,
            });
            if kind == DirectoryMemberKind::Directory {
                let child = match self.child_directory(
                    dir,
                    path.clone(),
                    read_path,
                    Path::new(&name),
                    &metadata,
                ) {
                    Ok(child) => child,
                    Err(error) => {
                        self.read_failed(path, error);
                        complete = false;
                        continue;
                    }
                };
                let skips = self.result.skipped.len();
                match self.entries(&child) {
                    Ok(entries) => {
                        complete &= skips == self.result.skipped.len();
                        complete &= self.archive_members(&child, root, entries, members);
                    }
                    Err(()) => complete = false,
                }
            }
        }
        complete
    }
}

fn has_multiple_links(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use cap_fs::MetadataExt;
        metadata.nlink() != 1
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn metadata_at(parent: &File, name: &Path) -> io::Result<Metadata> {
    cap_fs::stat(parent, name, FollowSymlinks::No)
}

fn parent_and_name(path: &Path) -> io::Result<(&Path, &Path)> {
    path.parent()
        .zip(path.file_name().map(Path::new))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Source has no file name"))
}

fn last_identity(ancestors: &[FileIdentity]) -> FileIdentity {
    *ancestors
        .last()
        .expect("an opened directory has an identity")
}

fn is_image_leaf(entries: &[Entry]) -> bool {
    let mut regular = entries.iter().filter(|e| !is_link(&e.metadata));
    let is_image = |e: &Entry| e.metadata.is_file() && is_image_filename(&e.name.to_string_lossy());
    regular.next().is_some_and(is_image) && regular.all(is_image)
}

fn prefer_whole_directories(results: &mut [SourceScan]) {
    let mut directories: Vec<_> = results
        .iter()
        .flat_map(|result| &result.candidates)
        .filter_map(|source| {
            source.directory().map(|inventory| {
                (
                    source.path.clone(),
                    source.read_path.clone(),
                    inventory.members.clone(),
                )
            })
        })
        .collect();
    if directories.is_empty() {
        return;
    }
    directories.sort_by_key(|(_, root, _)| root.components().count());
    let mut by_path = HashMap::new();
    let mut by_member = HashMap::new();
    for (path, root, members) in &directories {
        by_path.entry(root.as_path()).or_insert(path);
        for member in members.iter() {
            by_member.entry(member.identity).or_insert(path);
        }
    }
    for result in results {
        // A selected member may be legal inside the chosen archive even
        // when the schema would reject it as a standalone resource.
        for skip in &mut result.skipped {
            if skip.path == result.root
                && skip.reason == ScanSkipReason::UnsupportedFormat
                && let Ok((_, _, identity, _)) = source_footprint(&skip.path)
                && let Some(directory) = by_member.get(&identity)
            {
                skip.reason = ScanSkipReason::CoveredByDirectory((*directory).clone());
            }
        }
        result.candidates.retain(|source| {
            let ancestor = |path: &Path| {
                path.ancestors()
                    .skip(1)
                    .filter_map(|p| by_path.get(p))
                    .last()
            };
            let covered = ancestor(source.entry_path())
                .or_else(|| ancestor(source.read_path()))
                .or_else(|| by_member.get(&source.identity));
            if let Some(path) = covered {
                result.skipped.push(ScanSkip {
                    path: source.path.clone(),
                    reason: ScanSkipReason::CoveredByDirectory((*path).clone()),
                });
            }
            covered.is_none()
        });
    }
}
