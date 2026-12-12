//! The import dialog's per-file state and its pure rules: v0.10.0's
//! `processing-pipeline/types.ts` and `helpers.ts` (except
//! `mergeReplaceParams`, which calls the core and lives in the pipeline),
//! plus the importable filter and alert of `routes/index.tsx`'s
//! `handleFilesSelected`.

use crate::components::{MetadataFormValues, MetadataValue};
use crate::model::category_schema::is_importable;
use biblio_core::commands::{
    author::FALLBACK_AUTHOR_NAME,
    processing::{DuplicateInfo, FilePreparedImport},
};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

/// The analysis statuses the worker reports (`FileAnalysisStatus`). Kept
/// as the worker's strings, as v0.10.0 kept them: a status it does not
/// name (`gathering_signals`) falls where v0.10.0's `bucketOf` put it.
pub mod status {
    pub const PENDING: &str = "pending";
    pub const EXTRACTING_NAME: &str = "extracting_name";
    pub const ANALYZING_CONTENT: &str = "analyzing_content";
    pub const READY: &str = "ready";
    pub const PARTIAL: &str = "partial";
    pub const ERROR: &str = "error";
}

/// `DuplicateAction`: what the user chose for a duplicate.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DuplicateAction {
    /// Delete the existing file and import this one.
    Replace,
    /// Do not import; move this file to the Trash.
    Delete,
    /// Keep both files.
    ImportAnyway,
}

impl DuplicateAction {
    /// `ACTION_LABELS`, in v0.10.0's order: label and description.
    pub const ALL: [(DuplicateAction, &'static str, &'static str); 3] = [
        (
            DuplicateAction::Replace,
            "Replace existing",
            "Delete the existing file and import this one",
        ),
        (
            DuplicateAction::Delete,
            "Delete",
            "Do not import — move this file to the system Trash",
        ),
        (
            DuplicateAction::ImportAnyway,
            "Import anyway",
            "Keep both files",
        ),
    ];
}

/// `Bucket`: which panel a file belongs in.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Bucket {
    /// Still being analyzed: in no tab, only in the header's counter.
    Processing,
    /// Analyzed, and needs a person: a duplicate or a partial extraction.
    Review,
    /// Analyzed and healthy.
    Ready,
    /// The analysis or the import failed.
    Failed,
}

/// `TabKey`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum TabKey {
    Review,
    Ready,
    Failed,
}

impl TabKey {
    pub fn bucket(self) -> Bucket {
        match self {
            TabKey::Review => Bucket::Review,
            TabKey::Ready => Bucket::Ready,
            TabKey::Failed => Bucket::Failed,
        }
    }
}

/// `FileItemState`: one path of the import queue.
#[derive(Clone, PartialEq, Debug)]
pub struct FileItem {
    pub path: String,
    pub file_name: String,
    /// One of [`status`].
    pub status: String,
    pub selected: bool,
    pub prepared: Option<FilePreparedImport>,
    pub form_values: MetadataFormValues,
    pub error: Option<String>,
    /// The user edited the form: a late `file-prepared` keeps their values.
    pub user_edited: bool,
    pub suggested_tags: Vec<String>,
    /// AI-extracted author names that matched no author: chips the user
    /// adopts or dismisses. Authors are never created on their own.
    pub suggested_authors: Vec<String>,
    pub duplicate_action: Option<DuplicateAction>,
}

/// `EMPTY_FORM_VALUES` (progress `''`).
pub fn empty_form_values() -> MetadataFormValues {
    MetadataFormValues {
        progress: Some(String::new()),
        ..MetadataFormValues::default()
    }
}

/// The text after the last `/` (`path.substring(lastIndexOf('/') + 1)`),
/// the whole path when that is empty.
pub fn file_name_of(path: &str) -> String {
    let name = &path[path.rfind('/').map_or(0, |i| i + 1)..];
    if name.is_empty() {
        path.to_owned()
    } else {
        name.to_owned()
    }
}

impl FileItem {
    /// The placeholder the path-diff effect appended for a new path.
    pub fn pending(path: String) -> Self {
        let file_name = file_name_of(&path);
        Self {
            form_values: MetadataFormValues {
                display_name: file_name.clone(),
                ..empty_form_values()
            },
            path,
            file_name,
            status: status::PENDING.to_owned(),
            selected: true,
            prepared: None,
            error: None,
            user_edited: false,
            suggested_tags: Vec::new(),
            suggested_authors: Vec::new(),
            duplicate_action: None,
        }
    }

    /// The item is in a status that counts as `analyzing`.
    pub fn in_flight(&self) -> bool {
        matches!(
            self.status.as_str(),
            status::PENDING | status::EXTRACTING_NAME | status::ANALYZING_CONTENT
        )
    }

    /// `ready` or `partial`: the analysis produced something to import.
    pub fn analyzed(&self) -> bool {
        matches!(self.status.as_str(), status::READY | status::PARTIAL)
    }

    /// Whether this analyzed item has no author yet and won't inherit one
    /// by replacing an existing file that already has authors. Deleted
    /// duplicates are never imported, so they don't need an author.
    pub fn needs_author(&self) -> bool {
        self.analyzed()
            && self.form_values.author_ids.is_empty()
            && self.duplicate_action != Some(DuplicateAction::Delete)
            && !(self.duplicate_action == Some(DuplicateAction::Replace)
                && self
                    .duplicate_of()
                    .is_some_and(|d| !d.existing_author_names.is_empty()))
    }

    /// `bucketOf`.
    pub fn bucket(&self) -> Bucket {
        if self.status == status::ERROR {
            return Bucket::Failed;
        }
        if self.in_flight() {
            return Bucket::Processing;
        }
        if self.status == status::PARTIAL || self.duplicate_of().is_some() || self.needs_author() {
            return Bucket::Review;
        }
        Bucket::Ready
    }

    pub fn duplicate_of(&self) -> Option<&DuplicateInfo> {
        self.prepared.as_ref().and_then(|p| p.duplicate_of.as_ref())
    }

    /// `needsDuplicateDecision`.
    pub fn needs_duplicate_decision(&self) -> bool {
        self.duplicate_of().is_some() && self.duplicate_action.is_none()
    }

    pub fn source_is_directory(&self) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|p| p.source_is_directory)
    }

    /// Applies a `file-prepared` result: the form takes the result unless
    /// the user edited it; the status becomes `ready` unless it is already
    /// `partial` or `error`. `category_id` is the category the form
    /// defaults to.
    pub fn apply_prepared(&mut self, result: FilePreparedImport, category_id: Option<i64>) {
        if !self.user_edited {
            let display_name = if result.display_name.is_empty() {
                result.file_name.clone()
            } else {
                result.display_name.clone()
            };
            self.form_values = MetadataFormValues {
                display_name,
                category_id,
                tag_ids: result.tag_ids.clone(),
                author_ids: result.author_ids.clone(),
                metadata: result
                    .metadata
                    .iter()
                    .map(|m| MetadataValue {
                        key: m.key.clone(),
                        value: m.value.clone(),
                        data_type: m.data_type.clone(),
                    })
                    .collect(),
                progress: Some(result.progress.clone().unwrap_or_default()),
                // The bytes stay in the core's cache; the path is the token
                // the preview and the commit use.
                cover_mime_type: result.cover_mime_type.clone(),
                staged_cover_path: result.cover_mime_type.as_ref().map(|_| result.path.clone()),
                ..MetadataFormValues::default()
            };
        }
        if self.status != status::PARTIAL && self.status != status::ERROR {
            self.status = status::READY.to_owned();
        }
        self.suggested_tags = result.suggested_tags.clone();
        self.suggested_authors = result.unresolved_author_names.clone();
        self.prepared = Some(result);
    }

    /// Selected, analyzed, and not waiting for a duplicate decision.
    fn committable(&self) -> bool {
        self.selected && self.analyzed() && !self.needs_duplicate_decision()
    }
}

/// `normalizeCatalogName`: NFC, trimmed, lowercased.
pub fn normalize_catalog_name(name: &str) -> String {
    name.nfc().collect::<String>().trim().to_lowercase()
}

/// `findExistingId`: the row whose name matches `name` by
/// [`normalize_catalog_name`].
pub fn find_existing_id<'a>(
    name: &str,
    rows: impl IntoIterator<Item = (i64, &'a str)>,
) -> Option<i64> {
    let key = normalize_catalog_name(name);
    if key.is_empty() {
        return None;
    }
    rows.into_iter()
        .find(|(_, n)| normalize_catalog_name(n) == key)
        .map(|(id, _)| id)
}

/// The dialog's counts over the items.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counts {
    pub total: usize,
    pub processing: usize,
    pub review: usize,
    pub ready: usize,
    pub failed: usize,
    pub selected_to_import: usize,
    pub selected_to_delete: usize,
    pub selected_needing_decision: usize,
    pub selected_missing_author: usize,
}

impl Counts {
    pub fn of(items: &[FileItem]) -> Self {
        let mut c = Counts {
            total: items.len(),
            ..Counts::default()
        };
        for item in items {
            match item.bucket() {
                Bucket::Processing => c.processing += 1,
                Bucket::Review => c.review += 1,
                Bucket::Ready => c.ready += 1,
                Bucket::Failed => c.failed += 1,
            }
            if item.selected && item.analyzed() {
                if item.needs_duplicate_decision() {
                    c.selected_needing_decision += 1;
                } else if item.duplicate_action == Some(DuplicateAction::Delete) {
                    c.selected_to_delete += 1;
                } else {
                    c.selected_to_import += 1;
                    if item.needs_author() {
                        c.selected_missing_author += 1;
                    }
                }
            }
        }
        c
    }

    pub fn analyzed(&self) -> usize {
        self.total - self.processing
    }

    pub fn of_tab(&self, tab: TabKey) -> usize {
        match tab {
            TabKey::Review => self.review,
            TabKey::Ready => self.ready,
            TabKey::Failed => self.failed,
        }
    }

    /// The Import button's label.
    pub fn import_label(&self, importing: bool) -> String {
        if importing {
            "Importing...".into()
        } else if self.selected_needing_decision > 0 {
            format!(
                "Choose {} duplicate action{}",
                self.selected_needing_decision,
                plural(self.selected_needing_decision)
            )
        } else if self.selected_to_import > 0 {
            let delete = if self.selected_to_delete > 0 {
                format!(" ({} delete)", self.selected_to_delete)
            } else {
                String::new()
            };
            format!("Import {}{delete}", self.selected_to_import)
        } else {
            format!(
                "Delete {} file{}",
                self.selected_to_delete,
                plural(self.selected_to_delete)
            )
        }
    }

    /// The footer's summary at the left.
    pub fn summary(&self) -> String {
        if self.selected_needing_decision > 0 {
            format!(
                "{} duplicate decision{} needed",
                self.selected_needing_decision,
                plural(self.selected_needing_decision)
            )
        } else if self.selected_to_import > 0 {
            let fallback_note = if self.selected_missing_author > 0 {
                format!(
                    " · {} will use {}",
                    self.selected_missing_author, FALLBACK_AUTHOR_NAME
                )
            } else {
                String::new()
            };
            if self.selected_to_delete > 0 {
                format!(
                    "{} selected to import · {} to delete{fallback_note}",
                    self.selected_to_import, self.selected_to_delete
                )
            } else {
                format!(
                    "{} selected to import{fallback_note}",
                    self.selected_to_import
                )
            }
        } else if self.selected_to_delete > 0 {
            format!("{} to delete", self.selected_to_delete)
        } else {
            "Nothing selected.".into()
        }
    }

    /// The Import button is disabled.
    pub fn import_disabled(&self, importing: bool) -> bool {
        importing
            || self.selected_needing_decision > 0
            || (self.selected_to_import == 0 && self.selected_to_delete == 0)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The items the Import button commits, in order; `None` while a selected
/// item still needs a duplicate decision.
pub fn to_process(items: &[FileItem]) -> Option<Vec<FileItem>> {
    if items
        .iter()
        .any(|i| i.selected && i.analyzed() && i.needs_duplicate_decision())
    {
        return None;
    }
    Some(items.iter().filter(|i| i.committable()).cloned().collect())
}

/// The tab the dialog switches to once nothing is analyzing: Review,
/// then Ready, then Failed, the first that has files.
pub fn settled_tab(counts: &Counts) -> Option<TabKey> {
    if counts.review > 0 {
        Some(TabKey::Review)
    } else if counts.ready > 0 {
        Some(TabKey::Ready)
    } else if counts.failed > 0 {
        Some(TabKey::Failed)
    } else {
        None
    }
}

/// What `handleFilesSelected` keeps: folder-scanned paths always, other
/// paths when a category accepts their extension. Answers the kept paths,
/// their folder roots, and how many were skipped.
pub fn filter_importable(
    paths: Vec<String>,
    folder_roots: &HashMap<String, String>,
) -> (Vec<String>, HashMap<String, String>, usize) {
    let mut kept = Vec::new();
    let mut kept_roots = HashMap::new();
    let mut skipped = 0;
    for path in paths {
        if let Some(root) = folder_roots.get(&path) {
            kept_roots.insert(path.clone(), root.clone());
            kept.push(path);
        } else if is_importable(Some(&path)) {
            kept.push(path);
        } else {
            skipped += 1;
        }
    }
    (kept, kept_roots, skipped)
}

/// The alert for unsupported files, v0.10.0's text.
pub fn skipped_alert(skipped: usize) -> String {
    let supported: Vec<String> = crate::model::category_schema::importable_extensions()
        .into_iter()
        .map(|e| format!(".{e}"))
        .collect();
    format!(
        "Skipped {skipped} unsupported file{}. Only {} files and folders are supported.",
        plural(skipped),
        supported.join(" / ")
    )
}

/// The Folder picker's alert when every picked folder is empty.
pub fn empty_folders_alert(count: usize) -> String {
    if count == 1 {
        "The selected folder is empty.".into()
    } else {
        format!("All {count} selected folders are empty.")
    }
}

/// The drop's alert for empty dropped folders.
pub fn empty_dropped_folders_alert(count: usize) -> String {
    if count == 1 {
        "The dropped folder is empty.".into()
    } else {
        format!("{count} dropped folders are empty.")
    }
}

/// `formatBytes`: `—` for none, bytes below 1 KiB, else one decimal of
/// KB, MB, GB or TB (1024 each).
pub fn format_bytes(bytes: Option<i64>) -> String {
    let Some(bytes) = bytes else {
        return "—".into();
    };
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut n = bytes as f64 / 1024.0;
    let mut i = 0;
    while n >= 1024.0 && i < units.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    format!("{n:.1} {}", units[i])
}

/// `formatAuthors`: comma-joined, `None` for none.
pub fn format_authors(names: &[String]) -> String {
    if names.is_empty() {
        "None".into()
    } else {
        names.join(", ")
    }
}

/// The folder roots the import touched, each with whether a folder (not
/// an archive) was imported from it, for `import_finalize`.
pub fn finalize_roots(
    processed: &[FileItem],
    folder_roots: &HashMap<String, String>,
) -> Vec<(String, bool)> {
    let mut order: Vec<String> = Vec::new();
    let mut had: HashMap<String, bool> = HashMap::new();
    for item in processed {
        let Some(root) = folder_roots.get(&item.path) else {
            continue;
        };
        if !had.contains_key(root) {
            order.push(root.clone());
        }
        let entry = had.entry(root.clone()).or_insert(false);
        if item.source_is_directory() {
            *entry = true;
        }
    }
    order
        .into_iter()
        .map(|root| {
            let dirs = had[&root];
            (root, dirs)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(path: &str, duplicate: bool) -> FilePreparedImport {
        FilePreparedImport {
            path: path.into(),
            file_name: file_name_of(path),
            display_name: String::new(),
            category_id: None,
            tag_ids: vec![1],
            author_ids: vec![],
            metadata: vec![],
            unresolved_author_names: vec!["Frank Herbert".into()],
            cover_mime_type: Some("image/png".into()),
            progress: None,
            suggested_tags: vec!["Sci-Fi".into()],
            duplicate_of: duplicate.then(|| DuplicateInfo {
                existing_file_id: 7,
                existing_display_name: "Dune".into(),
                existing_progress: None,
                existing_size: Some(10),
                new_size: Some(12),
                existing_author_names: vec![],
                recommendation: serde_json::from_value(serde_json::json!("Replace")).unwrap(),
            }),
            batch_duplicate_group: None,
            source_is_directory: false,
        }
    }

    #[test]
    fn file_names_follow_the_last_slash() {
        assert_eq!(file_name_of("/a/b/Dune.txt"), "Dune.txt");
        assert_eq!(file_name_of("Dune.txt"), "Dune.txt");
        assert_eq!(file_name_of("/a/b/"), "/a/b/");
    }

    #[test]
    fn a_prepared_result_with_an_author_readies_the_item_and_missing_author_goes_to_review() {
        let mut item = FileItem::pending("/s/Dune.txt".into());
        assert_eq!(item.bucket(), Bucket::Processing);
        let mut with_author = prepared("/s/Dune.txt", false);
        with_author.author_ids = vec![10];
        item.apply_prepared(with_author, Some(3));
        assert_eq!(item.status, status::READY);
        assert_eq!(item.form_values.display_name, "Dune.txt");
        assert_eq!(item.form_values.category_id, Some(3));
        assert_eq!(item.form_values.progress.as_deref(), Some(""));
        assert_eq!(
            item.form_values.staged_cover_path.as_deref(),
            Some("/s/Dune.txt")
        );
        assert_eq!(item.suggested_tags, ["Sci-Fi"]);
        assert_eq!(item.suggested_authors, ["Frank Herbert"]);
        assert!(!item.needs_author());
        assert_eq!(item.bucket(), Bucket::Ready);

        let mut authorless = FileItem::pending("/s/Anon.txt".into());
        authorless.apply_prepared(prepared("/s/Anon.txt", false), Some(3));
        assert!(authorless.needs_author());
        assert_eq!(authorless.bucket(), Bucket::Review);
        let counts = Counts::of(&[authorless]);
        assert_eq!(counts.selected_missing_author, 1);
        assert!(!counts.import_disabled(false));
        assert_eq!(counts.summary(), "1 selected to import · 1 will use 佚名");
    }

    #[test]
    fn replacing_an_existing_authored_file_satisfies_needs_author() {
        let mut item = FileItem::pending("/s/Dune.txt".into());
        let mut prep = prepared("/s/Dune.txt", true);
        prep.duplicate_of
            .as_mut()
            .unwrap()
            .existing_author_names
            .push("Frank Herbert".into());
        item.apply_prepared(prep, None);
        assert!(item.needs_author());
        item.duplicate_action = Some(DuplicateAction::Replace);
        assert!(!item.needs_author());
    }

    #[test]
    fn user_edits_survive_a_late_result_and_errors_stay() {
        let mut item = FileItem::pending("/s/Dune.txt".into());
        item.form_values.display_name = "Mine".into();
        item.user_edited = true;
        item.status = status::ERROR.into();
        item.apply_prepared(prepared("/s/Dune.txt", false), None);
        assert_eq!(item.form_values.display_name, "Mine");
        assert_eq!(item.status, status::ERROR);
        assert_eq!(item.bucket(), Bucket::Failed);
    }

    #[test]
    fn duplicates_need_a_decision_before_import() {
        let mut item = FileItem::pending("/s/Dune.txt".into());
        item.apply_prepared(prepared("/s/Dune.txt", true), None);
        assert_eq!(item.bucket(), Bucket::Review);
        let items = vec![item.clone()];
        let counts = Counts::of(&items);
        assert_eq!(counts.selected_needing_decision, 1);
        assert_eq!(counts.import_label(false), "Choose 1 duplicate action");
        assert_eq!(counts.summary(), "1 duplicate decision needed");
        assert!(counts.import_disabled(false));
        assert!(to_process(&items).is_none());

        item.duplicate_action = Some(DuplicateAction::Delete);
        let items = vec![item.clone()];
        let counts = Counts::of(&items);
        assert_eq!(counts.import_label(false), "Delete 1 file");
        assert_eq!(counts.summary(), "1 to delete");
        assert_eq!(to_process(&items).map(|v| v.len()), Some(1));
    }

    #[test]
    fn labels_count_imports_and_deletes() {
        let mut a = FileItem::pending("/a.txt".into());
        a.status = status::READY.into();
        a.form_values.author_ids = vec![1];
        let mut b = FileItem::pending("/b.txt".into());
        b.apply_prepared(prepared("/b.txt", true), None);
        b.duplicate_action = Some(DuplicateAction::Delete);
        let counts = Counts::of(&[a.clone(), b]);
        assert_eq!(counts.import_label(false), "Import 1 (1 delete)");
        assert_eq!(counts.summary(), "1 selected to import · 1 to delete");
        assert_eq!(counts.import_label(true), "Importing...");
        a.selected = false;
        assert_eq!(Counts::of(&[a]).summary(), "Nothing selected.");
    }

    #[test]
    fn settled_tabs_prefer_review_then_ready_then_failed() {
        let mut c = Counts::default();
        assert_eq!(settled_tab(&c), None);
        c.failed = 1;
        assert_eq!(settled_tab(&c), Some(TabKey::Failed));
        c.ready = 1;
        assert_eq!(settled_tab(&c), Some(TabKey::Ready));
        c.review = 1;
        assert_eq!(settled_tab(&c), Some(TabKey::Review));
    }

    #[test]
    fn catalog_names_match_across_case_space_and_unicode_forms() {
        let rows = [(1, "Action"), (2, "Caf\u{e9}")];
        assert_eq!(find_existing_id("  action ", rows), Some(1));
        assert_eq!(find_existing_id("Cafe\u{301}", rows), Some(2));
        assert_eq!(find_existing_id("   ", rows), None);
        assert_eq!(find_existing_id("Drama", rows), None);
    }

    #[test]
    fn the_importable_filter_trusts_folder_scans() {
        let mut roots = HashMap::new();
        roots.insert("/f/pages".to_string(), "/f".to_string());
        let (kept, kept_roots, skipped) = filter_importable(
            vec!["/a.txt".into(), "/b.pdf".into(), "/f/pages".into()],
            &roots,
        );
        assert_eq!(kept, ["/a.txt", "/f/pages"]);
        assert_eq!(kept_roots.len(), 1);
        assert_eq!(skipped, 1);
        assert_eq!(
            skipped_alert(1),
            "Skipped 1 unsupported file. Only .txt / .cbz / .zip / .cbr / .rar / .cb7 / .cbt / .tar / .7z files and folders are supported."
        );
        assert!(skipped_alert(2).starts_with("Skipped 2 unsupported files. "));
    }

    #[test]
    fn alerts_and_sizes_read_as_v0_10_0() {
        assert_eq!(empty_folders_alert(1), "The selected folder is empty.");
        assert_eq!(empty_folders_alert(3), "All 3 selected folders are empty.");
        assert_eq!(
            empty_dropped_folders_alert(1),
            "The dropped folder is empty."
        );
        assert_eq!(
            empty_dropped_folders_alert(2),
            "2 dropped folders are empty."
        );
        assert_eq!(format_bytes(None), "—");
        assert_eq!(format_bytes(Some(512)), "512 B");
        assert_eq!(format_bytes(Some(1536)), "1.5 KB");
        assert_eq!(format_bytes(Some(3 * 1024 * 1024)), "3.0 MB");
        assert_eq!(format_authors(&[]), "None");
        assert_eq!(format_authors(&["A".into(), "B".into()]), "A, B");
    }

    #[test]
    fn finalize_roots_mark_folder_imports_per_root() {
        let mut roots = HashMap::new();
        roots.insert("/r1/a.cbz".to_string(), "/r1".to_string());
        roots.insert("/r1/dir".to_string(), "/r1".to_string());
        roots.insert("/r2/b.cbz".to_string(), "/r2".to_string());
        let mut dir = FileItem::pending("/r1/dir".into());
        let mut p = prepared("/r1/dir", false);
        p.source_is_directory = true;
        dir.apply_prepared(p, None);
        let items = vec![
            FileItem::pending("/r1/a.cbz".into()),
            dir,
            FileItem::pending("/r2/b.cbz".into()),
            FileItem::pending("/loose.txt".into()),
        ];
        assert_eq!(
            finalize_roots(&items, &roots),
            [("/r1".to_string(), true), ("/r2".to_string(), false)]
        );
    }
}
