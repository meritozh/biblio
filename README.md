# Biblio

A desktop app for organizing a local library of novels and comics into
category-based folders with searchable metadata, tags, and authors.

Biblio moves imported files into a `{storage_path}/{category}/` layout,
records metadata in a local SQLite database, and can optionally use an
LLM to extract titles, authors, and tags at import time. It also supports
syncing files to and from Baidu Netdisk.

## Features

- **Library** — grid view of files with cover thumbnails, full-text
  search (trigram FTS, works mid-word and on CJK), and a composable
  filter editor (by tag, author, progress, status, storage, name length).
- **Categories defined in code** — `novel` (text), `comic` (archives /
  image folders) and `galgame` each compose their import pipeline, form
  layout, and card layout in `biblio_core::category`. Each category
  remembers its last view.
- **Tags & authors** — paginated, searchable pickers; bulk and per-file
  assignment.
- **LLM-assisted import** (optional) — filename and content analysis via
  any OpenAI-compatible endpoint (e.g. LM Studio, Ollama). Prompts are
  editable in-app per category and step.
- **Comic handling** — reads `.cbz` / `.zip` / `.cbr` / `.rar` and image
  folders, picks a cover from the archive, and can regenerate missing
  covers.
- **Remote storage** (optional) — upload, download, and delete against
  Baidu Netdisk, with files stored under paths relative to a configurable
  root.
- **Cleanup tools** — re-analyze novels missing tags, bulk-assign an
  author to authorless files, and regenerate missing comic covers.

## Tech stack

- **Interface**: Rust on [NSH](https://nsh.dev) 0.7.2 (native AppKit, GTK
  and Win32 views), in `crates/biblio-ui`.
- **Backend**: Rust, sqlx + SQLite, `rig` for LLM calls, in
  `crates/biblio-core`.
- **Tests**: `cargo test`.

## Project structure

```text
nsh.json      app metadata for the nsh CLI (id, version, icon, theme)
src/lib.rs    the app's UI set for nsh run / nsh package
src/main.rs   cargo run launcher
crates/biblio-ui/src/
  pages/      one module per screen (library, tags, authors, prompts, ...)
  settings/   the Settings dialog
  ui/         styled controls over nsh_base
crates/biblio-core/src/
  category.rs the categories and the parts they are composed from
  commands/   catalog operations (files, categories, tags, authors, prompts)
  database/   schema.sql + migrations (mod.rs)
  pipeline/   import pipeline (sampling, decoding, LLM nodes)
  providers/  remote storage (baidu_netdisk) and VNDB
  services/   background workers (import, upload, download, delete)
assets/       source artwork and the app icon
packaging/    the Developer ID entitlements
```

## Development

Prerequisites: Rust (edition 2024) and the [nsh CLI](https://nsh.dev) on the `nsh-*` crates' minor series (0.9.x).

```bash
BIBLIO_CONFIG_DIR=$TMPDIR/biblio-dev cargo run --locked
cargo test --locked --workspace
cargo check --locked --workspace --all-targets
nsh package --target macos        # ad-hoc signed Biblio.app under .nsh/out/
```

## Configuration

Both the LLM and remote storage are optional and configured inside the
app:

- **LLM** — point it at an OpenAI-compatible base URL and model. With LLM
  disabled, import still works; it just skips the metadata extraction
  steps.
- **Baidu Netdisk** — authorize the app to enable remote upload/download.

The library lives in a profile directory that holds `biblio.db` and the
transfer work folder: `BIBLIO_CONFIG_DIR`, or the app's data directory
(`~/Library/Application Support/io.augite.biblio` on macOS).

## Database

The schema is migration-driven through SQLx. `schema.sql` is
the consolidated v1 baseline; evolve the schema by adding a new numbered
entry in `crates/biblio-core/src/database/mod.rs::get_migrations()` rather than
editing `schema.sql` (editing it changes v1's checksum and breaks existing
databases).
