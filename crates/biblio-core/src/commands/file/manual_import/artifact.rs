use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

use cap_primitives::fs as cap;
use sha2::{Digest, Sha256};

use crate::{
    commands::file::folder_import::{DirectoryMemberKind, SourceCandidate},
    library::ServiceState,
};

use super::{
    Attempt,
    cleanup::Member,
    disk::{self, Object},
    error, path_string,
};

pub(super) struct StageFile {
    dir: File,
    dir_identity: Object,
    file: File,
    file_identity: Object,
}

pub(super) struct Artifact {
    pub workspace: Object,
    pub identity: Object,
    pub size: i64,
    pub sha256: String,
}

impl StageFile {
    pub async fn create(app: &ServiceState, attempt: &Attempt) -> Result<Self, String> {
        let dir = attempt.open_target().map_err(error)?;
        let workspace_name = Path::new(
            attempt
                .work()
                .file_name()
                .ok_or("Invalid workspace filename")?,
        );
        let workspace = disk::create_dir(&dir, workspace_name, true).map_err(error)?;
        let dir_identity = Object::of(&workspace).map_err(error)?;
        disk::sync(&dir).map_err(error)?;
        sqlx::query(
            "UPDATE manual_import_attempts SET work_directory_identity = ? WHERE attempt = ?",
        )
        .bind(serde_json::to_string(&dir_identity).map_err(error)?)
        .bind(&attempt.attempt)
        .execute(&app.pool)
        .await
        .map_err(error)?;
        let file = disk::create_file(&workspace, Path::new("staged")).map_err(error)?;
        let file_identity = Object::of(&file).map_err(error)?;
        disk::sync(&workspace).map_err(error)?;
        sqlx::query("UPDATE manual_import_attempts SET staged_identity = ? WHERE attempt = ?")
            .bind(serde_json::to_string(&file_identity).map_err(error)?)
            .bind(&attempt.attempt)
            .execute(&app.pool)
            .await
            .map_err(error)?;
        Ok(Self {
            dir: workspace,
            dir_identity,
            file,
            file_identity,
        })
    }

    pub fn write(
        self,
        source: &SourceCandidate,
        record_members: bool,
        include_directories: bool,
    ) -> Result<(Artifact, Vec<Member>), String> {
        let mut members = Vec::new();
        let mut file = self.file;
        if let Some(inventory) = source.directory() {
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for member in inventory.members() {
                let entry = source.read_path().join(&member.path);
                let name = member
                    .path
                    .components()
                    .map(|part| part.as_os_str().to_str().ok_or("Invalid ZIP member name"))
                    .collect::<Result<Vec<_>, _>>()?
                    .join("/");
                let key = path_string(&member.path)?;
                match member.kind {
                    DirectoryMemberKind::Directory => {
                        if include_directories {
                            zip.add_directory(name, options).map_err(error)?;
                        }
                        if record_members && include_directories {
                            let directory = disk::directory(&entry).map_err(error)?;
                            if super::folder_import::FileIdentity::of_open_file(&directory)
                                .map_err(error)?
                                != member.identity
                            {
                                return Err(format!(
                                    "Directory changed while archiving: {}",
                                    entry.display()
                                ));
                            }
                            members.push(Member::new(key, &entry, &directory, None)?);
                        }
                    }
                    DirectoryMemberKind::File => {
                        let mut input = inventory.open_file(&member.path).map_err(error)?;
                        let large_file =
                            input.metadata().map_err(error)?.len() > u64::from(u32::MAX);
                        zip.start_file(name, options.large_file(large_file))
                            .map_err(error)?;
                        let digest = transfer(&mut input, &mut zip).map_err(error)?;
                        if record_members {
                            members.push(Member::new(key, &entry, &input, Some(digest))?);
                        }
                    }
                }
            }
            source.check_directory().map_err(error)?;
            if record_members {
                let directory = disk::directory(source.read_path()).map_err(error)?;
                members.push(Member::new("", source.read_path(), &directory, None)?);
            }
            file = zip.finish().map_err(error)?;
        } else {
            let mut input = source.open_file().map_err(error)?;
            let digest = transfer(&mut input, &mut file).map_err(error)?;
            if record_members {
                members.push(Member::new("", source.read_path(), &input, Some(digest))?);
            }
        }
        file.sync_all().map_err(error)?;
        disk::sync(&self.dir).map_err(error)?;
        file.rewind().map_err(error)?;
        let (size, sha256) = transfer(&mut file, &mut io::sink()).map_err(error)?;
        Ok((
            Artifact {
                workspace: self.dir_identity,
                identity: self.file_identity,
                size,
                sha256,
            },
            members,
        ))
    }
}

/// Digest the bytes that reached the destination and reject changes during the read.
pub(super) fn transfer(input: &mut File, output: &mut impl Write) -> io::Result<(i64, String)> {
    let before = input.metadata()?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut size = 0u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let chunk = &buffer[..read];
        output.write_all(chunk)?;
        digest.update(chunk);
        size += read as u64;
    }
    let after = input.metadata()?;
    if size != before.len()
        || after.len() != before.len()
        || before.modified()? != after.modified()?
    {
        return Err(io::Error::other("File changed while reading"));
    }
    let hash: [u8; 32] = digest.finalize().into();
    let sha256 = hash.into_iter().map(|byte| format!("{byte:02x}")).collect();
    Ok((i64::try_from(size).map_err(io::Error::other)?, sha256))
}

pub(super) fn verify(
    mut file: File,
    identity: &Object,
    size: i64,
    sha: &str,
) -> Result<(), String> {
    identity.check(&file).map_err(error)?;
    let actual = transfer(&mut file, &mut io::sink()).map_err(error)?;
    if actual.0 != size || actual.1 != sha {
        return Err("The published artifact changed".into());
    }
    Ok(())
}

fn leaf_in<'a>(path: &'a Path, parent: &Path) -> Result<&'a Path, String> {
    disk::leaf(path.strip_prefix(parent).map_err(error)?).map_err(error)
}

fn optional_entry(dir: &File, leaf: &Path) -> Result<Option<File>, String> {
    match disk::open_at(dir, leaf) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(e)),
    }
}

/// Remove known staging objects. To undo publication, first isolate and
/// recheck the candidate so a replacement at the same name stays untouched.
pub(super) fn clear(attempt: &Attempt, dir: &File, rollback: bool) -> Result<(), String> {
    let work_leaf = leaf_in(attempt.work(), attempt.target())?;
    let workspace = optional_entry(dir, work_leaf)?;
    let Some(workspace) = workspace else {
        if rollback && let Some(path) = &attempt.final_path {
            let leaf = leaf_in(Path::new(path), attempt.target())?;
            if let Some(file) = optional_entry(dir, leaf)?
                && let Some(identity) = &attempt.final_identity
                && serde_json::from_str::<Object>(identity)
                    .map_err(error)?
                    .check(&file)
                    .is_ok()
            {
                return Err(format!(
                    "Publication at {path} has no private staging witness"
                ));
            }
        }
        return Ok(());
    };
    let identity: Object = serde_json::from_str(
        attempt
            .work_directory_identity
            .as_deref()
            .ok_or("Workspace ownership is unknown")?,
    )
    .map_err(error)?;
    identity.check(&workspace).map_err(error)?;
    let staged = leaf_in(Path::new(&attempt.staged_path), attempt.work())?;
    if rollback && let Some(path) = &attempt.final_path {
        let published = leaf_in(Path::new(path), attempt.target())?;
        let withdrawn = Path::new("withdrawn");
        let expected: Object = serde_json::from_str(
            attempt
                .final_identity
                .as_deref()
                .ok_or("Missing publication identity")?,
        )
        .map_err(error)?;
        if optional_entry(&workspace, withdrawn)?.is_none()
            && let Some(file) = optional_entry(dir, published)?
            && expected.check(&file).is_ok()
        {
            disk::rename_exclusive(dir, published, &workspace, withdrawn).map_err(error)?;
            disk::sync(dir).map_err(error)?;
            disk::sync(&workspace).map_err(error)?;
        }
        if let Some(file) = optional_entry(&workspace, withdrawn)? {
            let size = attempt.artifact_size.ok_or("Missing publication length")?;
            let digest = attempt
                .artifact_sha256
                .as_deref()
                .ok_or("Missing publication digest")?;
            if verify(file, &expected, size, digest).is_err() {
                disk::rename_exclusive(&workspace, withdrawn, dir, published).map_err(|e| {
                    format!(
                        "Unexpected object isolated at {}: {e}",
                        attempt.work().join(withdrawn).display()
                    )
                })?;
                disk::sync(dir).map_err(error)?;
                disk::sync(&workspace).map_err(error)?;
            } else {
                cap::remove_file(&workspace, withdrawn).map_err(error)?;
            }
        }
    }
    if let Some(file) = optional_entry(&workspace, staged)? {
        let expected: Object = serde_json::from_str(
            attempt
                .staged_identity
                .as_deref()
                .ok_or("Staged file ownership is unknown")?,
        )
        .map_err(error)?;
        expected.check(&file).map_err(error)?;
        cap::remove_file(&workspace, staged).map_err(error)?;
    }
    disk::sync(&workspace).map_err(error)?;
    identity
        .check(&disk::open_at(dir, work_leaf).map_err(error)?)
        .map_err(error)?;
    cap::remove_dir(dir, work_leaf).map_err(error)?;
    disk::sync(dir).map_err(error)
}

pub(super) fn member_path(source: &str, relative: &str) -> PathBuf {
    let source = Path::new(source);
    if relative.is_empty() {
        source.to_owned()
    } else {
        source.join(relative)
    }
}
