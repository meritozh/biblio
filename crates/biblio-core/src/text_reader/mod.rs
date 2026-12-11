//! Text Reader backend: read a catalog TXT in bounded windows, build its
//! chapter outline, find text, and keep the reader's preferences and
//! per-book state.
//!
//! The reading coordinate is a byte offset in the original file, so a
//! saved position survives reflow, a font change and an encoding change.
//! Nothing here touches the source file except to read it.
//!
//! # Threads and cancellation
//!
//! [`book`] and [`rules`] do synchronous file I/O and decoding. Call them
//! inside `backend().run` or `spawn_blocking`, never on the engine thread.
//! Every call takes a [`CancellationToken`] and checks it between blocks,
//! so cancel the token to stop a scan; aborting the task alone does not.
//! A cancelled call returns [`ReadError::Cancelled`](book::ReadError) (or
//! `ScanError::Read(Cancelled)`); treat it as silent. `TextBook` is
//! `Send + Sync`: share one `Arc<TextBook>` between the viewport, find and
//! outline lanes. Reads are positional, so lanes do not disturb each
//! other. [`store`] is async and runs on the tokio runtime.
//!
//! # Opening a book
//!
//! 1. `commands::text_open::target(&db, id, Entry::Shelf | Entry::DetailOpen)`
//!    routes the press. TXT files (by recorded filename, ASCII
//!    case-insensitive, local or remote) give `OpenTarget::Reader(id)` or
//!    `OpenTarget::ExternalTxt { id, program }` from the global opener
//!    preference. Other files give `Details(id)` from the shelf and
//!    `CategoryFile(id)` from the detail page; open those with
//!    `commands::cache::cache_open` as before.
//! 2. `commands::text_open::readable_copy(&db, id)` returns a
//!    `tokio::sync::watch::Receiver<CopyState>`. Read the current value
//!    first: local files and cached remote files are already
//!    `CopyState::Ready(path)`. Otherwise the receiver joins the one
//!    download for that file (shared with the Downloads panel) and moves
//!    through `Queued`, `Downloading`, then `Ready(path)` or `Failed(msg)`.
//!    `Ready` is sent only after the cache file and its catalog row are
//!    committed. Dropping the receiver leaves the download running; call
//!    `readable_copy` again to retry after `Failed`. Progress also arrives
//!    as the existing `remote-download-progress` events.
//! 3. For `ExternalTxt`, launch the ready path with
//!    `SystemOpener.launch(&path, Some(&program))` (trait
//!    `ExternalOpener`; inject a fake in tests). A missing app is an `Err`.
//! 4. For the reader, load the saved state with
//!    `ReaderStore::new(db).load(Some(id))`, then on a worker thread call
//!    `TextBook::open(File::open(path)?, state.book.encoding, &stop)`.
//!    `None` auto-detects (BOM, UTF-16, UTF-8, then charset-normalizer);
//!    `book.encoding()` is the codec in use and `book.encoding_uncertain()`
//!    asks the UI to suggest a correction. An empty file opens fine.
//!
//! # Reading windows
//!
//! `book.window(ReadFrom, collapse_blanks, &stop) -> Window` returns about
//! 256 KiB of source as `Window { rows, before, after }`:
//!
//! - `ReadFrom::Resume(state.book.checkpoint)` starts at the saved
//!   position, or the start of the book for `None`. A checkpoint from a
//!   changed file or another codec is clamped to a valid paragraph start.
//! - `ReadFrom::Around(TextPoint)` starts at the paragraph holding a point
//!   (an outline anchor, a find hit).
//! - `ReadFrom::After(cursor)` / `ReadFrom::Before(cursor)` extend the list
//!   with `window.after` / `window.before`. `None` means the end / start of
//!   the book. A cursor is valid only for the `TextBook` that made it
//!   (`ReadError::InvalidCursor` otherwise); re-read after reopening.
//!
//! Each `TextRow` is one paragraph or one bounded fragment of a very long
//! line: `start`/`end` are source positions, `text` is the display text
//! without its terminator (`ending`), `continues_from_previous()` /
//! `continues_to_next` join fragments of one paragraph. In a refined
//! window (`collapse_blanks = true`, the "Refine paragraphs" preference)
//! runs of blank or whitespace-only lines become one empty row, fragments
//! that hold only leading indentation are skipped, and `body_start` is the
//! UTF-8 offset in `text` of the paragraph's first visible character.
//! `text` itself is unchanged: render `&text[body_start..]` after the
//! reader's own first-line indent (skip the indent for lines the outline
//! marks as headings). `body_start` is `None` on continuation fragments,
//! empty rows and unrefined windows.
//! `row.point_at(utf8_offset)` and `row.offset_of(point)` map between
//! display offsets and source points, for highlighting and for finding the
//! row under the viewport top.
//!
//! # Positions
//!
//! `ReadingPosition { paragraph, restart }` is a source byte offset:
//! `paragraph` is the start of the logical line, `restart` a decode
//! boundary inside it (equal to `paragraph` for ordinary paragraphs).
//! `TextPoint { restart, utf8_skip }` adds a UTF-8 offset for source units
//! that decode to several scalars. Save the reading position with
//! `book.checkpoint(row.start)` and
//! `store.edit_book(id, BookEdit::Position(checkpoint))`; the checkpoint
//! carries the source stamp and codec so a reopen can trust it.
//! `book.verify(&stop)` reports `ReadError::SourceChanged` if the file
//! changed on disk; reopen the book then.
//!
//! # Find
//!
//! `book.find(needle, &from, Direction::Next | Previous, &stop)` is a
//! case-sensitive literal search across line breaks and windows. It
//! starts after (`Next`) or before (`Previous`) `from`, wraps once, and
//! returns `Some(Hit { start, end })` or `None`. Pass the current hit's
//! `end` (for `Next`) or `start` (for `Previous`) to step through hits,
//! then `ReadFrom::Around(hit.start)` to show it.
//!
//! # Outline and chapter rules
//!
//! - `rules::survey(&book, &state.rules, &stop) -> RuleSurvey` counts every
//!   built-in preset and custom rule in one pass. `cards[0]` is the `auto`
//!   card; each `RuleCard { id, name, stats }` has `stats.chapters` and
//!   `stats.example`, or the rule's own error. `detected` is the preset
//!   that auto detection chose (`None` when nothing matched).
//! - Resolve the rule to apply with `state.effective_rule()`:
//!   `DefaultRule::Auto` means the draft of `survey.detected` from
//!   `rules::builtin_rules()`, `DefaultRule::Fixed(id)` the draft with
//!   that ID in `state.rules`. Compile it with
//!   `ChapterRule::compile(&draft)`, then
//!   `rules::outline(&book, &rule, &stop) -> Contents`. `Contents.entries`
//!   are in source order, each with `kind` (`FrontMatter` "扉页",
//!   `Volume`, `Chapter`), `title`, `anchor` and `words` (non-whitespace
//!   scalars up to the next heading). Show a title with
//!   `entry.title.resolve(&book, &stop)`. `Contents.chapters` counts
//!   chapters only. A book with no headings still reads; its outline is
//!   empty.
//! - The rule editor compiles a `RuleDraft { name, mode, chapter, volume }`
//!   with `ChapterRule::compile` (template mode supports `{序号}` and
//!   `{标题}`) and tests one sample line with `rule.probe(line)`:
//!   `Ok(Some(Heading::Volume | Heading::Chapter))`, `Ok(None)` for no
//!   match, or a `RuleError` naming the failing field. `preset_example(id)`
//!   gives a built-in card's sample title without a book.
//!
//! # Encodings
//!
//! `Encoding` is `Utf8`, `Utf16Le`, `Utf16Be`, `Gbk`, `Gb18030` or `Big5`.
//! Preview a candidate with `book.sample(candidate, &stop)` (the decoded
//! head of the book). To commit, save
//! `store.edit_book(id, BookEdit::Encoding(Some(enc)))` (`None` returns to
//! auto detection), build a new book with `book.with_encoding(Some(enc),
//! &stop)`, and drop every window, cursor, find hit and outline from the
//! old book. Read again from the saved position.
//!
//! # Preferences, rules and book state
//!
//! `ReaderStore::new(db)` writes migration 8's tables.
//!
//! - `load(file) -> ReaderState`: `opener` (`TxtOpener::BuiltIn` or
//!   `External(program)`), `typography` (`family: None` is the system font,
//!   `size` pt, `leading` ratio, `spacing` pt; defaults 18, 1.6, 0),
//!   `collapse_blanks`, `default_rule`, `rules` (the six built-in drafts,
//!   then the custom rules) and `book: Some(BookState { checkpoint,
//!   encoding, rule })` for a requested file, with defaults on first open.
//!   `opener()` reads only the opener.
//! - `preference(Preference::{Opener, Type, ResetType, Collapse,
//!   Default})` writes one global field. `ResetType` restores only the four
//!   typography fields. An empty external program is rejected.
//! - `edit_rule(RuleEdit::Save { id: None | Some(rule_id), draft,
//!   make_default })` compiles, then inserts or updates a custom rule or
//!   overrides one of the six fixed built-in presets (and sets it as default
//!   in the same transaction) and returns its ID. `RuleEdit::Reset(id)`
//!   restores a built-in preset to its factory expression. `"auto"` cannot
//!   be edited, and `RuleEdit::Remove(id)` only deletes custom rules; books
//!   that used a deleted rule inherit the global default again and a deleted
//!   global default becomes `Auto`. Reading positions are kept.
//! - `edit_book(id, BookEdit::{Position, Encoding, Rule})` writes only that
//!   field, so a late position save never overwrites an encoding or rule.
//!   `BookRule::Inherit` follows the global default, `Auto` and
//!   `Fixed(id)` pin the book. Deleting the catalog file deletes its
//!   reader state.
//! - Errors are `StoreError`; its `Display` text is user-facing.
//!   `NoEditableRule` and `MissingSelection` ask the UI to reload.

pub mod book;
pub mod rules;
pub mod store;

/// The token every `book` and `rules` call checks between blocks.
pub use tokio_util::sync::CancellationToken;
