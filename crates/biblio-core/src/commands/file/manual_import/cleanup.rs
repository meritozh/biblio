use std::{
    fs::File,
    io::{self},
    path::{Component, Path, PathBuf},
};

use cap_primitives::fs as cap;
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::{
    Attempt, RecoveryWork, artifact, blocking,
    disk::{self, Object},
    error, locations, path_string,
};
use crate::{commands::file::folder_import::SourceCandidate, library::ServiceState};

#[derive(sqlx::FromRow)]
pub(super) struct Member {
    relative_path: String,
    kind: String,
    source_identity: String,
    parent_identity: String,
    size: Option<i64>,
    sha256: Option<String>,
    cleanup_state: String,
    isolation_path: Option<String>,
    cleanup_detail: Option<String>,
}

impl Member {
    pub fn new(
        relative: &str,
        path: &Path,
        file: &File,
        digest: Option<(i64, String)>,
    ) -> Result<Self, String> {
        let (parent, leaf) = disk::parent(path).map_err(error)?;
        let source = Object::of(file).map_err(error)?;
        source
            .check(&disk::open_at(&parent, leaf).map_err(error)?)
            .map_err(error)?;
        let (size, sha256) = digest.map_or((None, None), |(size, sha)| (Some(size), Some(sha)));
        Ok(Self {
            relative_path: relative.to_owned(),
            kind: if size.is_some() {
                "file".into()
            } else {
                "directory".into()
            },
            source_identity: serde_json::to_string(&source).map_err(error)?,
            parent_identity: serde_json::to_string(&Object::of(&parent).map_err(error)?)
                .map_err(error)?,
            size,
            sha256,
            cleanup_state: "pending".into(),
            isolation_path: None,
            cleanup_detail: None,
        })
    }

    fn directory(&self) -> bool {
        self.kind == "directory"
    }

    fn source(&self, attempt: &Attempt) -> PathBuf {
        artifact::member_path(&attempt.source_read_path, &self.relative_path)
    }
}

#[derive(Serialize, Deserialize)]
struct Isolation {
    workspace: Object,
}

pub(super) async fn register(
    db: &mut SqliteConnection,
    attempt: &str,
    members: Vec<Member>,
) -> Result<(), String> {
    for m in members {
        sqlx::query("INSERT INTO manual_import_members (attempt, relative_path, kind, source_identity, parent_identity, size, sha256, cleanup_state) VALUES (?, ?, ?, ?, ?, ?, ?, 'pending')")
            .bind(attempt).bind(m.relative_path).bind(m.kind).bind(m.source_identity).bind(m.parent_identity)
            .bind(m.size).bind(m.sha256).execute(&mut *db).await.map_err(error)?;
    }
    Ok(())
}

async fn pending(pool: &SqlitePool, attempt: &str) -> Result<Vec<Member>, String> {
    // Children before parents, including the selected root ("").
    sqlx::query_as("SELECT * FROM manual_import_members WHERE attempt = ? AND cleanup_state IN ('pending', 'isolating', 'isolated') ORDER BY length(relative_path) DESC")
        .bind(attempt).fetch_all(pool).await.map_err(error)
}

pub(super) async fn remaining(
    pool: &SqlitePool,
    attempt: &Attempt,
) -> Result<Vec<RecoveryWork>, String> {
    Ok(pending(pool, &attempt.attempt)
        .await?
        .into_iter()
        .flat_map(|member| {
            let source = RecoveryWork::CleanSource(member.source(attempt));
            std::iter::once(source).chain(
                member
                    .isolation_path
                    .map(|p| RecoveryWork::InspectIsolatedSource(p.into())),
            )
        })
        .collect())
}

pub(super) async fn check_pending(
    db: &mut SqliteConnection,
    source: &SourceCandidate,
    identity: &Object,
) -> Result<(), String> {
    let source_path = source.read_path();
    let source_tree = source.directory().is_some();
    let unrecorded: Vec<(String, String)> = sqlx::query_as(
        "SELECT source_read_path, source_identity FROM manual_import_attempts WHERE file_id IS NULL",
    ).fetch_all(&mut *db).await.map_err(error)?;
    let members: Vec<(String, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT a.source_read_path, m.relative_path, m.kind, m.source_identity, m.isolation_path
         FROM manual_import_members m JOIN manual_import_attempts a USING(attempt)
         WHERE a.file_id IS NOT NULL AND m.cleanup_state IN ('pending','isolating','isolated')",
    )
    .fetch_all(&mut *db)
    .await
    .map_err(error)?;
    for (path, encoded) in unrecorded {
        if *identity == serde_json::from_str::<Object>(&encoded).map_err(error)?
            || source_path.starts_with(&path)
            || (source_tree && Path::new(&path).starts_with(source_path))
        {
            return Err(format!(
                "The earlier import at {path} must be resolved first"
            ));
        }
    }
    for (root, member, kind, encoded, isolated) in members {
        let path = artifact::member_path(&root, &member);
        if (*identity == serde_json::from_str::<Object>(&encoded).map_err(error)?
            && !(kind == "directory" && source_path != path))
            || source_path == path
            || (source_tree && path.starts_with(source_path))
            || isolated.as_ref().is_some_and(|p| {
                source_path.starts_with(p) || source_tree && Path::new(p).starts_with(source_path)
            })
        {
            return Err(format!("The earlier import still uses {}", path.display()));
        }
    }
    Ok(())
}

pub(super) async fn finish(
    app: &ServiceState,
    attempt: &Attempt,
    id: i64,
) -> Result<Option<String>, String> {
    let mut db = app.pool.acquire().await.map_err(error)?;
    let root = locations::root(&mut db).await?;
    let locals = locations::paths(&mut db).await?;
    drop(db);

    let mut problems = Vec::new();
    for member in pending(&app.pool, &attempt.attempt).await? {
        if let Err(problem) = finish_member(app, attempt, member, &locals, &root, id).await {
            problems.push(problem);
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let retained: Vec<String> = sqlx::query_scalar(
        "SELECT cleanup_detail FROM manual_import_members WHERE attempt = ? AND cleanup_state = 'retained' ORDER BY relative_path",
    ).bind(&attempt.attempt).fetch_all(&app.pool).await.map_err(error)?;
    Ok((!retained.is_empty()).then(|| retained.join("; ")))
}

async fn finish_member(
    app: &ServiceState,
    attempt: &Attempt,
    member: Member,
    locals: &[locations::LocalPath],
    root: &str,
    id: i64,
) -> Result<(), String> {
    let source = member.source(attempt);
    let expected: Object = serde_json::from_str(&member.source_identity).map_err(error)?;
    let parent_identity: Object = serde_json::from_str(&member.parent_identity).map_err(error)?;
    let (parent, name) =
        disk::parent(&source).map_err(|e| format!("Cannot verify {}: {e}", source.display()))?;
    parent_identity
        .check(&parent)
        .map_err(|e| format!("Cannot verify {}: {e}", source.display()))?;
    let directory = member.directory();
    let catalog_overlap = |object_path: &Path| {
        locations::catalog_overlap(
            locals,
            root,
            &source,
            &expected,
            directory.then_some(object_path),
            Some(id),
        )
    };
    let relative = member.relative_path.clone();
    let name = name.to_owned();
    let mut isolation = member.isolation_path.as_ref().map(PathBuf::from);
    let mut workspace_id = member
        .cleanup_detail
        .as_deref()
        .map(serde_json::from_str::<Isolation>)
        .transpose()
        .map_err(error)?;
    let starting = isolation.is_none();
    if starting {
        let reason = catalog_overlap(&source)?;
        let initial = preflight(
            &parent,
            &name,
            &source,
            &expected,
            &member,
            reason.as_deref(),
        )
        .await?;
        if let Some(initial) = initial {
            return record_outcome(&app.pool, &attempt.attempt, &relative, initial).await;
        }
        let workspace = source.with_file_name(format!(".biblio-source-{}", Uuid::new_v4()));
        set_isolation(&app.pool, &attempt.attempt, &relative, &workspace, None).await?;
        let leaf = Path::new(workspace.file_name().ok_or("Invalid isolation name")?);
        let dir = disk::create_dir(&parent, leaf, true).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        let identity = Isolation {
            workspace: Object::of(&dir).map_err(error)?,
        };
        set_isolation(
            &app.pool,
            &attempt.attempt,
            &relative,
            &workspace,
            Some(&identity),
        )
        .await?;
        isolation = Some(workspace);
        workspace_id = Some(identity);
    }
    let workspace = isolation.expect("workspace assigned");
    if workspace.parent() != source.parent() {
        return Err("Source isolation is outside its recorded parent".into());
    }
    let worker_path = source.clone();
    let worker_workspace = workspace.clone();
    let worker_relative = relative.clone();
    let workspace_leaf = workspace
        .file_name()
        .map(Path::new)
        .ok_or("Invalid isolation name")?
        .to_owned();
    let workspace_dir = match disk::open_at(&parent, &workspace_leaf) {
        Ok(dir) => dir,
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && member.cleanup_state == "isolating"
                && workspace_id.is_none() =>
        {
            set_pending(&app.pool, &attempt.attempt, &relative).await?;
            return Err(format!("Retry source cleanup at {}", source.display()));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && member.cleanup_state == "isolated" => {
            let outcome = if exists_at(&parent, &name)? {
                Outcome::Retained(format!("{} was restored or replaced", source.display()))
            } else {
                Outcome::Completed
            };
            return record_outcome(&app.pool, &attempt.attempt, &relative, outcome).await;
        }
        Err(e) => {
            return Err(format!(
                "Cannot verify isolation {}: {e}",
                workspace.display()
            ));
        }
    };
    let workspace_id =
        workspace_id.ok_or_else(|| format!("Ownership is unknown at {}", workspace.display()))?;
    workspace_id
        .workspace
        .check(&workspace_dir)
        .map_err(error)?;
    let isolated = Path::new("isolated");
    let has_isolated = exists_at(&workspace_dir, isolated)?;
    let reason = if has_isolated {
        catalog_overlap(&workspace.join(isolated))?
    } else if member.cleanup_state != "isolated" {
        let reason = if starting { None } else { catalog_overlap(&source)? };
        if let Some(outcome) = preflight(
            &parent,
            &name,
            &source,
            &expected,
            &member,
            reason.as_deref(),
        )
        .await?
        {
            record_outcome(&app.pool, &attempt.attempt, &relative, outcome).await?;
            cap::remove_dir(&parent, &workspace_leaf).map_err(error)?;
            return disk::sync(&parent).map_err(error);
        }
        disk::rename_exclusive(&parent, &name, &workspace_dir, isolated).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        disk::sync(&workspace_dir).map_err(error)?;
        #[cfg(test)]
        super::tests::checkpoint("isolated", app, Some(&workspace.join(isolated))).await;
        #[cfg(feature = "native-import-acceptance")]
        crate::imports::acceptance::wait(app, "isolated", &workspace.join(isolated)).await;
        None
    } else {
        None
    };
    sqlx::query("UPDATE manual_import_members SET cleanup_state = 'isolated' WHERE attempt = ? AND relative_path = ?")
        .bind(&attempt.attempt).bind(&worker_relative).execute(&app.pool).await.map_err(error)?;

    let outcome = blocking(move || {
        let result = if !exists_at(&workspace_dir, isolated)? {
            Outcome::Completed
        } else {
            let verified = check_object(&workspace_dir, isolated, &expected, &member)?;
            if let Some(reason) = reason
                .or_else(|| verified.map(|reason| format!("{}: {reason}", worker_path.display())))
            {
                disk::rename_exclusive(&workspace_dir, isolated, &parent, &name).map_err(|e| {
                    format!(
                        "Cannot restore {} from {}: {e}",
                        worker_path.display(),
                        worker_workspace.join(isolated).display()
                    )
                })?;
                disk::sync(&parent).map_err(error)?;
                Outcome::Retained(reason)
            } else {
                if directory {
                    cap::remove_dir(&workspace_dir, isolated).map_err(error)?;
                } else {
                    cap::remove_file(&workspace_dir, isolated).map_err(error)?;
                }
                Outcome::Completed
            }
        };
        disk::sync(&workspace_dir).map_err(error)?;
        Ok(result)
    })
    .await?;

    let (parent, _) = disk::parent(&workspace).map_err(error)?;
    parent_identity.check(&parent).map_err(error)?;
    workspace_id
        .workspace
        .check(&disk::open_at(&parent, &workspace_leaf).map_err(error)?)
        .map_err(error)?;
    cap::remove_dir(&parent, &workspace_leaf).map_err(error)?;
    disk::sync(&parent).map_err(error)?;
    record_outcome(&app.pool, &attempt.attempt, &relative, outcome).await
}

async fn preflight(
    parent: &File,
    name: &Path,
    source: &Path,
    expected: &Object,
    member: &Member,
    reason: Option<&str>,
) -> Result<Option<Outcome>, String> {
    if let Some(reason) = reason {
        return Ok(Some(Outcome::Retained(reason.to_owned())));
    }
    if !exists_at(parent, name)? {
        if Object::of(parent).map_err(error)?.volume != expected.volume {
            return Err(format!(
                "Cannot verify the source volume at {}",
                source.display()
            ));
        }
        return Ok(Some(Outcome::Completed));
    }
    // Identity and content are checked again after the exclusive move.
    let result = check_type_and_identity(parent, name, expected)?;
    if let Some(reason) = result {
        return Ok(Some(Outcome::Retained(format!(
            "{}: {reason}",
            source.display()
        ))));
    }
    if member.directory() {
        let dir = disk::open_at(parent, name).map_err(error)?;
        if cap::read_base_dir(&dir)
            .map_err(error)?
            .next()
            .transpose()
            .map_err(error)?
            .is_some()
        {
            return Ok(Some(Outcome::Retained(format!(
                "{} contains files outside this import",
                source.display()
            ))));
        }
    }
    Ok(None)
}

fn check_type_and_identity(
    parent: &File,
    name: &Path,
    expected: &Object,
) -> Result<Option<String>, String> {
    let meta = cap::stat(parent, name, cap::FollowSymlinks::No).map_err(error)?;
    if super::folder_import::identity::is_link(&meta) || !(meta.is_file() || meta.is_dir()) {
        return Ok(Some("Source changed since it was read".into()));
    }
    let object = disk::open_at(parent, name).map_err(error)?;
    let actual = Object::of(&object).map_err(error)?;
    if expected.volume != actual.volume {
        return Err(format!(
            "Cannot verify source volume for {}",
            name.display()
        ));
    }
    Ok((actual != *expected).then(|| "Source object changed since it was read".into()))
}

fn check_object(
    parent: &File,
    name: &Path,
    expected: &Object,
    member: &Member,
) -> Result<Option<String>, String> {
    if let Some(reason) = check_type_and_identity(parent, name, expected)? {
        return Ok(Some(reason));
    }
    let mut file = disk::open_at(parent, name).map_err(error)?;
    if member.directory() {
        if cap::read_base_dir(&file)
            .map_err(error)?
            .next()
            .transpose()
            .map_err(error)?
            .is_some()
        {
            return Ok(Some(
                "Source directory contains files outside this import".into(),
            ));
        }
    } else {
        let (size, digest) = artifact::transfer(&mut file, &mut io::sink()).map_err(error)?;
        if Some(size) != member.size || Some(&digest) != member.sha256.as_ref() {
            return Ok(Some("Source content changed after copying".into()));
        }
    }
    Ok(None)
}

fn exists_at(parent: &File, name: &Path) -> Result<bool, String> {
    match cap::stat(parent, name, cap::FollowSymlinks::No) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(error(e)),
    }
}

enum Outcome {
    Completed,
    Retained(String),
}

async fn record_outcome(
    pool: &SqlitePool,
    attempt: &str,
    relative: &str,
    outcome: Outcome,
) -> Result<(), String> {
    let (state, detail) = match outcome {
        Outcome::Completed => ("done", None),
        Outcome::Retained(reason) => ("retained", Some(reason)),
    };
    sqlx::query("UPDATE manual_import_members SET cleanup_state = ?, cleanup_detail = ? WHERE attempt = ? AND relative_path = ?")
        .bind(state).bind(detail).bind(attempt).bind(relative).execute(pool).await.map_err(error)?;
    Ok(())
}

async fn set_isolation(
    pool: &SqlitePool,
    attempt: &str,
    relative: &str,
    workspace: &Path,
    address: Option<&Isolation>,
) -> Result<(), String> {
    let data = address
        .map(serde_json::to_string)
        .transpose()
        .map_err(error)?;
    sqlx::query("UPDATE manual_import_members SET cleanup_state = 'isolating', isolation_path = ?, cleanup_detail = ? WHERE attempt = ? AND relative_path = ?")
        .bind(path_string(workspace)?).bind(data).bind(attempt).bind(relative).execute(pool).await.map_err(error)?;
    Ok(())
}

async fn set_pending(pool: &SqlitePool, attempt: &str, relative: &str) -> Result<(), String> {
    sqlx::query("UPDATE manual_import_members SET cleanup_state = 'pending', isolation_path = NULL, cleanup_detail = NULL WHERE attempt = ? AND relative_path = ?")
        .bind(attempt).bind(relative).execute(pool).await.map_err(error)?;
    Ok(())
}

pub(super) async fn restore_isolated(app: &ServiceState, attempt: &Attempt) -> Result<(), String> {
    for member in pending(&app.pool, &attempt.attempt).await? {
        let Some(isolation) = &member.isolation_path else {
            continue;
        };
        let Some(identity) = &member.cleanup_detail else {
            continue;
        };
        let workspace = Path::new(isolation);
        let source = member.source(attempt);
        if workspace.parent() != source.parent()
            || Path::new(&member.relative_path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("Invalid isolation location".into());
        }
        let (parent, name) = disk::parent(&source).map_err(error)?;
        serde_json::from_str::<Object>(&member.parent_identity)
            .map_err(error)?
            .check(&parent)
            .map_err(error)?;
        let leaf = workspace
            .file_name()
            .map(Path::new)
            .ok_or("Invalid isolation name")?;
        let dir = disk::open_at(&parent, leaf).map_err(error)?;
        serde_json::from_str::<Isolation>(identity)
            .map_err(error)?
            .workspace
            .check(&dir)
            .map_err(error)?;
        let isolated = Path::new("isolated");
        if exists_at(&dir, isolated)? {
            disk::rename_exclusive(&dir, isolated, &parent, name).map_err(|e| {
                format!(
                    "Cannot restore {} from {}: {e}",
                    source.display(),
                    workspace.display()
                )
            })?;
            disk::sync(&dir).map_err(error)?;
            disk::sync(&parent).map_err(error)?;
        }
        cap::remove_dir(&parent, leaf).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
    }
    Ok(())
}
