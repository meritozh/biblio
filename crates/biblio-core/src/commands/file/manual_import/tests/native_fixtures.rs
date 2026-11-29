use super::*;

mod recovery_cases;
use crate::{
    commands::{
        file::create_replace::file_replace,
        schema_admin::{SchemaStepInput, SchemaUpsertPayload, save_definition},
    },
    imports::acceptance::NativeImportAcceptance,
};

const GIB: i64 = 1024 * 1024 * 1024;
const SECOND_BODY: &[u8] = b"Second book in alternate storage. ACCEPT-ROOT-B-56\n";

#[tokio::test]
async fn prepare() {
    let Some(kind) = std::env::var_os("BIBLIO_IMPORT_NATIVE_FIXTURE") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("BIBLIO_IMPORT_NATIVE_ROOT").unwrap());
    assert!(!root.is_symlink());
    let root = root.canonicalize().unwrap();
    let in_temp = root.parent() == std::env::temp_dir().canonicalize().ok().as_deref()
        || cfg!(unix) && root.parent() == Path::new("/tmp").canonicalize().ok().as_deref();
    assert!(
        in_temp
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("biblio-step-10.")
    );
    let storage = root.join("storage");
    let sources = root.join("source");
    let remote = root.join("remote");
    let profile = root.join("first-profile");
    if kind == "restore-in-place" {
        assert!(root.join("offline-storage").is_dir() && !storage.exists());
        assert!(profile.join("biblio.sqlite.backup").is_file() && !profile.is_symlink());
        let app = reopen(&profile).await;
        DatabaseRecovery::restore_from_backup(&app).await.unwrap();
        return;
    }
    if kind == "replacement-delete-new" || kind == "replacement-edit-old" {
        assert!(!profile.is_symlink() && profile.join("ready").is_file());
        let app = reopen(&profile).await;
        let ids = file_ids(&app).await;
        assert_eq!(ids, [1, 2]);
        if kind == "replacement-delete-new" {
            file_delete(app, ids[1]).await.unwrap();
        } else {
            crate::commands::metadata::metadata_set(
                app,
                ids[0],
                "publisher".into(),
                "Corrected".into(),
                Some("text".into()),
            )
            .await
            .unwrap();
        }
        return;
    }
    assert!(
        [&storage, &sources, &profile]
            .into_iter()
            .all(|path| !path.exists() && !path.is_symlink())
    );
    assert!(!remote.is_symlink());
    fs::create_dir(&storage).unwrap();
    fs::create_dir(&sources).unwrap();
    let cut_remote_receipt = kind == "remote-crash";
    let checkpoint = root.join("remote-deleted");
    let acceptance = NativeImportAcceptance::new(
        std::sync::Arc::new(move |stage, path| {
            if cut_remote_receipt && stage == "remote-deleted" && path.ends_with("one") {
                let pending = checkpoint.with_extension("pending");
                fs::write(&pending, path.to_str().unwrap()).unwrap();
                fs::rename(pending, &checkpoint).unwrap();
                loop {
                    std::thread::park();
                }
            }
        }),
        remote,
    )
    .unwrap();
    let app = Library::open_with_import_acceptance(profile, |_, _| {}, Some(acceptance))
        .await
        .unwrap();
    let kind = kind.to_str().unwrap();
    if kind != "dispatch" {
        set_root(&app, &storage).await.unwrap();
    }
    match kind {
        "dispatch" => dispatch(&app, &root, &sources).await,
        "linked-atlas" | "linked-control" => {
            let category = make_category(&app, "galgame").await;
            linked_atlas(&app, category, &sources, kind == "linked-control").await;
        }
        "root-switch" | "root-offline" => {
            let category = make_category(&app, "novel").await;
            let root_b = root.join("storage-B");
            root_switch(&app, category, &root_b, &sources).await;
            drop(app);
            if kind == "root-offline" {
                fs::rename(root_b, root.join("storage-B-offline")).unwrap();
            }
        }
        "vndb" => vndb(&app, &sources).await,
        "model" => {
            make_category(&app, "novel").await;
            settings_set(app.clone(), "import_mode".into(), "copy".into())
                .await
                .unwrap();
            for (name, body) in [
                (
                    "Analysis Success.txt",
                    "A readable novel for model success. ACCEPT-MODEL-01",
                ),
                (
                    "Partial Needs.txt",
                    "This source retains a local title. ACCEPT-MODEL-02",
                ),
                (
                    "Failed Before Read.txt",
                    "This source disappears before analysis. ACCEPT-MODEL-03",
                ),
            ] {
                fs::write(sources.join(name), body).unwrap();
            }
        }
        _ => {
            let category = make_category(&app, "novel").await;
            remote_book(&app, category, &storage, &sources, kind).await;
        }
    }
}

async fn dispatch(app: &Library, root: &Path, sources: &Path) {
    for (name, schema) in [("Dispatch Novels", "novel"), ("Dispatch Comics", "comic")] {
        category_create(app.clone(), name.into(), None, schema.into(), None)
            .await
            .unwrap();
    }
    fs::create_dir(root.join("storage-B")).unwrap();
    for (name, body) in [
        ("Atlas.txt", "First Move source. ACCEPT-DISPATCH-ATLAS-18\n"),
        (
            "Beacon.txt",
            "Second Move source. ACCEPT-DISPATCH-BEACON-56\n",
        ),
        (
            "Chronicle.txt",
            "Later Copy source. ACCEPT-DISPATCH-CHRONICLE-71\n",
        ),
    ] {
        fs::write(sources.join(name), body).unwrap();
    }
}

async fn vndb(app: &Library, sources: &Path) {
    settings_set(app.clone(), "import_mode".into(), "copy".into())
        .await
        .unwrap();
    for (slug, name, enabled) in [
        ("with_lookup", "With VNDB", true),
        ("without_lookup", "Without VNDB", false),
    ] {
        save_definition(
            app.clone(),
            slug.into(),
            SchemaUpsertPayload {
                name: name.into(),
                icon: None,
                description: None,
                accepted_extensions: vec!["zip".into()],
                pipeline_template: "galgame".into(),
                fields: vec![],
            },
            false,
            Some(vec![SchemaStepInput {
                step_key: "vndb".into(),
                label: "Use VNDB".into(),
                enabled,
                order_index: 0,
            }]),
        )
        .await
        .unwrap();
        category_create(app.clone(), name.into(), None, slug.into(), None)
            .await
            .unwrap();
    }
    for name in ["Without query", "Stale candidate", "Selected source"] {
        let source = sources.join(name);
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join("Member.txt"),
            format!("{name} distinct game member ACCEPT-VNDB-451\n"),
        )
        .unwrap();
    }
}

async fn remote_book(app: &Library, category: i64, storage: &Path, sources: &Path, kind: &str) {
    let cache = storage.join("Atlas Cache.txt");
    fs::write(&cache, b"Remote old Atlas cache. ACCEPT-REMOTE-OLD-13\n").unwrap();
    let old = sqlx::query(
        "INSERT INTO files (path, display_name, category_id, storage_kind, remote_provider,
          remote_container, remote_size, local_cache_path)
          VALUES ('placeholder', 'Atlas', ?, 'remote', 'baidu_netdisk', 'bbx1-split', ?, ?)",
    )
    .bind(category)
    .bind(12 * GIB)
    .bind(path_string(&cache).unwrap())
    .execute(&app.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let first = (0, "one", "original-one", Some(10 * GIB));
    let second = (1, "two", "original-two", Some(2 * GIB));
    let parts = match kind {
        "remote-fresh"
        | "remote-pending"
        | "remote-fresh-bulk"
        | "remote-pending-bulk"
        | "remote-crash"
        | "manifest-complete" => vec![first, second],
        "manifest-short" => vec![first],
        "manifest-gap" => vec![first, (2, second.1, second.2, second.3)],
        "manifest-unknown" => vec![first, (1, second.1, second.2, None)],
        "manifest-repeated" => vec![first, (1, first.1, second.2, second.3)],
        "manifest-overflow" => vec![(0, first.1, first.2, Some(i64::MAX)), second],
        _ => panic!("Unknown acceptance fixture {kind}"),
    };
    for (index, name, id, size) in parts {
        sqlx::query(
            "INSERT INTO remote_parts (file_id, part_index, object_name, fs_id, md5, plaintext_size)
            VALUES (?, ?, ?, ?, 'known-md5', ?)",
        )
        .bind(old).bind(index).bind(name).bind(id).bind(size)
        .execute(&app.pool).await.unwrap();
    }
    let source = sources.join("Atlas Replacement.txt");
    fs::write(&source, b"Remote replacement bytes. ACCEPT-REMOTE-NEW-17\n").unwrap();
    if matches!(
        kind,
        "remote-pending" | "remote-pending-bulk" | "remote-crash"
    ) {
        let result = file_replace(
            app.clone(),
            old,
            path_string(&source).unwrap().into(),
            "Atlas Replacement".into(),
            Some(category),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(result.warning.is_some());
        let parts: Vec<(i64, String)> = sqlx::query_as(
            "SELECT object_index, dispatch_state FROM manual_import_remote_receipts
            WHERE old_file_id = ? ORDER BY object_index",
        )
        .bind(old)
        .fetch_all(&app.pool)
        .await
        .unwrap();
        assert_eq!(parts, [(0, "complete".into()), (1, "failed".into())]);
        assert_eq!(file_ids(app).await, [old, result.id]);
    }
    if matches!(kind, "remote-pending-bulk" | "remote-fresh-bulk") {
        let normal = sources.join("Bystander.txt");
        fs::write(&normal, b"Independent bulk delete target. ACCEPT-BULK-27\n").unwrap();
        import(app, category, &normal, "Bystander").await;
    }
}

async fn linked_atlas(app: &Library, category: i64, sources: &Path, control: bool) {
    let game = sources.join("Atlas");
    let hidden = game.join(".hold/Atlas.txt");
    fs::create_dir_all(hidden.parent().unwrap()).unwrap();
    fs::write(
        &hidden,
        b"Only managed entry in the game directory. ACCEPT-LINKED-19\n",
    )
    .unwrap();
    fs::write(
        game.join("Game.exe"),
        b"Executable-shaped fixture. ACCEPT-LINKED-GAME-20\n",
    )
    .unwrap();
    fs::write(
        game.join("Data.pak"),
        b"Pack fixture. ACCEPT-LINKED-PACK-21\n",
    )
    .unwrap();
    if control {
        let id = import(app, category, &game, "Atlas").await;
        assert_eq!(file_ids(app).await, [id]);
    } else {
        // The old record points inside the source. No visible game member is managed.
        sqlx::query("INSERT INTO files (path, display_name, category_id, in_storage) VALUES (?, 'Atlas', ?, 1)")
            .bind(path_string(&hidden).unwrap()).bind(category)
            .execute(&app.pool).await.unwrap();
    }
}

async fn root_switch(app: &Library, category: i64, root_b: &Path, sources: &Path) {
    fs::create_dir(root_b).unwrap();
    let source = sources.join("Roots.txt");
    fs::write(&source, BODY).unwrap();
    let target_a = target(app, category).await.unwrap();
    let original = legacy_source(&target_a, source.clone()).await.unwrap();
    set_root(app, root_b).await.unwrap();
    let first = commit(app, &target_a, item(Uuid::new_v4(), original, "Same name"))
        .await
        .unwrap();
    fs::write(&source, SECOND_BODY).unwrap();
    let second = import(app, category, &source, "Same name").await;
    assert_book(
        app,
        first.file_id,
        &target_a.directory.join("Same name.txt"),
        BODY,
    )
    .await;
    assert_book(
        app,
        second,
        &root_b.join("shelf/Same name.txt"),
        SECOND_BODY,
    )
    .await;
}
