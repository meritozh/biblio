# Shared controls: implement spec

Feature: none

This spec is open until the change lands, and `/go-work` carries it out. Do not edit it while working it; only `to-implement-spec` changes it. Each step is one commit whose message ends with the trailer `Spec-Step: shared-controls#<n>`. The commit that lands the last step moves this file to `docs/spec/archived/<YYYY-MM-DD>-shared-controls.md` with `git mv`, dated that day. Nothing reads an archived spec again.

**Target.** `biblio-ui` has the seven shared controls that `docs/design/DESIGN.md` lists under the component layer: paginated picker, filter editor, metadata form, floating dialog with its restore tab, progress panel stack, in-app confirm dialog, and empty and loading states. Each one behaves like its Biblio v0.10.0 counterpart and looks like `docs/design/shared-controls.md`. No page uses them yet. Features 2 to 15 of `docs/polaris/app-interactions.md` adopt them, and swapping today's native alerts for the in-app confirm is a change to `docs/feature/destructive-actions.md`.

**Signal.** `cargo test --locked -p biblio-ui` runs every test named in the behavior map, through each control's interface in a headless engine, and passes. No screen of the running app changes: `cargo test --locked --workspace` passes with no edit to an existing desktop test.

In this spec, `ui/` means `crates/biblio-ui/src/ui/` and `v0.10.0:` means a path read with `git show v0.10.0:<path>`.

## Behavior map

What must hold, each line read from the v0.10.0 source it names, and the test that proves it.

| Behavior | Owner | Test |
| --- | --- | --- |
| Picker: the query waits 200 ms after the last keystroke; the first page (200 rows) loads on open and on each new query (`v0.10.0:src/components/PaginatedPicker.tsx:56-117`) | `ui/picker.rs` | `picker_waits_for_typing_to_stop_then_loads_the_first_page` |
| Picker: the next page loads when the last loaded row nears view, until the source says there are no more | `ui/picker.rs` | `picker_loads_the_next_page_near_the_end` |
| Picker: a page that answers an older query is dropped, both for the first page and for a later page | `ui/picker.rs` | `picker_drops_a_page_for_an_older_query` |
| Picker: multi mode toggles the pressed ID in the set; single mode sets the one ID | `ui/picker.rs` | `picker_toggles_ids_in_multi_mode`, `picker_sets_one_id_in_single_mode` |
| Picker: with a create source, a query with no case-insensitive exact match shows a pinned "Create “query”" row; pressing it creates, selects, and clears the query; a failure leaves the row enabled (`PaginatedPicker.tsx:135-161`) | `ui/picker.rs` | `picker_creates_an_unmatched_name_and_selects_it`, `picker_keeps_create_after_a_failure` |
| Picker: "empty" words with no query, "no match" words with one | `ui/picker.rs` | `picker_shows_empty_and_no_match_words` |
| Tags and authors feed the picker by name query and page; creating returns the new item | `names.rs` (crate root) | `tag_source_pages_by_name`, `author_source_creates_an_author` |
| Filter editor: rows of field, operator, value, remove; "Add condition" appends Tags / is not empty; "Clear all" shows only with rows; no rows shows "No filters yet" (`v0.10.0:src/components/FilterEditor.tsx:35-265`) | `filters.rs` `conditions_editor` | `editor_adds_and_clears_rows` |
| Filter editor: buffered mode sends nothing until Apply, then sends every row; Cancel sends nothing and restores the incoming rows | `filters.rs` | `buffered_editor_sends_only_on_apply`, `cancel_restores_the_incoming_rows` |
| Filter editor: immediate mode sends the whole list after every edit | `filters.rs` | `immediate_editor_sends_every_edit` |
| Filter editor: a field change keeps the row and resets operator and value; an operator change keeps a compatible value, turns one tag into a set and a set into its first tag, and drops the rest (`v0.10.0:src/lib/filters.ts:136-284`) | `filters.rs` | `field_change_resets_operator_and_value`, `tag_operator_change_converts_the_value` |
| Filter editor: authors and tags are picked by name through the picker; a name not yet known shows as `#<id>` | `filters.rs` | `author_value_is_picked_by_name` |
| Filter editor: "Custom field" is offered only when filterable custom fields are given, and its key is chosen from them | `filters.rs` | `custom_field_needs_filterable_fields` |
| Metadata form: fields render in `order_index` order, only `form_visible` ones; built-ins by `semantic`, custom fields by `field_type` (`v0.10.0:src/components/DynamicMetadataForm.tsx:34-476`) | `metadata_form.rs` | `form_renders_visible_fields_in_schema_order` |
| Metadata form: number and rating use a number input (rating 0 to 5, step 1), date a date picker, enum a select of its options with an empty choice, bool a switch, text an input | `metadata_form.rs` | `each_custom_type_uses_its_control` |
| Metadata form: `validate` turns values into `MetadataInput`s with their data type, and names each field whose value is not a number, an integer rating from 0 to 5, a `YYYY-MM-DD` date, one of the enum's options, or present when required | `metadata_form.rs` | `validate_names_each_bad_field`, `validate_converts_good_values` |
| Metadata form: authors and tags are chips with remove, added through the picker, with create | `metadata_form.rs` | `authors_are_added_and_removed_by_name` |
| Metadata form: the cover intent follows the last of Replace, Remove, or a staged token, and Remove shows only when there is a cover (`DynamicMetadataForm.tsx:259-355`) | `metadata_form.rs` | `cover_intent_follows_the_last_choice` |
| Floating dialog: no backdrop; the page behind stays pressable; Escape and a press outside do not close it; Close does (`v0.10.0:src/components/processing-pipeline/ProcessingPipelineDialog.tsx:83-108`) | `ui/floating.rs` | `floating_dialog_leaves_the_page_usable`, `escape_does_not_close_the_floating_dialog` |
| Floating dialog: Minimize hides it and shows its restore tab; pressing the tab restores it with its content unchanged | `ui/floating.rs` | `minimize_and_restore_keep_the_content` |
| Restore tab: label, done of total, failed count when non-zero, spinner while running (`v0.10.0:src/components/processing-pipeline/ProcessingPipelineParts.tsx:620-667`) | `ui/floating.rs` | `restore_tab_shows_done_total_and_failed` |
| Progress panel: title, rows keyed by file with name and status (Queued, a running phase, Done, Failed with its error, Skipped), a progress bar on a running row with bytes, footer counts (`v0.10.0:src/components/RemoteUploadProgress.tsx:27-293`) | `ui/floating.rs` | `panel_lists_rows_with_status_and_phase` |
| Progress panel: Clear completed removes done, failed and skipped rows and keeps queued and running ones; Dismiss is disabled while any row is queued or running; minimized, it shows done of total and the failed count | `ui/floating.rs` | `clear_completed_keeps_unfinished_rows`, `dismiss_waits_for_unfinished_rows`, `minimized_panel_shows_counts` |
| Corner stack: panels and restore tabs stack upward from the workspace's bottom-right in the order given | `ui/floating.rs` | `corner_stack_keeps_its_order` |
| Confirm dialog: Cancel has focus when it opens, so Return cancels; Escape closes; neither runs the action (`v0.10.0:src/components/ui/alert-dialog.tsx`, Radix focus on Cancel) | `ui/confirm.rs` | `return_cancels_because_cancel_has_focus`, `escape_closes_without_acting` |
| Confirm dialog: the action shows its busy words and disables both buttons while it runs; success closes; failure keeps the dialog open and shows the error (`v0.10.0:src/components/ConfirmDeleteDialog.tsx:13-58`) | `ui/confirm.rs` | `action_shows_busy_then_closes`, `failed_action_keeps_the_dialog_with_its_error` |
| Empty state: line mark, sentence, help, optional action button (`v0.10.0:src/components/EmptyState.tsx`) | `ui/layout.rs` | `empty_state_offers_its_action` |
| Loading state: spinner and caption, "Loading…" by default (`v0.10.0:src/components/LoadingState.tsx`) | `ui/layout.rs` | `loading_state_shows_its_caption` |
| Nothing in the running app changes | — | `cargo test --locked --workspace` with every existing desktop test unchanged |

## Modules

### `ui/testing.rs` (new, test only)

```rust
#[cfg(test)]
/// Starts a headless macOS engine at 1200×800 whose window holds only the
/// element `build` returns, under the Porcelain palette.
pub(crate) fn mount(build: impl Fn() -> AnyElement + Send + Sync + 'static) -> nsh_testing::Headless;
```

It builds the `Root` the way `desktop_root` in `crates/biblio-ui/src/lib.rs` does, with a test component in place of `Desktop`. Every control test below uses it, so no test needs a library profile except the `names.rs` tests.

### `ui/picker.rs` (new)

```rust
pub struct PickItem {
    pub id: i64,
    pub name: String,
    /// A tag's colour, drawn as the row's swatch.
    pub color: Option<String>,
}

pub struct PickPage {
    pub items: Vec<PickItem>,
    /// True when the source has no rows after this page.
    pub last: bool,
}

pub type Fetch = Rc<dyn Fn(String, usize) -> LocalBoxFuture<'static, Result<PickPage, String>>>;
pub type Create = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<PickItem, String>>>;

pub enum Pick {
    One(Signal<Option<i64>>),
    Many(Signal<Vec<i64>>),
}

pub struct Words {
    pub search: &'static str,
    pub empty: &'static str,
    pub no_match: &'static str,
}

/// The body of a picker popover: a search field, the rows, the next page as
/// the list nears its end, and an optional pinned Create row.
/// `fetch(query, offset)` returns up to 200 rows from `offset`.
pub fn picker(fetch: Fetch, pick: Pick, create: Option<Create>, words: Words) -> AnyElement;
```

- Invariants: a page only lands if its query is still the current one. The query is the trimmed text 200 ms after the last keystroke. A created item joins the top of the rows and the pick.
- Errors: a failed first page shows no rows and the empty words; a failed later page keeps the rows. A failed create keeps the Create row enabled. Nothing is logged to the screen; callers own messages.
- Performance: rows are a keyed `virtual_list` (32-point rows, eight shown), so a long tag list renders only what is in view.

Behind the seam: debounce, paging offsets, query generations, exact-match check for Create, and the swatch.

Call site (a later feature's filter value):

```rust
popover(trigger("Author", None, true, true), move || {
    picker(names::authors(db.clone()), Pick::One(author), None, Words {
        search: "Search authors…",
        empty: "No authors yet",
        no_match: "No matching authors",
    })
})
```

### `names.rs` (new, crate root)

```rust
/// Pages tags by name for a picker.
pub fn tags(db: Library) -> picker::Fetch;
/// Pages authors by name for a picker.
pub fn authors(db: Library) -> picker::Fetch;
/// Creates a tag from a picker's query.
pub fn create_tag(db: Library) -> picker::Create;
/// Creates an author from a picker's query.
pub fn create_author(db: Library) -> picker::Create;
```

They call `biblio_core::commands::tag::tag_list` and `author::author_list` with `name_query`, `limit` 200 and `offset`, and set `last` when a page is short. The create adapters call the existing create commands. The filter editor and the metadata form both use them; deleting this module would copy the four adapters into both.

### `filters.rs` `conditions_editor` (changed)

```rust
pub struct CustomField {
    pub key: String,
    pub label: String,
}

pub enum Commit {
    /// Rows stay a draft until Apply sends them all; Cancel sends nothing.
    Buffered {
        apply: Rc<dyn Fn(Vec<FilterCondition>)>,
        cancel: Rc<dyn Fn()>,
    },
    /// Every edit sends the whole list.
    Immediate(Rc<dyn Fn(Vec<FilterCondition>)>),
}

/// The row editor for filter conditions. `names` gives the display names the
/// caller already knows for author and tag IDs in `conditions`.
pub fn conditions_editor(
    db: Library,
    conditions: Vec<FilterCondition>,
    names: BTreeMap<(NameKind, i64), String>,
    custom: Vec<CustomField>,
    commit: Commit,
) -> AnyElement;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameKind { Author, Tag }
```

- Invariants: rows carry an editor-owned key, so an edit never reorders them. The field and operator inventory is the one in `filters.rs` today (`authors`, `tags`, `progress`, `display_name`, `file_status`, `storage_kind`, `local_cache`, `favorite`, `custom`) with the operators and value controls of `v0.10.0:src/lib/filters.ts:10-134`. An incomplete row is sent as it is; `biblio_core` already treats it as no condition.
- Today's single-condition builder, `filters::editor`, and its caller in `catalog.rs` stay as they are. Feature 3 replaces them with `conditions_editor`.

Behind the seam: draft versus incoming rows, operator compatibility, number clamping at zero, the picker popovers, and the `#<id>` fallback.

Call site (feature 3, the Library popover):

```rust
conditions_editor(app.db(), chips.conditions(), chips.names(), schema_filterable, Commit::Buffered {
    apply: Rc::new(move |rows| { chips.replace(rows); open.set(false) }),
    cancel: Rc::new(move || open.set(false)),
})
```

### `metadata_form.rs` (new, crate root)

```rust
pub struct FormValues {
    pub display_name: String,
    pub category_id: Option<i64>,
    pub author_ids: Vec<i64>,
    pub tag_ids: Vec<i64>,
    pub progress: String,
    /// Custom field values by `field_key`, as typed.
    pub custom: BTreeMap<String, String>,
    pub cover: CoverIntent,
}

pub enum CoverIntent {
    Keep,
    Replace { bytes: Vec<u8>, mime: String },
    Staged(String),
    Remove,
}

pub struct FormContext {
    pub db: Library,
    /// The Schema's fields, as `schema_list` returns them.
    pub fields: Vec<SchemaFieldRow>,
    pub categories: Vec<(i64, String)>,
    pub names: BTreeMap<(filters::NameKind, i64), String>,
    /// The file whose stored cover previews under `Keep`, if any.
    pub file_id: Option<i64>,
}

/// The form for a file's metadata in Schema order. It has no Save: the
/// dialog that hosts it reads `values` and calls `validate`.
pub fn metadata_form(values: Signal<FormValues>, context: FormContext) -> AnyElement;

/// The custom values as `MetadataInput`s with their data type, or every
/// field (by key) whose value does not fit its type, with the reason.
pub fn validate(
    fields: &[SchemaFieldRow],
    values: &FormValues,
) -> Result<Vec<MetadataInput>, Vec<(String, String)>>;
```

- Invariants: built-in fields dispatch on `semantic` (`display_name`, `category`, `authors`, `tags`, `progress`, `cover`, `volume`); custom fields on `field_type` (`text`, `number`, `rating`, `date`, `enum`, `bool`). An unknown semantic renders nothing. Enum options come from the field's `options` JSON array of strings.
- Errors: `validate` never panics on user text; each bad field gets one reason a person can act on.
- The category-change move confirm stays with the caller (feature 8), as `docs/feature/destructive-actions.md` places it on Save.

Behind the seam: the type dispatch, string conversion for each data type, the cover precedence, and the author and tag chips with their pickers.

### `ui/floating.rs` (new)

```rust
pub struct Summary {
    pub label: String,
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    pub running: bool,
}

/// A dialog with no backdrop, centered in the workspace. Escape and presses
/// outside do nothing; Close sets `open` false; Minimize sets `minimized`
/// true. Minimized, it draws nothing: its restore tab is `restore_tab`.
pub fn floating_dialog(
    open: Signal<bool>,
    minimized: Signal<bool>,
    heading: impl Fn() -> String + 'static,
    width: f32,
    content: impl Fn() -> AnyElement + 'static,
) -> AnyElement;

/// The 32-point tab that stands for a minimized dialog or panel. A press
/// calls `restore`.
pub fn restore_tab(summary: impl Fn() -> Summary + 'static, restore: impl Fn() + 'static) -> AnyElement;

#[derive(Clone, PartialEq)]
pub enum RowStatus { Queued, Running { phase: Option<String>, progress: Option<f32> }, Done, Failed(String), Skipped }

#[derive(Clone, PartialEq)]
pub struct PanelRow { pub key: i64, pub name: String, pub status: RowStatus }

/// One operation's panel: rows, Clear completed, Minimize, Dismiss.
/// Minimized, it draws its restore tab.
pub fn progress_panel(
    title: &'static str,
    rows: Signal<Vec<PanelRow>>,
    minimized: Signal<bool>,
    shown: Signal<bool>,
) -> AnyElement;

/// Places `children` at the workspace's bottom-right, 16 points in, stacked
/// upward 8 apart in the order given.
pub fn corner_stack(children: Vec<AnyElement>) -> AnyElement;
```

- Invariants: the floating dialog is an ordinary positioned view, not an NSH `Modal`, so focus and presses reach the page behind it. A dialog's content stays mounted while it is minimized, so its state survives. `progress_panel` owns no transfer state: callers write `rows`.
- Accessibility: the dialog is a group labelled with its heading; Minimize, Close, Dismiss and the restore tab are named controls with tooltips.

Behind the seam: positioning against the workspace, the counts, Clear completed, and the disabled Dismiss.

### `ui/confirm.rs` (new)

```rust
pub struct Confirm {
    pub title: String,
    pub detail: String,
    pub verb: String,
    /// The action's words while it runs, e.g. "Deleting…".
    pub busy: String,
}

/// Mounted once at the window root: draws the pending confirm, if any.
pub fn confirm_host() -> AnyElement;

/// Shows `confirm` in the host and runs `action` on the Danger button.
/// The dialog closes when `action` succeeds and stays open with its error
/// when it fails.
pub fn request(
    confirm: Confirm,
    action: impl FnOnce() -> LocalBoxFuture<'static, Result<(), String>> + 'static,
);
```

- Invariants: one confirm at a time; a second `request` while one is open replaces nothing and returns. Cancel has focus when the dialog opens (`ElementRef::focus` after mount), so Return and Space press Cancel. Escape and Cancel close without running the action. While the action runs, both buttons are disabled and Escape does nothing.
- Today's `ui::overlay::ask` and `confirm` stay; nothing calls `request` yet.

Behind the seam: the host's slot, focus on open, the busy state, and the error line.

### `ui/layout.rs` empty and loading states (changed)

```rust
/// The empty state, with an optional Default button for the next action.
pub fn empty_with(heading: &str, help: &str, action: Option<(&str, Rc<dyn Fn()>)>) -> View;
/// A centered spinner beside `caption`, "Loading…" when `None`.
pub fn loading(caption: Option<&str>) -> View;
```

`empty(heading, help)` stays and calls `empty_with(heading, help, None)`.

## Data

- Stored: none.
- Existing records: none.

## Dependencies

| Dependency | Category | Production adapter | Test adapter |
| --- | --- | --- | --- |
| NSH elements and the headless engine | in-process | `nsh_base`, `nsh_core` | `ui::testing::mount` on `nsh_testing::Headless` |
| Tag and author lists | local-substitutable | `names::tags`, `names::authors` over `biblio_core` | a temp `Library` profile in the `names.rs` tests; a fake `Fetch` in the picker and editor tests |

## Steps

1. Add `ui::testing::mount`, `empty_with` and `loading`. Tests `empty_state_offers_its_action`, `loading_state_shows_its_caption`. After: none. Check: `cargo test --locked -p biblio-ui`
2. Add `ui/picker.rs`. Tests: every picker test in the behavior map. After: 1. Check: `cargo test --locked -p biblio-ui`
3. Add `names.rs`. Tests `tag_source_pages_by_name`, `author_source_creates_an_author`. After: 2. Check: `cargo test --locked -p biblio-ui`
4. Add `filters::conditions_editor`, leaving `filters::editor` and its caller unchanged. Tests: every filter editor test in the behavior map. After: 3. Check: `cargo test --locked -p biblio-ui`
5. Add `metadata_form.rs`. Tests: every metadata form test in the behavior map. After: 3. Check: `cargo test --locked -p biblio-ui`
6. Add `ui/floating.rs`. Tests: every floating dialog, restore tab, progress panel and corner stack test in the behavior map. After: 2. Check: `cargo test --locked -p biblio-ui`
7. Add `ui/confirm.rs`. Tests: every confirm test in the behavior map. This step's commit moves this spec to `docs/spec/archived/`. After: 4, 5, 6. Check: `cargo test --locked --workspace`

Steps 1, 2, 6 and 7 each add a line to `ui/mod.rs`, and steps 3 and 5 each add one to `crates/biblio-ui/src/lib.rs`, so their `After` lines chain them. Steps 4, 5 and 6 can run at the same time.

## Not this

- No page adopts a control. Features 2 to 15 do.
- `consequences::ask`, `ui::overlay::ask` and `confirm` keep the native alert. Moving them to `request` and mounting `confirm_host` is a change to `docs/feature/destructive-actions.md`, decided by `feature-iterate` after this lands.
- No core command changes. The pickers use `tag_list`, `author_list` and the create commands as they are.
- The status bar stays where it is; the panel stack does not replace it here.
