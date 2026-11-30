use super::{recovery::recover_one, *};
use crate::imports::review::{CatalogTitles, same_conflicts};

use super::super::{
    create_replace::{NewFileRecord, insert_file_record},
    storage_files::{self, build_novel_filename, sanitize_filename},
    validate_display_name,
};
use artifact::{Artifact, StageFile};
use authority::{Authority, Stage};

pub async fn commit(
    app: &Library,
    target: &ImportTarget,
    item: ReviewedItem,
) -> Result<Receipt, String> {
    commit_with(app, target, item, None, None).await
}

pub(crate) async fn commit_reviewed(
    app: &Library, target: &ImportTarget, item: ReviewedItem, review: ReviewCheck,
) -> Result<Receipt, String> {
    let version = review.replacement.clone();
    commit_with(app, target, item, Some(review), version).await
}

pub(in crate::commands::file) async fn commit_replacement(
    app: &Library, target: &ImportTarget, item: ReviewedItem, version: BookVersion,
) -> Result<Receipt, String> {
    commit_with(app, target, item, None, Some(version)).await
}

async fn commit_with(
    app: &Library, target: &ImportTarget, mut item: ReviewedItem, review: Option<ReviewCheck>,
    version: Option<BookVersion>,
) -> Result<Receipt, String> {
    let _writer = app.import_writer.lock().await;
    let key = item.attempt.to_string();
    if let Some(id) = file_id(&app.pool, &key).await? {
        let item = recover_one(app, &key, false).await?;
        return Ok(receipt(
            item.as_ref(),
            Uuid::parse_str(&key).map_err(error)?,
            id,
        ));
    }
    if let Some(result) = recover_one(app, &key, false).await? {
        return Err(format!("This import already started: {:?}", result.state));
    }
    if target.library != app.imports.id {
        return Err("This import targets a different library".into());
    }
    let title = validate_display_name(&item.display_name)?;
    let cover = item.cover.take();
    let packed_cover = blocking(move || {
        cover
            .map(|data| {
                crate::commands::cover::compress_cover_bytes(&data)
                    .map_err(|e| format!("Failed to compress cover: {e}"))
            })
            .transpose()
    })
    .await?;
    let source = item.source.clone();
    let attempt = begin(app, target, &item, source.clone()).await?;
    let key = attempt.attempt.clone();
    let result = write_and_catalog(app, &attempt, target, source, item, title, packed_cover, review.as_ref(), version.as_ref()).await;
    match result {
        Ok(id) => {
            let recovered = recover_one(app, &key, false).await?;
            let mut result = receipt(recovered.as_ref(), attempt.uuid()?, id);
            if let Some(version) = version {
                match replacement::dispose(app, &key, true).await {
                    Ok(()) => dismiss_recovery(app, attempt.uuid()?),
                    Err(reason) => {
                        let warning = format!("Imported replacement #{id}; remove previous file #{} separately: {reason}", version.id);
                        sqlx::query("UPDATE manual_import_attempts SET warning = ? WHERE attempt = ?")
                            .bind(&warning).bind(&key).execute(&app.pool).await.map_err(error)?;
                        result.warning = Some(warning);
                    }
                }
            }
            Ok(result)
        }
        Err(problem) => {
            // A failed COMMIT response can still mean SQLite recorded the book.
            // Leave the evidence intact if the catalog cannot answer that question.
            let imported = file_id(&app.pool, &key).await?;
            let outcome = recover_one(app, &key, false).await?;
            if let Some(id) = imported {
                return Ok(receipt(outcome.as_ref(), attempt.uuid()?, id));
            }
            Err(problem)
        }
    }
}

fn receipt(item: Option<&RecoveryItem>, attempt: Uuid, file_id: i64) -> Receipt {
    let (source_retained, warning) = match item.map(|item| &item.state) {
        Some(RecoveryState::Imported {
            source_retained,
            warning,
            ..
        }) => (source_retained.clone(), warning.clone()),
        Some(RecoveryState::NeedsInspection { reason, .. }) if item.is_some_and(|item| {
            item.remaining.iter().any(|work| matches!(work, RecoveryWork::VerifyPreviousBook { .. }))
        }) => (None, Some(reason.clone())),
        Some(RecoveryState::NeedsInspection { reason, .. }) => (Some(reason.clone()), None),
        Some(RecoveryState::WaitingForVolume(path)) => {
            (Some(format!("Awaiting {}", path.display())), None)
        }
        _ => (None, None),
    };
    Receipt {
        attempt,
        file_id,
        source_retained,
        warning,
    }
}

async fn begin(
    app: &ServiceState,
    target: &ImportTarget,
    item: &ReviewedItem,
    source: SourceCandidate,
) -> Result<Attempt, String> {
    let _position = app.positions.lock().await;
    locations::check_pending_rename(&app.pool, &target.directory).await?;
    if target.mode == ImportMode::Move && source.link_identity().is_some() {
        return Err("A file link can only be imported in Copy mode".into());
    }
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    check_rules(&mut tx, target).await?;
    let source_path = path_string(source.path())?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM files WHERE path = ?)")
        .bind(source_path)
        .fetch_one(&mut *tx)
        .await
        .map_err(error)?
    {
        return Err("FILE_ALREADY_EXISTS".into());
    }
    let dir_source = source.directory().is_some();
    let current_source = if dir_source {
        source.check_directory().map_err(error)?;
        disk::directory(source.read_path()).map_err(error)?
    } else {
        source.open_file().map_err(error)?
    };
    let source_object = Object::of(&current_source).map_err(error)?;
    if source.read_path().starts_with(&target.storage_root)
        || source.entry_path().starts_with(&target.storage_root)
        || (dir_source && target.storage_root.starts_with(source.read_path()))
    {
        return Err("SOURCE_ALREADY_IN_STORAGE".into());
    }
    cleanup::check_pending(&mut tx, &source, &source_object).await?;
    locations::check_source_location(&mut tx, source.entry_path(), dir_source).await?;
    if target.mode == ImportMode::Move {
        let locals = locations::paths(&mut tx).await?;
        let root = locations::root(&mut tx).await?;
        let path = source.read_path().to_path_buf();
        let identity = source_object.clone();
        if let Some(reason) = blocking(move || {
            locations::catalog_overlap(&locals, &root, &path, &identity, dir_source.then_some(path.as_path()), None)
        }).await? {
            return Err(reason);
        }
    }
    let root = disk::directory(&target.storage_root).map_err(error)?;
    target.storage.check(&root).map_err(error)?;
    let folder = target
        .directory
        .file_name()
        .map(Path::new)
        .ok_or("Invalid category directory")?;
    let expected_directory = target.directory_object.as_ref().or_else(|| target.claimed_directory.get());
    let dir = match cap::open_dir_nofollow(&root, folder) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound && expected_directory.is_none() => {
            let dir = disk::create_dir(&root, folder, false).map_err(error)?;
            disk::sync(&root).map_err(error)?;
            dir
        }
        Err(e) => return Err(error(e)),
    };
    let dir_object = Object::of(&dir).map_err(error)?;
    if let Some(expected) = expected_directory {
        expected.check(&dir).map_err(error)?;
    } else {
        let _ = target.claimed_directory.set(dir_object.clone());
    }
    if dir_object.volume != target.volume {
        return Err("Category directory is on a different storage volume".into());
    }
    let auth =
        Authority::issue(&app.config_dir, item.attempt, Stage::RollBackImport).map_err(error)?;
    let work = target
        .directory
        .join(format!(".biblio-import-{}", item.attempt));
    let mode = if target.mode == ImportMode::Copy {
        "copy"
    } else {
        "move"
    };
    let mut fields = target
        .rules
        .required_fields
        .iter()
        .map(|field| (&field.field_key, &field.semantic))
        .collect::<Vec<_>>();
    fields.sort();
    let mut steps = target.rules.enabled_steps.iter().collect::<Vec<_>>();
    steps.sort();
    let rules = serde_json::to_string(&(&target.rules.schema, fields, steps)).map_err(error)?;
    let key = item.attempt.to_string();
    sqlx::query(
        "INSERT INTO manual_import_attempts (
           attempt, confirmation_id, item_id, source_path, source_read_path, source_key, source_identity,
           source_volume_identity, category_id, category_name, schema_snapshot, mode, storage_root, target_directory,
           target_volume_identity, target_directory_identity, authorization_id, work_directory, staged_path, phase
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'writing')",
    )
    .bind(&key).bind(item.confirmation.to_string()).bind(item.item.to_string())
    .bind(source_path).bind(path_string(source.read_path())?).bind(path_string(source.entry_path())?)
    .bind(serde_json::to_string(&source_object).map_err(error)?)
    .bind(serde_json::to_string(&source_object.volume).map_err(error)?)
    .bind(target.category_id).bind(&target.category_name).bind(rules).bind(mode)
    .bind(path_string(&target.storage_root)?).bind(path_string(&target.directory)?)
    .bind(serde_json::to_string(&target.volume).map_err(error)?)
    .bind(serde_json::to_string(&DestinationIdentity {
        root: target.storage.clone(), directory: dir_object,
    }).map_err(error)?).bind(auth.id())
    .bind(path_string(&work)?).bind(path_string(&work.join("staged"))?)
    .execute(&mut *tx).await.map_err(error)?;
    tx.commit().await.map_err(error)?;
    load_attempt(&app.pool, &key)
        .await?
        .ok_or("Import receipt disappeared".into())
}

async fn write_and_catalog(
    app: &Library,
    attempt: &Attempt,
    target: &ImportTarget,
    source: SourceCandidate,
    mut item: ReviewedItem,
    title: String,
    cover: Option<Vec<u8>>,
    review: Option<&ReviewCheck>,
    version: Option<&BookVersion>,
) -> Result<i64, String> {
    let workspace = StageFile::create(app, attempt).await?;
    let move_source = target.mode == ImportMode::Move;
    let filename = destination_name(app, &source, &title, &item, review).await?;
    let include_directories = target.rules.schema.pipeline_template == crate::schema::GALGAME;
    let (artifact, members) =
        blocking(move || workspace.write(&source, move_source, include_directories)).await?;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    cleanup::register(&mut tx, &attempt.attempt, members).await?;
    sqlx::query("UPDATE manual_import_attempts SET artifact_size = ?, artifact_sha256 = ?, phase = 'ready' WHERE attempt = ?")
        .bind(artifact.size).bind(&artifact.sha256).bind(&attempt.attempt)
        .execute(&mut *tx).await.map_err(error)?;
    tx.commit().await.map_err(error)?;

    let stored_path = publish(app, attempt, &filename, &artifact).await?;
    #[cfg(test)]
    tests::published(app, target.category_id, &stored_path).await;
    #[cfg(feature = "native-import-acceptance")]
    crate::imports::acceptance::wait(app, "published", &stored_path).await;

    let path = stored_path.clone();
    let artifact_identity = artifact.identity.clone();
    let artifact_size = artifact.size;
    let artifact_digest = artifact.sha256;
    blocking(move || {
        let published = disk::open(&path).map_err(error)?;
        artifact::verify(
            published,
            &artifact_identity,
            artifact_size,
            &artifact_digest,
        )
    })
    .await?;
    let id = {
        let _position = app.positions.lock().await;
        let mut tx = app
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(error)?;
        check_rules(&mut tx, target).await?;
        let target_dir = attempt.open_target().map_err(error)?;
        let leaf = stored_path
            .file_name()
            .map(Path::new)
            .ok_or("Invalid publication name")?;
        artifact
            .identity
            .check(&disk::open_at(&target_dir, leaf).map_err(error)?)
            .map_err(error)?;
        if is_reserved(&mut tx, attempt, &stored_path).await? {
            return Err(format!(
                "A library record already uses {}",
                stored_path.display()
            ));
        }
        if let Some(review) = review {
            let conflicts = CatalogTitles::load(&mut tx, target.category_id).await?.conflicts(&title);
            if !same_conflicts(&review.conflicts, &conflicts) {
                return Err("IMPORT_DUPLICATE_CHANGED".into());
            }
            review.draft.validate(&target.rules, cover.is_some())?;
            item.author_ids = resolve_names(&mut tx, true, &item.author_ids, &review.draft.new_authors).await?;
            item.tag_ids = resolve_names(&mut tx, false, &item.tag_ids, &review.draft.new_tags).await?;
        }
        if let Some(version) = version {
            replacement::verify_version(&mut tx, version).await?;
        }
        let id = insert_file_record(
            &mut tx,
            NewFileRecord {
                stored_path: path_string(&stored_path)?,
                display_name: &title,
                category_id: target.category_id,
                source_path: &attempt.source_path,
                progress: item.progress.as_deref(),
                is_favorite: item.is_favorite,
                tag_ids: &item.tag_ids,
                author_ids: &item.author_ids,
                metadata: &item.metadata,
                jpeg_cover: cover.as_deref(),
            },
        )
        .await?;
        sqlx::query("UPDATE files SET manual_import_id = ? WHERE id = ?")
            .bind(&attempt.attempt)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(error)?;
        sqlx::query(
            "UPDATE manual_import_attempts SET file_id = ?, phase = 'recorded' WHERE attempt = ?",
        )
        .bind(id)
        .bind(&attempt.attempt)
        .execute(&mut *tx)
        .await
        .map_err(error)?;
        if let Some(version) = version {
            if review.is_some() {
                let inherit_cover = !matches!(review.map(|review| &review.draft.cover), Some(crate::imports::review::ReviewCover::Removed));
                replacement::inherit(&mut tx, version.id, id, &item, inherit_cover).await?;
            }
            replacement::register(&mut tx, &attempt.attempt, version).await?;
        }
        tx.commit().await.map_err(error)?;
        id
    };
    #[cfg(test)]
    tests::checkpoint("recorded", app, Some(&stored_path)).await;
    #[cfg(feature = "native-import-acceptance")]
    crate::imports::acceptance::wait(app, "recorded", &stored_path).await;
    #[cfg(test)]
    if version.is_some() {
        tests::checkpoint("replacement-recorded", app, Some(&stored_path)).await;
    }
    #[cfg(feature = "native-import-acceptance")]
    if version.is_some() {
        crate::imports::acceptance::wait(app, "replacement-recorded", &stored_path).await;
    }
    Ok(id)
}

async fn resolve_names(tx: &mut SqliteConnection, author: bool, ids: &[i64], names: &[String]) -> Result<Vec<i64>, String> {
    let (validate, insert, select) = if author {
        (crate::commands::validation::validate_author_name as fn(&str) -> Result<String, String>,
         "INSERT INTO authors (name) VALUES (?) ON CONFLICT(name) DO NOTHING",
         "SELECT id FROM authors WHERE name = ?")
    } else {
        (crate::commands::validation::validate_tag_name as fn(&str) -> Result<String, String>,
         "INSERT INTO tags (name) VALUES (?) ON CONFLICT(name) DO NOTHING",
         "SELECT id FROM tags WHERE name = ?")
    };
    let mut resolved = ids.to_vec();
    for name in names {
        let name = validate(name)?;
        sqlx::query(insert).bind(&name).execute(&mut *tx).await.map_err(error)?;
        let id = sqlx::query_scalar(select).bind(&name).fetch_one(&mut *tx).await.map_err(error)?;
        resolved.push(id);
    }
    resolved.sort_unstable();
    resolved.dedup();
    Ok(resolved)
}

async fn destination_name(
    app: &ServiceState,
    source: &SourceCandidate,
    title: &str,
    item: &ReviewedItem,
    review: Option<&ReviewCheck>,
) -> Result<String, String> {
    let name = source
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid filename")?;
    if source.directory().is_some() {
        let stem = sanitize_filename(title);
        let stem = if stem.trim().is_empty() {
            sanitize_filename(name)
        } else {
            stem
        };
        return Ok(format!("{stem}.zip"));
    }
    let extension = source
        .path()
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    if let Some(ext @ ("txt" | "epub")) = extension.as_deref() {
        // The generated catalog title includes the original extension for
        // duplicate matching. The managed filename already adds its suffix.
        let title = if review.is_some_and(|review| review.filename_fallback) {
            source
                .path()
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::trim_start)
                .unwrap_or(title)
        } else {
            title
        };
        let mut authors: Vec<String> = if item.author_ids.is_empty() {
            Vec::new()
        } else {
            let mut query = sqlx::QueryBuilder::new("SELECT name FROM authors WHERE id IN (");
            let mut separated = query.separated(", ");
            for &id in &item.author_ids {
                separated.push_bind(id);
            }
            separated.push_unseparated(")");
            query
                .build_query_scalar()
                .fetch_all(&app.pool)
                .await
                .map_err(error)?
        };
        if let Some(review) = review {
            authors.extend(review.draft.new_authors.iter().cloned());
        }
        return Ok(sanitize_filename(&build_novel_filename(
            title,
            item.progress.as_deref(),
            &authors,
            &format!(".{ext}"),
        )));
    }
    Ok(name.to_owned())
}

async fn publish(
    app: &ServiceState,
    attempt: &Attempt,
    name: &str,
    artifact: &Artifact,
) -> Result<PathBuf, String> {
    let _position = app.positions.lock().await;
    let directory = attempt.open_target().map_err(error)?;
    let work = cap::open_dir_nofollow(
        &directory,
        Path::new(attempt.work().file_name().ok_or("Invalid work directory")?),
    )
    .map_err(error)?;
    artifact.workspace.check(&work).map_err(error)?;
    let staged = Path::new("staged");
    artifact
        .identity
        .check(&disk::open_at(&work, staged).map_err(error)?)
        .map_err(error)?;
    let candidates = storage_files::destination_candidates(attempt.target().join(name));
    let encoded_identity = serde_json::to_string(&artifact.identity).map_err(error)?;
    let mut db = app.pool.acquire().await.map_err(error)?;
    for path in candidates {
        let leaf = path
            .file_name()
            .map(Path::new)
            .ok_or("Invalid destination filename")?;
        if is_reserved(&mut db, attempt, &path).await? {
            continue;
        }
        // Persist the candidate before a directory entry can become visible.
        sqlx::query("UPDATE manual_import_attempts SET final_path = ?, final_identity = ? WHERE attempt = ?")
            .bind(path_string(&path)?).bind(&encoded_identity).bind(&attempt.attempt)
            .execute(&mut *db).await.map_err(error)?;
        let linked = cap::hard_link(&work, staged, &directory, leaf);
        let published = match linked {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == io::ErrorKind::Unsupported || hard_links_unsupported(&e) => {
                disk::rename_exclusive(&work, staged, &directory, leaf)
            }
            Err(e) => Err(e),
        };
        match published {
            Ok(()) => {
                disk::sync(&work).map_err(error)?;
                disk::sync(&directory).map_err(error)?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot publish {}: {e}", path.display())),
        }
    }
    Err("No free destination name".into())
}

fn hard_links_unsupported(error: &io::Error) -> bool {
    #[cfg(unix)]
    return matches!(
        error.raw_os_error(),
        Some(libc::ENOTSUP | libc::ENOSYS | libc::EPERM)
    );
    #[cfg(not(unix))]
    return error.raw_os_error() == Some(1);
}

pub(super) async fn is_reserved(
    db: &mut SqliteConnection,
    attempt: &Attempt,
    candidate: &Path,
) -> Result<bool, String> {
    let current = locations::root(db).await?;
    for row in locations::paths(db).await? {
        if locations::same_location(&row.resolve(&current), candidate)?
            || locations::same_location(&row.resolve(&attempt.storage_root), candidate)?
        {
            return Ok(true);
        }
    }
    for path in locations::reserved_paths(db, &attempt.attempt).await? {
        if locations::same_location(Path::new(&path), candidate)? {
            return Ok(true);
        }
    }
    Ok(false)
}
