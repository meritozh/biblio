use super::*;
use crate::commands::{
    schema_admin::{SchemaUpsertPayload, schema_create},
    schemas::{SchemaRow, schema_list},
};
use std::{fs, io::Read, path::Path};

async fn custom_schema(app: &Library, id: &str, template: &str, extensions: &[&str]) -> SchemaRow {
    schema_create(
        app.clone(),
        id.into(),
        SchemaUpsertPayload {
            name: id.into(),
            icon: None,
            description: None,
            accepted_extensions: extensions.iter().map(|&ext| ext.to_owned()).collect(),
            pipeline_template: template.into(),
            fields: Vec::new(),
        },
    )
    .await
    .unwrap()
    .schema
}

fn skipped<'a>(report: &'a SourceScan, path: &Path) -> &'a ScanSkipReason {
    &report
        .skipped
        .iter()
        .find(|skip| skip.path == path)
        .unwrap()
        .reason
}

fn bytes(mut file: std::fs::File) -> Vec<u8> {
    let mut data = Vec::new();
    file.read_to_end(&mut data).unwrap();
    data
}

#[tokio::test]
async fn scan_mixed_sources_by_schema() {
    let profile = tempfile::tempdir().unwrap();
    let volume = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let app = Library::open(profile.path().to_owned(), |_, _| {})
        .await
        .unwrap();
    let novel = schema_list(app.clone())
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.schema.id == "novel")
        .unwrap()
        .schema;
    let comic = custom_schema(&app, "illustrated", "comic", &["cbz", "txt"]).await;
    let galgame = custom_schema(&app, "games_collection", "galgame", &["zip"]).await;
    assert_eq!(comic.import_file_extensions().unwrap(), ["cbz"]);
    assert_eq!(galgame.import_file_extensions().unwrap(), ["zip"]);

    let managed = volume.path().join("library");
    let inside = managed.join("Already.TXT");
    let novels = sources.path().join("Novels");
    let text = novels.join("Book.TXT");
    let invalid = novels.join("Not a novel.ZIP");
    let empty = sources.path().join("Empty");
    let missing = sources.path().join("Missing");
    let archive = sources.path().join("Archive.CBZ");
    let zip = sources.path().join("Other.ZIP");
    let comics = sources.path().join("[Series Author]");
    let comic_leaf = comics.join("Volume");
    let comic_page = comic_leaf.join("001.JPG");
    let game = sources.path().join("Game");
    let game_subdir = game.join("data");
    let patch = game_subdir.join("Patch.ZIP");
    for dir in [
        &managed,
        &novels,
        &empty,
        &comic_leaf,
        &game_subdir,
        &game.join("saves"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    for (path, data) in [
        (&inside, b"managed".as_slice()),
        (&text, b"selected novel"),
        (&invalid, b"wrong format"),
        (&archive, b"eligible archive"),
        (&zip, b"extension excluded by schema"),
        (&comic_page, b"inside page"),
        (&patch, b"zip inside the game"),
    ] {
        fs::write(path, data).unwrap();
    }
    fs::write(comic_leaf.join("Thumbs.db"), b"ignored").unwrap();
    fs::write(game.join(".secret"), b"ignored").unwrap();

    let bad_dir = text.join("not-a-directory");
    let reports = scan_sources(
        vec![
            missing.clone(),
            novels.clone(),
            empty.clone(),
            inside.clone(),
            volume.path().into(),
            bad_dir.clone(),
            text.clone(),
        ],
        &novel,
        managed.clone(),
        ImportMode::Move,
    )
    .await
    .unwrap();
    assert_eq!(reports.len(), 7);
    assert_eq!(skipped(&reports[0], &missing), &ScanSkipReason::Missing);
    let expanded = &reports[1].candidates;
    assert_eq!(expanded.len(), 1);
    assert_eq!(expanded[0].path(), text);
    assert_eq!(expanded[0].folder_root(), Some(novels.as_path()));
    assert_eq!(bytes(expanded[0].open_file().unwrap()), b"selected novel");
    assert_eq!(
        skipped(&reports[1], &invalid),
        &ScanSkipReason::UnsupportedFormat
    );
    assert_eq!(
        skipped(&reports[2], &empty),
        &ScanSkipReason::EmptyDirectory
    );
    assert_eq!(
        skipped(&reports[3], &inside),
        &ScanSkipReason::InsideStorage
    );
    assert_eq!(
        skipped(&reports[4], volume.path()),
        &ScanSkipReason::ContainsStorage
    );
    assert!(matches!(
        skipped(&reports[5], &bad_dir),
        ScanSkipReason::ReadFailed(_)
    ));
    assert_eq!(reports[6].candidates.len(), 1);
    assert_eq!(reports[6].candidates[0].identity(), expanded[0].identity());
    assert_eq!(reports[6].candidates[0].folder_root(), None);

    let legacy = expand_drop_paths(
        [&archive, &comics, &empty, &missing]
            .map(|path| path.to_str().unwrap().to_owned())
            .to_vec(),
        Some("comic".into()),
    )
    .await
    .unwrap();
    assert_eq!(
        legacy.files,
        [archive.to_str().unwrap(), comic_leaf.to_str().unwrap()]
    );
    assert_eq!(
        legacy
            .path_folder_roots
            .get(comic_leaf.to_str().unwrap())
            .map(String::as_str),
        comics.to_str(),
    );
    assert_eq!(legacy.empty_folders, [empty.to_str().unwrap()]);

    #[cfg(unix)]
    let cover_link = {
        use std::os::unix::fs::symlink;
        let external = sources.path().join("External.jpg");
        let cover_link = comic_leaf.join("cover.jpg");
        fs::write(&external, b"external cover").unwrap();
        symlink(&external, &cover_link).unwrap();
        cover_link
    };

    let reports = scan_sources(
        vec![archive.clone(), zip.clone(), text.clone(), comics.clone()],
        &comic,
        managed.clone(),
        ImportMode::Copy,
    )
    .await
    .unwrap();
    assert_eq!(reports[0].candidates[0].path(), archive);
    assert_eq!(
        skipped(&reports[1], &zip),
        &ScanSkipReason::UnsupportedFormat
    );
    assert_eq!(
        skipped(&reports[2], &text),
        &ScanSkipReason::UnsupportedFormat
    );
    let comic_source = &reports[3].candidates[0];
    assert_eq!(comic_source.path(), comic_leaf);
    assert_eq!(comic_source.folder_root(), Some(comics.as_path()));
    let inventory = comic_source.directory().unwrap();
    assert_eq!(inventory.members().len(), 1);
    assert_eq!(inventory.members()[0].path, Path::new("001.JPG"));
    assert_eq!(
        bytes(inventory.open_file(Path::new("001.JPG")).unwrap()),
        b"inside page"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            skipped(&reports[3], &cover_link),
            &ScanSkipReason::ArchiveMemberLink
        );
        assert!(inventory.open_file(Path::new("cover.jpg")).is_err());
        assert!(fs::symlink_metadata(&cover_link).unwrap().is_symlink());
        assert_eq!(fs::read(&cover_link).unwrap(), b"external cover");
    }

    let reports = scan_sources(
        vec![patch.clone(), game.clone()],
        &galgame,
        managed.clone(),
        ImportMode::Move,
    )
    .await
    .unwrap();
    assert!(reports[0].candidates.is_empty());
    assert_eq!(
        skipped(&reports[0], &patch),
        &ScanSkipReason::CoveredByDirectory(game.clone())
    );
    let inventory = reports[1].candidates[0].directory().unwrap();
    assert_eq!(
        inventory
            .members()
            .iter()
            .map(|m| (m.path.as_path(), m.kind))
            .collect::<Vec<_>>(),
        vec![
            (Path::new("data"), DirectoryMemberKind::Directory),
            (Path::new("data/Patch.ZIP"), DirectoryMemberKind::File),
            (Path::new("saves"), DirectoryMemberKind::Directory),
        ],
    );
    assert_eq!(
        bytes(inventory.open_file(Path::new("data/Patch.ZIP")).unwrap()),
        b"zip inside the game"
    );
    fs::write(game.join("later.txt"), b"added after scan").unwrap();
    assert!(inventory.open_file(Path::new("later.txt")).is_err());

    let chapter = novels.join("original.TXT");
    fs::rename(&text, &chapter).unwrap();
    fs::write(&text, b"replacement novel").unwrap();
    assert!(expanded[0].open_file().is_err());
    fs::remove_file(&text).unwrap();
    fs::rename(&chapter, &text).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let text_link = novels.join("Alias.TXT");
        let managed_link = novels.join("Managed.TXT");
        let dir_link = sources.path().join("Directory Alias");
        symlink(&text, &text_link).unwrap();
        symlink(&inside, &managed_link).unwrap();
        symlink(&novels, &dir_link).unwrap();
        let storage_link = sources.path().join("Storage Alias");
        symlink(&managed, &storage_link).unwrap();
        let storage_reports = scan_sources(
            vec![sources.path().to_owned(), storage_link.join("Already.TXT")],
            &novel,
            storage_link,
            ImportMode::Copy,
        )
        .await
        .unwrap();
        assert_eq!(
            skipped(&storage_reports[0], sources.path()),
            &ScanSkipReason::ContainsStorage,
        );
        assert_eq!(
            skipped(&storage_reports[1], &storage_reports[1].root),
            &ScanSkipReason::InsideStorage,
        );
        let trailing_slash = PathBuf::from(format!("{}/", dir_link.display()));
        for mode in [ImportMode::Copy, ImportMode::Move] {
            let reports = scan_sources(
                vec![
                    text_link.clone(),
                    trailing_slash.clone(),
                    managed_link.clone(),
                ],
                &novel,
                managed.clone(),
                mode,
            )
            .await
            .unwrap();
            assert_eq!(
                skipped(&reports[1], &trailing_slash),
                &ScanSkipReason::DirectoryLink
            );
            if mode == ImportMode::Copy {
                let link = &reports[0].candidates[0];
                assert_eq!(link.identity(), expanded[0].identity());
                assert!(link.link_identity().is_some());
                assert_eq!(link.path(), text_link);
                assert_eq!(link.read_path(), text.canonicalize().unwrap());
                assert_eq!(bytes(link.open_file().unwrap()), b"selected novel");
                assert_eq!(
                    skipped(&reports[2], &managed_link),
                    &ScanSkipReason::InsideStorage
                );

                let expanded_links =
                    scan_sources(vec![novels.clone()], &novel, managed.clone(), mode)
                        .await
                        .unwrap();
                assert!(expanded_links[0].candidates.iter().any(|candidate| {
                    candidate.path() == text_link
                        && candidate.folder_root() == Some(novels.as_path())
                        && candidate.identity() == link.identity()
                }));
            } else {
                assert_eq!(
                    skipped(&reports[0], &text_link),
                    &ScanSkipReason::FileLinkRequiresCopy
                );
            }
        }

        let page = Path::new("001.JPG");
        let moved_page = comic_leaf.join("original");
        fs::rename(&comic_page, &moved_page).unwrap();
        symlink(&moved_page, &comic_page).unwrap();
        assert!(comic_source.directory().unwrap().open_file(page).is_err());

        let moved_data = game.join("actual data");
        fs::rename(&game_subdir, &moved_data).unwrap();
        symlink(&moved_data, &game_subdir).unwrap();
        assert!(inventory.open_file(Path::new("data/Patch.ZIP")).is_err());

        let moved_game = sources.path().join("actual game");
        fs::rename(&game, &moved_game).unwrap();
        symlink(&moved_game, &game).unwrap();
        assert!(inventory.open_file(Path::new("data/Patch.ZIP")).is_err());
    }
}
