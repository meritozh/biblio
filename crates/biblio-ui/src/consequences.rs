//! Plans actions against the files that will actually be affected.
use biblio_core::commands as api;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    Local,
    External,
    Remote { cached: bool },
}

impl Stored {
    fn of(kind: Option<&str>, in_storage: bool, cache: Option<&str>) -> Self {
        if kind == Some("remote") {
            Self::Remote {
                cached: cache.is_some_and(|path| Path::new(path).is_file()),
            }
        } else if in_storage {
            Self::Local
        } else {
            Self::External
        }
    }
}

pub struct Item {
    pub id: i64,
    pub name: String,
    pub stored: Stored,
}

impl From<&api::FileListItem> for Item {
    fn from(file: &api::FileListItem) -> Self {
        Self {
            id: file.id,
            name: file.display_name.clone(),
            stored: Stored::of(
                file.storage_kind.as_deref(),
                file.in_storage,
                file.local_cache_path.as_deref(),
            ),
        }
    }
}

impl From<&api::FileWithDetails> for Item {
    fn from(file: &api::FileWithDetails) -> Self {
        Self {
            id: file.id,
            name: file.display_name.clone(),
            stored: Stored::of(
                file.storage_kind.as_deref(),
                file.in_storage,
                file.local_cache_path.as_deref(),
            ),
        }
    }
}

pub struct Scope(Vec<Item>);

impl Scope {
    pub fn new(items: Vec<Item>) -> Self {
        Self(items)
    }

    pub async fn for_removal(db: biblio_core::Library, ids: Vec<i64>) -> Result<Self, String> {
        let rows = api::file::delete_move::file_removal_preview(db, ids).await?;
        Ok(Self::new(rows.iter().map(Item::from).collect()))
    }
}

pub struct Confirmation {
    pub title: String,
    pub detail: String,
    pub verb: String,
}

pub enum Plan {
    Ask(Confirmation, Vec<i64>),
    Act { ids: Vec<i64>, note: Option<String> },
    Nothing(String),
}

pub fn delete(scope: &Scope) -> Plan {
    let mut detail = Vec::new();
    if scope.0.iter().any(|item| item.stored == Stored::Local) {
        detail.push("Files in the storage folder and their local caches are deleted.");
    }
    if scope
        .0
        .iter()
        .any(|item| matches!(item.stored, Stored::Remote { .. }))
    {
        detail.push("Baidu Netdisk copies, all their parts, and local caches are deleted.");
    }
    if scope.0.iter().any(|item| item.stored == Stored::External) {
        detail.push("For files outside the storage folder, only the library record is deleted. Those files stay at their original paths.");
    }
    detail.push("Library records and reading positions are deleted. This cannot be undone.");
    let items = scope.0.iter().collect::<Vec<_>>();
    confirm_files(
        format!("Delete {}?", subject(&items)),
        detail.join(" "),
        "Delete",
        &items,
    )
}

pub fn clear_cache(scope: &Scope) -> Plan {
    let items = scope
        .0
        .iter()
        .filter(|item| item.stored == Stored::Remote { cached: true })
        .collect::<Vec<_>>();
    if items.is_empty() {
        return Plan::Nothing("None of the selected files have a local cache.".into());
    }
    confirm_files(
        format!("Clear cache for {}?", subject(&items)),
        "The local cache is deleted and the Baidu Netdisk copy stays. Opening a TXT file downloads it again. For other files, use Download before opening.".into(),
        "Clear cache",
        &items,
    )
}

pub fn upload(scope: &Scope) -> Plan {
    let items = scope
        .0
        .iter()
        .filter(|item| item.stored == Stored::Local)
        .collect::<Vec<_>>();
    if items.is_empty() {
        return Plan::Nothing("None of the selected files are in the storage folder.".into());
    }
    let mut detail = "Each file is encrypted on this computer, uploaded, and then removed from the storage folder.".to_owned();
    let remote = scope
        .0
        .iter()
        .filter(|item| matches!(item.stored, Stored::Remote { .. }))
        .count();
    let external = scope.0.len() - items.len() - remote;
    if remote + external > 0 {
        detail.push_str(&format!(
            " Skipped {remote} already on Baidu Netdisk and {external} outside the storage folder."
        ));
    }
    confirm_files(
        format!("Upload {} to Baidu Netdisk?", subject(&items)),
        detail,
        "Upload",
        &items,
    )
}

pub fn download(scope: &Scope) -> Plan {
    let mut ids = Vec::new();
    let mut cached = 0;
    let mut local = 0;
    for item in &scope.0 {
        match item.stored {
            Stored::Remote { cached: false } => ids.push(item.id),
            Stored::Remote { cached: true } => cached += 1,
            Stored::Local | Stored::External => local += 1,
        }
    }
    let note = if cached + local > 0 {
        Some(format!(
            "Skipped {cached} already cached and {local} local."
        ))
    } else if ids.is_empty() {
        Some("Select a remote file to download.".into())
    } else {
        None
    };
    Plan::Act { ids, note }
}

pub fn move_category(name: &str, category: &str) -> Confirmation {
    Confirmation {
        title: "Move file to new category folder?".into(),
        detail: format!("“{name}” will move to the folder for “{category}”."),
        verb: "Move file".into(),
    }
}

pub fn replace(existing: &Item, incoming: &str, move_source: bool) -> Confirmation {
    let storage = match existing.stored {
        Stored::Local => " Its file in the storage folder is deleted.",
        Stored::Remote { .. } => " Its Baidu Netdisk copy and all its parts are deleted.",
        Stored::External => " Only the record is removed. Its file stays at its original path.",
    };
    let cache = if existing.stored == Stored::External {
        ""
    } else {
        ", local cache,"
    };
    let mut detail = format!(
        "Biblio imports “{incoming}” as a new record first. After that succeeds, it deletes the existing record{cache} and reading position.{storage}"
    );
    if move_source {
        detail.push_str(" The incoming source is removed from its original location.");
    }
    Confirmation {
        title: format!("Replace “{}” with “{incoming}”?", existing.name),
        detail,
        verb: "Replace".into(),
    }
}

pub fn import_others(count: usize, move_source: bool) -> Confirmation {
    let mut detail = "Possible duplicates stay in review.".to_owned();
    if move_source {
        detail
            .push_str(" The sources of imported files are removed from their original locations.");
    }
    Confirmation {
        title: format!(
            "Import {count} remaining {}?",
            if count == 1 { "file" } else { "files" }
        ),
        detail,
        verb: "Import".into(),
    }
}

pub fn encrypt_legacy(count: i64) -> Confirmation {
    Confirmation {
        title: format!("Encrypt {count} remote {}?", if count == 1 { "file" } else { "files" }),
        detail: "Biblio downloads each unencrypted remote copy, encrypts it on this computer, uploads it again, and deletes the old unencrypted remote copy.".into(),
        verb: "Encrypt".into(),
    }
}

pub fn trash_label(name: &str, is_folder: bool) -> String {
    if is_folder {
        format!("Move folder “{name}” and everything in it to the Trash")
    } else {
        format!("Move “{name}” to the Trash")
    }
}

pub fn ask(confirmation: Confirmation, action: impl FnOnce() + 'static) {
    crate::ui::ask(
        confirmation.title,
        confirmation.detail,
        confirmation.verb,
        true,
        action,
    );
}

fn subject(items: &[&Item]) -> String {
    match items {
        [item] => format!("“{}”", item.name),
        _ => format!("{} files", items.len()),
    }
}

fn confirm_files(title: String, detail: String, verb: &str, items: &[&Item]) -> Plan {
    Plan::Ask(
        Confirmation {
            title,
            detail,
            verb: verb.into(),
        },
        items.iter().map(|item| item.id).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, name: &str, stored: Stored) -> Item {
        Item {
            id,
            name: name.into(),
            stored,
        }
    }

    #[test]
    fn delete_names_external_files_as_record_only() {
        let scope = Scope::new(vec![item(7, "Outside", Stored::External)]);
        let Plan::Ask(confirmation, ids) = delete(&scope) else {
            panic!("expected confirmation")
        };
        assert_eq!(ids, [7]);
        assert_eq!(confirmation.title, "Delete “Outside”?");
        assert!(
            confirmation
                .detail
                .contains("only the library record is deleted")
        );
        assert!(confirmation.detail.contains("stay at their original paths"));
        assert!(confirmation.detail.contains("reading positions"));
    }

    #[test]
    fn clear_cache_counts_only_cached_files() {
        let scope = Scope::new(vec![
            item(1, "Cached", Stored::Remote { cached: true }),
            item(2, "Cloud", Stored::Remote { cached: false }),
            item(3, "Local", Stored::Local),
        ]);
        let Plan::Ask(confirmation, ids) = clear_cache(&scope) else {
            panic!("expected confirmation")
        };
        assert_eq!(ids, [1]);
        assert_eq!(confirmation.title, "Clear cache for “Cached”?");
        assert!(confirmation.detail.contains("Baidu Netdisk copy stays"));
        assert!(
            confirmation
                .detail
                .contains("Opening a TXT file downloads it again")
        );
        assert!(confirmation.detail.contains("use Download before opening"));
    }

    #[test]
    fn clear_cache_with_nothing_cached_asks_nothing() {
        let scope = Scope::new(vec![item(1, "Cloud", Stored::Remote { cached: false })]);
        assert!(matches!(clear_cache(&scope), Plan::Nothing(_)));
    }

    #[test]
    fn upload_counts_only_local_files_and_names_skipped_remote() {
        let scope = Scope::new(vec![
            item(1, "Local", Stored::Local),
            item(2, "Cloud", Stored::Remote { cached: false }),
            item(3, "External", Stored::External),
        ]);
        let Plan::Ask(confirmation, ids) = upload(&scope) else {
            panic!("expected confirmation")
        };
        assert_eq!(ids, [1]);
        assert_eq!(confirmation.title, "Upload “Local” to Baidu Netdisk?");
        assert!(confirmation.detail.contains("1 already on Baidu Netdisk"));
        assert!(confirmation.detail.contains("1 outside the storage folder"));
        assert!(
            confirmation
                .detail
                .contains("removed from the storage folder")
        );
    }

    #[test]
    fn download_skips_cached_and_local_files() {
        let scope = Scope::new(vec![
            item(1, "Cached", Stored::Remote { cached: true }),
            item(2, "Local", Stored::Local),
            item(3, "Cloud", Stored::Remote { cached: false }),
            item(4, "External", Stored::External),
        ]);
        let Plan::Act { ids, note } = download(&scope) else {
            panic!("expected direct action")
        };
        assert_eq!(ids, [3]);
        assert_eq!(
            note.as_deref(),
            Some("Skipped 1 already cached and 2 local.")
        );
    }

    #[test]
    fn move_category_uses_the_v0_10_title() {
        let confirmation = move_category("A Book", "New Category");
        assert_eq!(confirmation.title, "Move file to new category folder?");
        assert!(confirmation.detail.contains("“A Book”"));
        assert!(confirmation.detail.contains("folder for “New Category”"));
    }

    #[test]
    fn replace_names_the_remote_copy_cache_and_reading_position() {
        let existing = item(7, "Remote book", Stored::Remote { cached: true });
        let confirmation = replace(&existing, "Incoming book", true);
        assert_eq!(
            confirmation.title,
            "Replace “Remote book” with “Incoming book”?"
        );
        assert!(
            confirmation
                .detail
                .contains("imports “Incoming book” as a new record first")
        );
        assert!(
            confirmation
                .detail
                .contains("After that succeeds, it deletes the existing record")
        );
        assert!(confirmation.detail.contains("local cache"));
        assert!(confirmation.detail.contains("reading position"));
        assert!(
            confirmation
                .detail
                .contains("Baidu Netdisk copy and all its parts are deleted")
        );
        assert!(
            confirmation
                .detail
                .contains("incoming source is removed from its original location")
        );
    }

    #[test]
    fn replace_names_an_external_file_as_kept() {
        let existing = item(7, "External book", Stored::External);
        let confirmation = replace(&existing, "Copy", false);
        assert_eq!(confirmation.title, "Replace “External book” with “Copy”?");
        assert!(confirmation.detail.contains("Only the record is removed"));
        assert!(
            confirmation
                .detail
                .contains("Its file stays at its original path")
        );
        assert!(confirmation.detail.contains("reading position"));
        assert!(!confirmation.detail.contains("incoming source is removed"));
    }

    #[test]
    fn import_others_mentions_moving_sources() {
        let confirmation = import_others(2, true);
        assert_eq!(confirmation.title, "Import 2 remaining files?");
        assert!(
            confirmation
                .detail
                .contains("Possible duplicates stay in review")
        );
        assert!(
            confirmation
                .detail
                .contains("sources of imported files are removed from their original locations")
        );
        assert!(!import_others(2, false).detail.contains("removed"));
    }

    #[test]
    fn trash_label_names_a_folder_and_its_contents() {
        assert_eq!(
            trash_label("Book scans", true),
            "Move folder “Book scans” and everything in it to the Trash"
        );
        assert_eq!(
            trash_label("Book.txt", false),
            "Move “Book.txt” to the Trash"
        );
    }

    #[test]
    fn encrypt_legacy_says_the_unencrypted_copy_is_deleted() {
        let confirmation = encrypt_legacy(3);
        assert_eq!(confirmation.title, "Encrypt 3 remote files?");
        assert!(
            confirmation
                .detail
                .contains("downloads each unencrypted remote copy")
        );
        assert!(confirmation.detail.contains("encrypts it on this computer"));
        assert!(
            confirmation
                .detail
                .contains("uploads it again, and deletes the old unencrypted remote copy")
        );
    }
}
