# Agent notes

Biblio organizes local files into category folders with metadata, tags and authors. This branch ports the v0.10.0 Tauri app to a native Rust application built with NSH, keeping v0.10.0's interactions. Each category has a schema that defines accepted file types, metadata fields and import steps.

## Repo

### Commands

| Purpose | Command |
| --- | --- |
| Run the native app on a disposable profile | `BIBLIO_CONFIG_DIR=$TMPDIR/biblio-dev cargo run --locked` |
| Check before commit | `cargo test --locked --workspace` |
| Test an existing library upgrade | `cargo test --locked -p biblio-core --lib database::tests::opens_populated_tauri_database_and_preserves_migration_history -- --exact` |
| Check all targets | `cargo check --locked --workspace --all-targets` |
| Build a local macOS bundle | `scripts/bundle-macos.sh release` |

### Layout

- `src/main.rs` picks the profile directory and starts the native platform host. The launcher and the headless tests in `crates/biblio-ui/tests/` open the window through `biblio_ui::root`.
- `crates/biblio-ui/src/` owns the NSH 0.7.2 interface. `runtime` runs core calls on a tokio runtime and delivers core events to `listen`. `store` holds the window state and the route. `shell` draws the sidebar and the current page. `pages/` has one module per v0.10.0 route, and `settings/` has the Settings dialog. `model/` holds the logic of v0.10.0's `src/lib` and `fileStore` with no views: schema lookup, filters, view config, schema drafts, search tokens and saved filter presets, and the file cache with `use_view`. `components/` holds what several screens share (pickers, the metadata form, the edit and delete dialogs, `use_file_actions`, the filter editor). `file_list/` is the file grid with its cards and context menu, `transfers/` the upload, download and delete queues with their panels, and `import/` the Add button, drag-and-drop and the import dialog. `ui/` wraps `nsh_base` controls in the v0.10.0 look; pages compose `ui/` instead of restyling controls. Theme tokens are in `resources/theme.json`. Fonts and Lucide icons are in `resources/` and are embedded in the binary.
- `reader/` is the Text Reader. It opens over the whole window while the library stays mounted (hidden) beneath it. `ReaderNav::activate` routes card clicks and the card menu's Open through `commands::text_open::target`. `reader::writes` orders the window's reader store writes, so a load sees every earlier edit; the launcher owns that lane (`root_with_reader_writes`) and drains it after the event loop returns. Headless tests inject fake openers, fonts and scanners through `biblio_ui::root_with`.
- Work started inside a dialog ends when the dialog closes. Start follow-up work that must outlive it (a list reload after a save) under the page's `Owner`.
- `crates/biblio-core/src/` owns the catalog, migrations, import pipelines, remote providers and transfer workers. `Library::open` opens a profile directory and takes a callback that receives the events the workers emit.
- `assets/` holds source artwork. `packaging/` holds the platform resources used to build the app bundle.

### Gotchas

- The launcher opens the installed app's library by default, `~/Library/Application Support/io.augite.biblio/`; `APP_ID` (`io.augite.biblio`) names that profile, the window and the bundle, as in the installed app. Set `BIBLIO_CONFIG_DIR` to use a disposable profile for development. Only one process opens a library at a time (the library lock). Migrations 1–8 are byte-identical to `main`'s (`database::tests::migration_checksums_match_main`); keep them so, and take any later migration from `main` verbatim.
- The port keeps v0.10.0's interactions and look. Read the v0.10.0 React source with `git show v0.10.0:src/<path>` before porting or changing a screen. Prefer `nsh_base` controls; small behavior differences from Radix are acceptable.
- Imports copy or move files into the configured storage folder under their category. Recheck the storage path when a settings dialog closes.
- Uploads go through `upload_worker::wrap_and_upload`, which encrypts each file with `services::container` before sending it. Remote names are opaque and extensionless. The catalog holds the original filenames. The encryption key lives in `app_settings`. Losing the key makes encrypted files unrecoverable.
- Dispatch downloads using `files.remote_container` alone. `bbx1` identifies a single encrypted object even above today's size threshold, `bbx1-split` identifies ordered encrypted parts, and SQL `NULL` identifies a legacy raw object. Use `reencrypt_worker` for legacy backfills.
- Uploads above 10 GiB of plaintext split into independent encrypted objects. Their identifiers live in `remote_parts`. The parent row has a placeholder path and null `remote_fs_id` and `remote_md5`. `download_worker::download_split` appends decrypted parts in order and checks the result against `remote_size`.
- Delete remote files through `remote::delete_on_remote_for_file` so every remote part is removed. The foreign-key cascade removes the corresponding local part rows.
- Baidu slice uploads assume SVIP (32 MiB per slice). Other tiers support 16 or 4 MiB, and a block list is limited to about 2,048 slices. Keep `SLICE_CONCURRENCY = 1` because concurrent slice requests can lose their bodies. Use the 600-second `SLICE_TIMEOUT` for slice requests.

## Principles

### Project status

- **Status:** `release`
- **Breaking changes:** Allowed for long-term better design, but also prefer the smallest compatible change when it does not trap the design.
- **Persist data:** Must migrate. Do not reset.

### Commits

Commit locally as the work goes, one verified step at a time. A step is one logical change that leaves the tree building and its tests passing. Stage only the files of the step. Subject: imperative, under 72 characters. Commits stay local unless the user asks to push.

### Cleanup

Scratch goes outside the repo, under `$TMPDIR`. When a tool must write inside the repo, use `.scratch/`, which is gitignored. Tag each temporary debug line with `[DEBUG-` and a short hex id, and remove them before committing.

### Project rules

- Preserve the checksums of applied SQLite migrations, including the baseline in `schema.sql`. Add the next numbered SQL entry to `get_migrations()` in `crates/biblio-core/src/database/mod.rs`. SQLx applies it when the library opens.
- Understand the problem before changing code. Explore, plan, execute, then validate.
- Ask the user when a requirement is unclear or ambiguous.
