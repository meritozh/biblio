# Agent notes

Biblio organizes local files into category folders with metadata, tags and authors. This branch ports the v0.10.0 Tauri app to a native Rust application built with NSH, keeping v0.10.0's interactions. Each category has a schema that defines accepted file types, metadata fields and import steps.

## Repo

### Commands

| Purpose | Command |
| --- | --- |
| Check before commit | `cargo test --locked --workspace` |
| Test an existing library upgrade | `cargo test --locked -p biblio-core --lib database::tests::opens_populated_tauri_database_and_preserves_migration_history -- --exact` |
| Check all targets | `cargo check --locked --workspace --all-targets` |

### Layout

- `crates/biblio-core/src/` owns the catalog, migrations, import pipelines, remote providers and transfer workers. `Library::open` opens a profile directory and takes a callback that receives the events the workers emit.
- `assets/` holds source artwork. `packaging/` holds the platform resources used to build the app bundle.

### Gotchas

- This branch uses its own profile while the port is in progress. Never open the installed app's library at `~/Library/Application Support/io.augite.biblio/`: it has migrations 7 and 8 from `main` that this branch does not know.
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
