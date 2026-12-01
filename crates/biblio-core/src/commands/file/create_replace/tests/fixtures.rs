use std::{fs, io::Read, path::Path};

use super::{FileCreateResponse, Profile, file_create, file_get};
use crate::commands::category::category_get;

pub(super) async fn import(
    profile: &Profile,
    source: &Path,
    category_id: i64,
) -> Result<FileCreateResponse, String> {
    file_create(
        profile.app.clone(),
        source.to_str().unwrap().into(),
        "Imported work".into(),
        Some(category_id),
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
}

pub(super) async fn stored_path(profile: &Profile, created: &FileCreateResponse) -> String {
    file_get(profile.app.clone(), created.id)
        .await
        .unwrap()
        .path
}

pub(super) async fn assert_nothing_imported(profile: &Profile, category_id: i64) {
    let listing = crate::commands::file::listing::file_list(
        profile.app.clone(),
        Some(category_id),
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
    assert_eq!(listing.total, 0);
    let category = category_get(profile.app.clone(), category_id)
        .await
        .unwrap();
    let folder = profile.storage.join(category.folder_name.unwrap());
    assert!(fs::read_dir(folder).unwrap().next().is_none());
    assert!(profile.trash.put_paths().is_empty());
}

pub(super) async fn archive(
    profile: &Profile,
    created: &FileCreateResponse,
) -> zip::ZipArchive<fs::File> {
    let file = fs::File::open(stored_path(profile, created).await).unwrap();
    zip::ZipArchive::new(file).unwrap()
}

pub(super) fn entry_bytes(archive: &mut zip::ZipArchive<fs::File>, name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    archive
        .by_name(name)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}
