# 破坏性操作：implement spec

Feature: `docs/feature/destructive-actions.md` @ `27cdbff61faac614c2bfc360dc99427e8efa790d`

This spec is open until the feature ships, and `/go-work` carries it out. Do not edit it while working it; only `to-implement-spec` changes it. Before work starts or resumes, check that the hash above still matches `git hash-object docs/feature/destructive-actions.md`; if it does not, the feature changed, so stop and rerun `to-implement-spec`. Each step is one commit whose message ends with the trailer `Spec-Step: destructive-actions#<n>`. The commit that lands the last step sets the feature doc's Status to `shipped` and moves this file to `docs/spec/archived/<YYYY-MM-DD>-destructive-actions.md` with `git mv`, dated that day. Nothing reads an archived spec again.

core 增加三个模块：废纸篓端口 `Trash`、可撤销的存储内移动 `UndoableMove`、统一的文件删除 `removal`。导入提交改为按规则处置源，`import_finalize` 只清理本次导入腾空的目录。下载和写入探测改为从不覆盖已有文件。Cleanup 的重新分析不再改分类。UI 增加一个 `consequences` 模块，集中生成每个确认框的标题、正文和计数。文件页、选择栏、导入复核和 Settings 都通过它弹确认框。

本 spec 中 `core/` 指 `crates/biblio-core/src/`，`ui/` 指 `crates/biblio-ui/src/`。

## Behavior map

| Feature doc line | Owner | Test |
| --- | --- | --- |
| 规则一 1：Move 模式下普通文件先完整进入存储文件夹，再从原处移除 | `core/commands/file/create_replace.rs` 导入提交 | `move_import_removes_a_file_source_after_commit` |
| 规则一 2：Move 模式下文件夹打包后，整个源文件夹进废纸篓，打包漏掉的文件随之留在废纸篓 | `create_replace.rs` 导入提交，经 `Trash` | `move_import_sends_a_folder_source_to_trash_whole` |
| 规则一 3：选中根目录只移除导入后完全变空的目录。存储文件夹和包含它的目录永不移除 | `core/commands/file/folder_import.rs` `import_finalize` | `finalize_removes_only_directories_emptied_by_this_import`、`finalize_after_a_trash_failure_leaves_the_source_tree_intact`、`finalize_never_removes_the_storage_folder_or_its_ancestors` |
| 规则一 4：重复项移到废纸篓不弹框，名称写明对象，文件夹写明「及其全部内容」 | `ui/consequences.rs` `trash_label`。`core/commands/file/delete_move.rs` `file_delete_source` 经 `Trash` | `trash_label_names_a_folder_and_its_contents`、`duplicate_trash_goes_through_the_trash_port` |
| 规则一 5：Copy 模式下源留在原处 | `create_replace.rs` 导入提交 | `copy_import_keeps_file_and_folder_sources` |
| 规则二 1：Download 只对没有本地缓存的远端文件可用。批量跳过已缓存和本地文件并说明数量 | `core/services/download_worker.rs`（不重复下载）。`ui/consequences.rs` `download`。`ui/detail.rs` 菜单 | `download_of_a_cached_file_keeps_its_cache`、`download_skips_cached_and_local_files`、`cached_remote_file_has_no_download_command` |
| 规则二 2：缓存位置有书库不认识的文件时，下载写到新文件名 | `download_worker.rs` `publish` | `download_never_replaces_an_untracked_file` |
| 规则二 3：写入探测用不存在的文件名，只删除这个文件 | `core/commands/settings.rs` `settings_set` | `saving_storage_keeps_an_existing_biblio_test_file` |
| 规则三：确认框写明对象（文件名，或实际处理的文件数）和全部后果。确认后只做写明的事 | `ui/consequences.rs`。`ui/ui/overlay.rs` `ask` | `consequences` 单元测试（见下）、`delete_confirm_names_the_file` |
| 删除文件：单个和批量后果相同。不在存储文件夹里的文件只删记录 | `core/commands/file/removal.rs`。`consequences::delete` | `delete_removes_stored_bytes_cache_and_record`、`delete_of_an_external_file_keeps_its_bytes`、`delete_names_external_files_as_record_only` |
| Replace：先导入新记录，成功后删除已有记录、文件、缓存和阅读位置。库外文件保留。Move 时写明源被移除 | `core/commands/file/search_lucky_status.rs` `file_replace` 经 `removal`。`consequences::replace` | `replace_removes_the_old_cache`、`replace_of_an_external_record_keeps_its_file`、`replace_names_the_remote_copy_cache_and_reading_position`、`replace_names_an_external_file_as_kept` |
| Clear cache：只计入有缓存的文件 | `consequences::clear_cache` | `clear_cache_counts_only_cached_files`、`clear_cache_with_nothing_cached_asks_nothing` |
| Upload：只计入本地文件，写明远端文件被跳过 | `consequences::upload` | `upload_counts_only_local_files_and_names_skipped_remote` |
| Encrypt legacy remote files：写明删除旧的未加密远端副本 | `consequences::encrypt_legacy` | `encrypt_legacy_says_the_unencrypted_copy_is_deleted` |
| 改分类：存储文件夹里的本地文件换分类时弹「Move file to new category folder?」 | `ui/detail.rs` Save。`consequences::move_category` | `category_change_asks_before_moving_the_file` |
| 批量导入其余文件：Move 模式下写明源被移除 | `ui/imports/review.rs`。`consequences::import_others` | `import_others_mentions_moving_sources` |
| 存储内移动：先校验全部输入，再移动。只有改分类弹框 | `core/commands/file/update_favorite.rs` `file_update`。`core/commands/category.rs` `category_update` | `category_save_with_blank_title_moves_nothing`、`category_rename_with_invalid_view_config_moves_nothing` |
| 存储内移动：Cleanup 的重新分析不改分类 | `core/commands/file/reanalyze.rs` | 无测试。改分类的分支和 `file_move_category` 一起删除，`cargo check` 证明没有残留调用 |
| Fails：移到废纸篓失败时源留在原处，导入完成，提示源没有移除 | `create_replace.rs` 导入提交 | `trash_failure_keeps_the_source_and_warns` |
| Fails：源包含存储文件夹时拒绝导入 | `create_replace.rs` 导入提交 | `import_refuses_a_source_that_contains_the_storage_folder` |
| Fails：打包后没有任何文件时拒绝导入 | `core/commands/file/storage_files.rs` 打包 | `folder_with_nothing_to_pack_is_refused`、`folder_with_only_empty_directories_is_refused` |
| Fails：移动后书库更新失败时搬回。分类改名遇到已存在的文件夹时拒绝 | `storage_files.rs` `UndoableMove`。`category.rs` | `undoable_move_reverts_when_dropped`、`undoable_move_refuses_an_existing_target`、`category_rename_refuses_an_existing_folder` |
| Fails：Replace 导入失败时旧书不动。删除已有记录失败时两条记录都保留并提示 | `file_replace` | `failed_replacement_preserves_existing_file_and_database_backup`（已有）、`replace_cleanup_failure_keeps_both_records_and_warns` |
| Fails：远端分片只删掉一部分时，记录保留，并记下尚未删除的分片 | `removal.rs` | `partial_remote_delete_keeps_the_record_and_the_undeleted_parts`、`split_delete_retry_with_no_parts_left_calls_no_remote_delete` |
| Fails：上传后移除本地文件失败时提示，不报告为成功 | `core/services/upload_worker.rs`。`ui/app.rs` 事件处理 | 无自动测试，见 `## Not this` |
| Fails：批量中途失败时逐个提示失败的文件。批量 Clear cache 结束时提示清除和失败的数量 | worker 事件（已有）。`ui/selection.rs` `clear_caches` | `bulk_clear_cache_continues_past_a_failure_and_counts_both` |
| Limits：卷不支持废纸篓时，按移到废纸篓失败处理 | `Trash` 的 `SystemTrash` 适配器返回错误 | 同 `trash_failure_keeps_the_source_and_warns` |
| Not this：Biblio 自己的上传在确认后改变文件位置。没有删完的文件只保证能再次删除。只删记录的操作。Schema 导出。并发写入。确认框外观 | 不改动 | 无 |

Replaces: `core/services/download_worker/tests.rs` 中两段不再成立的断言。`download_catalog_failure_rolls_back_cache_publication` 验证「恢复被覆盖的已有缓存」的那一半，因为发布从此不覆盖已有文件，只保留「SQL 失败时删掉新发布的文件」那一半。`uncached_open_joins_download_and_resolves_committed_copy` 在下载完成后再次请求并等待 `f.fetch("second")` 的那一半（`tests.rs:210–213`），改为断言第二次请求直接解析到已有缓存、不再取数据。下载进行中合并请求的那一半保留。

## Modules

### `core/services/trash.rs` `Trash`（new）

```rust
/// Puts files and folders in the user's Trash.
pub(crate) trait Trash: Send + Sync {
    /// Moves `path`, a file or a directory with everything in it, to the
    /// Trash. A missing `path` is `Ok`. Never deletes permanently.
    fn put(&self, path: &std::path::Path) -> Result<(), String>;
}

/// Production adapter: `trash::delete`.
pub(crate) struct SystemTrash;

/// Test adapter. Moves each path into `dir` and records it, or fails every
/// call when built with `failing()`.
#[cfg(test)]
pub(crate) struct FakeTrash { /* dir, recorded paths, fail flag */ }
#[cfg(test)]
impl FakeTrash {
    pub(crate) fn new(dir: std::path::PathBuf) -> Self;
    pub(crate) fn failing() -> Self;
    /// Original paths put so far, in order.
    pub(crate) fn put_paths(&self) -> Vec<std::path::PathBuf>;
}
```

- Invariants: `put` 要么把整个路径移进废纸篓，要么返回 `Err` 且不动它。任何实现都不做永久删除。
- Errors: 卷不支持废纸篓、权限不足、文件被占用时返回 `Err`，消息可直接显示给用户。
- Configuration: `ServiceState` 增加字段 `pub(crate) trash: Arc<dyn Trash>`。`Library::open` 不变，内部调用新增的 `pub(crate) async fn open_with(config_dir, events, trash: Arc<dyn Trash>)`，传入 `SystemTrash`。

Behind the seam: 平台差异、`trash` crate 的错误映射（今天在 `delete_move.rs:17–25`）。

Call site:

```rust
if let Err(e) = app.trash.put(&source) {
    warning = Some(format!("The source stayed at {}: {e}", source.display()));
}
```

`file_delete_source` 的签名改为 `pub async fn file_delete_source(app: Library, path: String) -> Result<(), String>`，它唯一的调用方 `ui/imports/review.rs:317` 在同一步传入 `app.db()`。

### `core/commands/test_helpers.rs` `Profile`（new，test only）

```rust
#[cfg(test)]
pub(crate) struct Profile {
    pub app: crate::Library,
    pub storage: std::path::PathBuf,
    /// A folder outside storage to create import sources in.
    pub sources: std::path::PathBuf,
    pub trash: std::sync::Arc<crate::services::trash::FakeTrash>,
    _dir: tempfile::TempDir,
}
#[cfg(test)]
impl Profile {
    /// A migrated profile in a temp dir, storage configured, import mode Move,
    /// a `FakeTrash` that moves into the temp dir.
    pub(crate) async fn new() -> Self;
    /// Same, with a `FakeTrash::failing()`.
    pub(crate) async fn with_failing_trash() -> Self;
    /// Creates a category bound to the built-in schema `slug`; returns its id.
    pub(crate) async fn category(&self, slug: &str) -> i64;
    pub(crate) async fn set_import_mode(&self, mode: &str);
}
```

步骤 3、4、5、7、8 的 core 测试都用它，各自写在被测模块文件的 `#[cfg(test)] mod tests` 里，避免两个步骤改同一个测试文件。

### `core/commands/file/storage_files.rs` `UndoableMove`（new）

```rust
/// A rename inside the storage folder that is undone when dropped, unless
/// `keep` is called. Works for files and directories.
#[must_use]
pub(crate) struct UndoableMove { /* from, to, kept */ }

impl UndoableMove {
    /// Renames `from` to `to` with `std::fs::rename` only. Refuses with
    /// `TARGET_EXISTS` when `to` exists, so it never merges or replaces.
    /// A failed rename, including one across volumes, returns its error and
    /// moves nothing. There is no copy fallback.
    pub(crate) fn start(from: &std::path::Path, to: &std::path::Path) -> Result<Self, String>;
    pub(crate) fn to(&self) -> &std::path::Path;
    /// Makes the move permanent.
    pub(crate) fn keep(self);
}

impl Drop for UndoableMove {
    /// Renames `to` back to `from`; logs when that fails.
    fn drop(&mut self);
}
```

- Ordering: 调用方先校验全部输入，再 `start`，再在一个事务里写书库，`commit` 成功后 `keep`。任何 `?` 提前返回都会触发 `Drop` 搬回。正向 rename 成功，说明两端在同一个卷上，所以反向 rename 也能成功。
- Errors: `TARGET_EXISTS`。其余 I/O 错误原样返回，且文件不动。

Behind the seam: 搬回的实现。step 2 只增加 `UndoableMove`，今天的 `move_file`（`storage_files.rs:227`）保留。step 7 把它最后一个调用方迁到 `UndoableMove`，然后删除 `move_file` 和它在 `core/commands/file.rs:33` 的引入。

Call site:

```rust
validate_update(&display_name, &progress)?;
let moved = match plan_category_move(&pool, id, category_id).await? {
    Some((from, to)) => Some(UndoableMove::start(&from, &to)?),
    None => None,
};
let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
if let Some(m) = &moved {
    set_stored_path(&mut tx, id, m.to()).await?;
}
write_form(&mut tx, id, category_id, &display_name, &progress).await?;
tx.commit().await.map_err(|e| e.to_string())?;
if let Some(m) = moved {
    m.keep();
}
```

### `core/commands/file/create_replace.rs` 导入提交（changed）

`file_create` 和 `file_replace` 的参数不变。`FileCreateResponse` 增加字段 `pub source_disposed: bool`：Move 模式下源已从原处移除或已进废纸篓时为 `true`，其余为 `false`。

暂存之前，`file_create` 在今天「源在存储文件夹里」的检查（`create_replace.rs:166`）之外，还拒绝等于或包含规范化存储文件夹的源，错误码 `SOURCE_CONTAINS_STORAGE`。此时什么都不暂存，源和书库都不动。

提交成功后的源处置：

| 导入模式 | 源 | 提交后 |
| --- | --- | --- |
| Copy | 文件或文件夹 | 不动，`source_disposed = false` |
| Move | 普通文件 | `remove_file`。成功时 `source_disposed = true`。失败时 `warning` 写「The source stayed at {path}: {error}」 |
| Move | 文件夹 | `app.trash.put(source)`。成功时 `source_disposed = true`。失败时 `warning` 同上 |

- Invariants: 源处置只在书库事务提交成功之后发生。提交失败时，源一定不动。
- Errors: 打包器写入 0 个**文件**时返回 `NOTHING_TO_PACK`，并删除已建的目标文件，不写书库，源不动。目录条目不算文件，0 字节的文件算文件。图片打包器（`zip_image_dir`）和整树打包器（`zip_dir`）都适用。
- `FileCreateResponse.warning` 的含义扩大为「导入完成但有需要用户知道的事」。Replace 的旧记录清理警告也走这里，两条同时出现时用换行连接。

Behind the seam: Move/Copy 的读取（`create_replace.rs:251–258`）、普通文件与文件夹的分支、包含关系检查、警告拼接。

### `core/commands/file/folder_import.rs` `import_finalize`（changed）

```rust
/// Removes the directories that this import left empty: for each path in
/// `disposed`, its ancestors up to and including `folder_root`, deepest
/// first. Does nothing in Copy mode.
pub async fn import_finalize(
    app: Library,
    folder_root: String,
    disposed: Vec<String>,
) -> Result<(), String>
```

- Invariants: 只对 `disposed` 中各个源的祖先目录调用 `std::fs::remove_dir`，范围到 `folder_root` 为止，自深到浅。`remove_dir` 不会删非空目录。存储文件夹及其任何祖先都跳过。这个函数永远不调用 `remove_dir_all`，也不删除任何文件。源处置失败的导入不在 `disposed` 里，它的整棵目录树和它的祖先都不会被动。选中根目录下其他原本就空的目录保留。
- Errors: 单个目录移除失败时记日志并继续。函数仍返回 `Ok`，与今天一致。
- Callers: `ui/imports/review.rs` 在每次导入成功后调用，`disposed` 只包含 `source_disposed == true` 的源。`had_folder_imports` 参数删除。

### `core/commands/file/removal.rs`（new）

```rust
pub(crate) enum Removed {
    /// Bytes, cache and record are gone.
    Gone,
    /// The file lives outside the storage folder: only the record is gone.
    RecordOnly,
}

/// Deletes one remote object. Production adapter: Baidu, through the
/// existing `delete_on_remote`.
#[async_trait::async_trait]
pub(crate) trait RemoteDelete: Send + Sync {
    async fn delete(&self, pool: &sqlx::SqlitePool, remote_path: &str) -> Result<(), String>;
}
pub(crate) struct BaiduRemoteDelete;

/// Deletes a library file everywhere: its stored bytes or its remote copy
/// with every part, its local cache, then its record (which cascades the
/// reading position, parts, links, metadata and cover).
pub(crate) async fn remove(app: &crate::Services, id: i64) -> Result<Removed, String>;

/// `remove` with an injected remote adapter.
pub(crate) async fn remove_with(
    app: &crate::Services,
    id: i64,
    remote: &impl RemoteDelete,
) -> Result<Removed, String>;
```

- Ordering: 先删字节（本地存储文件，或远端副本），再删本地缓存，最后删记录。删缓存时持有 `cache_access` 写锁。
- Remote dispatch: 按 `files.remote_container` 分派，与 AGENTS.md 对下载的规定一致。`bbx1-split` 删除 `remote_parts` 里列出的分片，一个分片都不剩时不调用远端。`bbx1` 和 SQL `NULL` 删除单个对象。
- Invariants: 每一步都把 NotFound 当作成功，所以失败后重试能走完。远端分片逐个删除，每删掉一个就删除它在 `remote_parts` 里的那一行，所以重试只删剩下的分片。任何一步出错时，记录保留。缺失的记录返回 `Ok(Removed::Gone)`。
- Errors: 第一个出错的步骤的消息，前缀写明是哪一步（`remote`、`file`、`cache`、`record`）。
- Callers: `delete_move::file_delete`（单个删除）、`delete_worker`（批量删除）、`file_replace`（清理旧记录）。三者今天各有一份实现（`delete_move.rs:28–80`、`delete_worker.rs:50–141`、经 `file_delete` 的 Replace），都改为调用 `remove`。`remote::delete_on_remote_for_file` 删除，它的分片循环移进 `remove_with`。同一步把 AGENTS.md 的删除规则改为：「Delete files through `removal::remove`, which deletes the stored bytes or every remote part, then the local cache, then the record. Each remote part's `remote_parts` row is deleted as soon as that part is deleted, so a retry resumes.」

Behind the seam: 本地、外部、远端三种存储的分支，单对象与分片的分支，缓存路径解析。

Call site:

```rust
pub async fn file_delete(app: Library, id: i64) -> Result<FileDeleteResponse, String> {
    removal::remove(&app, id).await?;
    Ok(FileDeleteResponse { success: true })
}
```

**Replace 的顺序。** `file_replace` 保持今天的先导入后清理（`search_lucky_status.rs:370`）。新记录提交成功后，对旧记录调用 `removal::remove`。返回 `Removed::RecordOnly` 时，库外的旧文件保留在原路径。清理失败时，新旧两条记录都保留，`warning` 写「The existing record was not deleted: {error}」。导入失败时，旧记录和旧文件都不动。已有回归测试 `failed_replacement_preserves_existing_file_and_database_backup` 保留。

### `core/services/download_worker.rs` 不覆盖（changed）

`file_download_from_remote`、`readable_copy` 的签名不变。

- 任务开始时，在 `cache_access` 读锁下检查记录的缓存指针。指针指向一个存在的文件时，直接以 `Ready(path)` 结束，不取数据。显式 Download 和打开 TXT 走同一条路径。
- `publish` 在写锁下用不覆盖的方式落盘（`TempPath::persist_noclobber`），目标是 `{id}_{basename}`。遇到 `AlreadyExists` 时依次尝试 `{id}-2_{basename}`、`{id}-3_{basename}`……，落盘成功的文件名记为缓存指针。命名逻辑写在 `download_worker.rs` 里，不引用 `commands::file::storage_files`。删除「备份已有目标、失败时还原」的分支。SQL 失败时只删掉刚发布的文件。

### `core/commands/settings.rs` 写入探测（changed）

`settings_set` 签名不变。写入探测改为 `tempfile::Builder::new().prefix(".biblio-write-check-").tempfile_in(&dir)`。创建失败返回 `STORAGE_PATH_NOT_WRITABLE`，探测文件随 drop 删除。不再碰 `.biblio_test`。

### `core/services/upload_worker.rs` 和 `reencrypt_worker.rs` 的终态（changed）

- 上传和书库更新都成功、但删除本地文件失败时，终态事件的 `status` 为 `"warning"`，`warning` 字段写「Uploaded; the local file stayed at {path}: {error}」。
- 加密补齐上传新副本、更新书库都成功，但删除旧的未加密远端对象失败时，终态事件的 `status` 为 `"warning"`，`file_name` 是这本书的名称，`warning` 字段写「Encrypted copy uploaded; the old unencrypted copy is still on Baidu Netdisk: {error}」。
- `ui/app.rs` 的 `remote-*` 事件处理按 `error`、`warning`、`status` 的顺序取第一个非空字段作为提示。`status` 为 `"success"` 或 `"warning"` 时刷新书库。

### `core/commands/file/reanalyze.rs` 重新分析（changed）

`file_reanalyze_missing_tags` 只写标签、作者和元数据。删除改分类的分支（`reanalyze.rs:224–232`），也删除它唯一调用的 `delete_move::file_move_category`。`ui/admin.rs` 中 Missing tags 的说明改为「Run analysis again on novels that have no tags. It adds tags, authors and metadata, and never changes a category.」。

### `ui/consequences.rs`（new）

```rust
/// Where one selected file's bytes live.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// In the storage folder.
    Local,
    /// Outside the storage folder; Biblio only keeps a record.
    External,
    Remote { cached: bool },
}

pub struct Item {
    pub id: i64,
    pub name: String,
    pub stored: Stored,
}

impl From<&api::FileListItem> for Item { /* … */ }
impl From<&api::FileWithDetails> for Item { /* … */ }

/// The files an action is about. One item reads as its name; more read as a count.
pub struct Scope(Vec<Item>);
impl Scope {
    pub fn new(items: Vec<Item>) -> Self;
}

pub struct Confirmation {
    pub title: String,
    pub detail: String,
    pub verb: String,
}

pub enum Plan {
    /// Ask first, then act on `ids` only.
    Ask(Confirmation, Vec<i64>),
    /// Act on `ids` without asking; show `note` (it names what was skipped).
    Act { ids: Vec<i64>, note: Option<String> },
    /// Nothing to do; show the message.
    Nothing(String),
}

pub fn delete(scope: &Scope) -> Plan;
pub fn clear_cache(scope: &Scope) -> Plan;
pub fn upload(scope: &Scope) -> Plan;
pub fn download(scope: &Scope) -> Plan;

pub fn replace(existing: &Item, incoming: &str, move_source: bool) -> Confirmation;
pub fn import_others(count: usize, move_source: bool) -> Confirmation;
pub fn move_category(name: &str, category: &str) -> Confirmation;
pub fn encrypt_legacy(count: i64) -> Confirmation;
/// The label of the duplicate's Trash action, e.g. `Move folder “X” and everything in it to the Trash`.
pub fn trash_label(name: &str, is_folder: bool) -> String;

/// Shows the native alert for `confirmation`, then runs `action`.
/// The go button is always destructive, so Return never confirms and
/// Escape cancels.
pub fn ask(confirmation: Confirmation, action: impl FnOnce() + 'static);
```

- Invariants: 计数只算动作真正处理的文件。`Plan::Ask` 和 `Plan::Act` 里的 `ids` 就是动作要处理的文件，调用方只把这些 ID 交给 core。只有一个文件时，标题写文件名。
- 每个动作的正文必须写明的后果：

| 函数 | 处理的文件 | 正文写明 |
| --- | --- | --- |
| `delete` | 全部 | Local：删除存储文件夹里的文件。Remote：删除百度网盘副本及其全部分片和本地缓存。全部：删除书库记录和阅读位置。External：只删记录，磁盘上的文件保留在原路径。不可撤销。 |
| `clear_cache` | `Remote { cached: true }` | 删除本地缓存，百度网盘副本保留。打开 TXT 会重新下载，其他文件要先 Download。没有可处理的文件时返回 `Nothing`。 |
| `upload` | `Local` | 在本机加密、上传，然后从存储文件夹移除本地文件。有被跳过的远端或外部文件时写明数量。没有可处理的文件时返回 `Nothing`。 |
| `download` | `Remote { cached: false }` | 不确认，返回 `Act`。`note` 写明跳过的已缓存和本地文件数。 |
| `replace` | 已有记录 | 先把 incoming 作为新记录导入，成功后删除已有记录、它的本地缓存和阅读位置。Local 写删除存储文件夹里的文件。Remote 写删除百度网盘副本及其全部分片。External 写那个文件保留在原路径，只删记录。`move_source` 时写明源会从原处移除。 |
| `import_others` | — | `move_source` 时写明这些文件的源会从原处移除。可能重复的文件留待复核。 |
| `move_category` | — | 标题「Move file to new category folder?」。正文写明文件会搬到该分类的文件夹。 |
| `encrypt_legacy` | — | 逐个下载未加密的远端副本，在本机加密后重新上传，然后删除旧的未加密远端副本。 |

Behind the seam: 单数与复数的措辞、跳过计数、每种存储的后果句。

Call site:

```rust
menu_danger("Delete selected files", Icon::Trash, move || {
    with_scope(app, ids(), move |scope| match consequences::delete(&scope) {
        Plan::Ask(c, ids) => consequences::ask(c, move || {
            app.job(remote::file_delete_via_worker(app.db(), ids), |_| {})
        }),
        Plan::Act { .. } | Plan::Nothing(_) => unreachable!("delete always asks"),
    })
})
```

`with_scope`（`ui/selection.rs`，私有）用 `file_list_by_ids` 加载选中行，转成 `Scope` 后回调。

## Data

- Stored: `remote_parts` 的一行在对应远端分片删除成功后，由 `removal::remove_with` 删除。`removal` 是删除文件时 `remote_parts` 和 `files` 行的唯一写入者。`FileCreateResponse` 增加 `source_disposed`，不落库。
- Existing records: none。

## Dependencies

| Dependency | Category | Production adapter | Test adapter |
| --- | --- | --- | --- |
| 系统废纸篓 | true external | `SystemTrash`（`trash` 5） | `FakeTrash` |
| 百度网盘删除 | true external | `BaiduRemoteDelete` | 测试内的假实现，可设定某个对象删除失败 |
| 百度网盘下载 | true external | 已有 `BaiduDownload` | 已有 `Objects`（`download_worker/tests.rs`） |
| SQLite 与文件系统 | local-substitutable | 真实 profile | `Profile`、`tempfile::TempDir` |
| macOS 原生确认框 | true external | `ui/ui/overlay.rs` `ask` | headless `on_dialog`（`crates/biblio-ui/tests/desktop.rs`） |

## Steps

1. 增加 `Trash` 端口、`SystemTrash`、`FakeTrash`、`Library::open_with` 和测试用 `Profile`。`file_delete_source` 改为接收 `app` 并经 `app.trash`，`ui/imports/review.rs` 的调用方同步修改。测试 `duplicate_trash_goes_through_the_trash_port`。After: none. Check: `cargo test --locked -p biblio-core && cargo check --locked -p biblio-ui`
2. 增加 `UndoableMove`，`move_file` 暂时保留。测试 `undoable_move_reverts_when_dropped`、`undoable_move_refuses_an_existing_target`。After: none. Check: `cargo test --locked -p biblio-core`
3. 导入提交：暂存前拒绝包含存储文件夹的源。Move 下文件夹进废纸篓，普通文件提交后移除，失败时写 `warning`。增加 `source_disposed`。两个打包器写入 0 个文件时返回 `NOTHING_TO_PACK`。测试 `import_refuses_a_source_that_contains_the_storage_folder`、`move_import_removes_a_file_source_after_commit`、`move_import_sends_a_folder_source_to_trash_whole`、`copy_import_keeps_file_and_folder_sources`、`trash_failure_keeps_the_source_and_warns`、`folder_with_nothing_to_pack_is_refused`、`folder_with_only_empty_directories_is_refused`。After: 1, 2. Check: `cargo test --locked -p biblio-core`
4. `import_finalize` 改为只移除 `disposed` 中各源到选中根目录之间腾空的目录，永不碰存储文件夹及其祖先。`ui/imports/review.rs` 只传 `source_disposed` 为真的源。测试 `finalize_removes_only_directories_emptied_by_this_import`、`finalize_after_a_trash_failure_leaves_the_source_tree_intact`、`finalize_never_removes_the_storage_folder_or_its_ancestors`。After: 1, 3. Check: `cargo test --locked -p biblio-core && cargo check --locked -p biblio-ui`
5. 增加 `removal` 模块和 `RemoteDelete` 端口，按 `remote_container` 分派远端删除。单个删除、批量删除和 Replace 的旧记录清理都改用它。删除 `delete_on_remote_for_file`。AGENTS.md 的删除规则同步修改。测试 `delete_removes_stored_bytes_cache_and_record`、`delete_of_an_external_file_keeps_its_bytes`、`partial_remote_delete_keeps_the_record_and_the_undeleted_parts`、`split_delete_retry_with_no_parts_left_calls_no_remote_delete`、`replace_removes_the_old_cache`、`replace_of_an_external_record_keeps_its_file`、`replace_cleanup_failure_keeps_both_records_and_warns`。After: 1, 3. Check: `cargo test --locked -p biblio-core`
6. 下载不覆盖：已有缓存的文件不再下载。发布不覆盖已有文件，必要时换新文件名。删除还原已有目标的分支，并按 Replaces 改写两段旧断言。测试 `download_of_a_cached_file_keeps_its_cache`、`download_never_replaces_an_untracked_file`。After: none. Check: `cargo test --locked -p biblio-core`
7. 存储文件夹内的移动先校验再移动：`file_update` 的分类移动经 `UndoableMove`，然后删除 `move_file`。TXT 改名在提交失败时搬回。`category_update` 先校验名称、Schema 和视图配置，目标文件夹已存在时拒绝，所有书库写入放进一个事务，失败时把文件夹搬回。测试 `category_save_with_blank_title_moves_nothing`、`category_rename_with_invalid_view_config_moves_nothing`、`category_rename_refuses_an_existing_folder`。After: 2, 3, 5, 12. Check: `cargo test --locked -p biblio-core`
8. 写入探测改用唯一文件名。测试 `saving_storage_keeps_an_existing_biblio_test_file`。After: 1. Check: `cargo test --locked -p biblio-core`
9. 上传后删除本地文件失败、加密补齐删除旧明文副本失败时，都发 `warning` 终态事件。`ui/app.rs` 的 `remote-*` 处理显示 `warning`，并在 `warning` 时刷新。After: none. Check: `cargo test --locked -p biblio-core && cargo check --locked -p biblio-ui`
10. 增加 `ui/consequences.rs` 及其单元测试。文件页和选择栏的删除、Clear cache、Upload、Download 都走 `Plan`。文件页只在远端文件没有缓存时显示 Download。文件页 Save 在存储文件夹里的本地文件换分类时先确认。批量 Clear cache 遇错继续并报告清除和失败的数量。测试：`consequences` 单元测试 `delete_names_external_files_as_record_only`、`clear_cache_counts_only_cached_files`、`clear_cache_with_nothing_cached_asks_nothing`、`upload_counts_only_local_files_and_names_skipped_remote`、`download_skips_cached_and_local_files`、`move_category_uses_the_v0_10_title`。headless `delete_confirm_names_the_file`、`cached_remote_file_has_no_download_command`、`category_change_asks_before_moving_the_file`、`bulk_clear_cache_continues_past_a_failure_and_counts_both`。After: 5, 6, 7, 9. Check: `cargo test --locked -p biblio-ui`
11. 导入复核和 Settings 的确认框走 `consequences`：Replace 用 `replace`（先用 `file_list_by_ids` 读已有记录）。重复项移到废纸篓不再确认，按钮文字用 `trash_label`。批量导入其余文件用 `import_others`（读 `import_mode`）。导入完成时显示 `FileCreateResponse.warning`。Encrypt legacy 用 `encrypt_legacy`。测试 `replace_names_the_remote_copy_cache_and_reading_position`、`replace_names_an_external_file_as_kept`、`import_others_mentions_moving_sources`、`trash_label_names_a_folder_and_its_contents`、`encrypt_legacy_says_the_unencrypted_copy_is_deleted`。本步骤的提交把 feature doc 设为 `shipped` 并归档本 spec。After: 3, 4, 8, 10. Check: `cargo test --locked --workspace`
12. 重新分析不再改分类：删除 `reanalyze.rs` 的改分类分支和 `delete_move::file_move_category`，修改 Cleanup 中 Missing tags 的说明。After: 5. Check: `cargo test --locked -p biblio-core && cargo check --locked -p biblio-ui`

## Not this

- 上传和加密补齐的 provider 测试端口。两个 `warning` 终态没有自动测试，由 review 对照 `upload_worker.rs` 和 `reencrypt_worker.rs` 的终态分支核对。
- 旧明文远端副本删除失败后的重试。warning 告诉用户哪本书的旧副本还在，再次运行 Encrypt legacy 不会再选中它。
- 批量 worker 操作的批次汇总。它随 feature 9 的进度面板交付。
- 确认框和按钮的外观。它们由共享控件 spec 和各界面 feature 负责。
- Schema 导出、只删记录的操作、并发写入同一路径。
