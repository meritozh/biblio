//! The Schemas page: v0.10.0's `routes/schemas.tsx` with
//! `schemas/SchemaEditorForm`. Lists every schema; creates, edits and
//! deletes custom ones; exports a schema as JSON and imports one into the
//! editor.

mod editor_form;

use crate::{
    errors::translate_error,
    model::schema_draft::{
        SchemaDraft, draft_for_template, draft_from_definition, draft_steps_to_inputs,
        draft_to_payload,
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, ActionDialog, BadgeVariant, BtnSize, Icon, Variant},
};
use biblio_core::commands::{
    schema_admin::{save_definition, schema_delete},
    schema_transfer::{schema_export, schema_import_read},
    schemas::SchemaDefinition,
};
use nsh_base::{
    ButtonElement, table, table_body, table_cell, table_head, table_header, table_row, theme,
};
use nsh_core::{
    file_dialog::{FileFilter, OpenDialog, SaveDialog},
    prelude::*,
};

/// `SCHEMA_FILE_FILTER`: exported schema files (both pickers).
fn schema_file_filter() -> FileFilter {
    FileFilter::new("Biblio Schema", ["json"])
}

/// `describeImportError`: the backend's import error codes in words.
pub fn describe_import_error(error: &str) -> String {
    if error.starts_with("IMPORT_READ_FAILED:") {
        return format!("Could not read the file: {error}");
    }
    if error.starts_with("IMPORT_NOT_A_SCHEMA_FILE") {
        return "This file is not a Biblio schema export.".into();
    }
    if error.starts_with("IMPORT_UNSUPPORTED_VERSION:") {
        let version = error.split(':').nth(1).unwrap_or("");
        return format!("This export uses format version {version}, which this app cannot import.");
    }
    format!("Failed to import schema: {}", translate_error(error))
}

/// The alert of a failed save of the schema with `slug`.
pub fn describe_save_error(slug: &str, error: &str) -> String {
    if error == "SCHEMA_ID_EXISTS" {
        format!("A schema with slug \"{slug}\" already exists. Pick a different slug.")
    } else {
        format!("Failed to save schema: {}", translate_error(error))
    }
}

/// The alert of a failed delete of the schema called `name`.
pub fn describe_delete_error(name: &str, error: &str) -> String {
    match error.strip_prefix("SCHEMA_IN_USE:") {
        Some(rest) => {
            let count = rest.split(':').next().unwrap_or("");
            format!(
                "Cannot delete \"{name}\": {count} categor{} still use it. Move those categories to another schema first.",
                if count == "1" { "y" } else { "ies" }
            )
        }
        None => format!("Failed to delete schema: {}", translate_error(error)),
    }
}

/// The page's state (`SchemasPage`'s `useState`s).
#[derive(Clone, Copy)]
struct Page {
    /// The page's owner: the tasks its dialogs start outlive the dialogs.
    owner: Owner,
    app: AppState,
    backend: Backend,
    editor_open: Signal<bool>,
    editing: Signal<Option<SchemaDefinition>>,
    draft: Signal<SchemaDraft>,
    saving: Signal<bool>,
    deleting: Signal<Option<SchemaDefinition>>,
    delete_busy: Signal<bool>,
}

impl Page {
    fn new() -> Self {
        Self {
            owner: Owner::current(),
            app: app(),
            backend: backend(),
            editor_open: signal(false),
            editing: signal(None),
            draft: signal(SchemaDraft::default()),
            saving: signal(false),
            deleting: signal(None),
            delete_busy: signal(false),
        }
    }

    /// Opens the editor on `draft`, editing `editing` (or creating).
    fn open_editor(self, editing: Option<SchemaDefinition>, draft: SchemaDraft) {
        batch(|| {
            self.editing.set(editing);
            self.draft.set(draft);
            self.editor_open.set(true);
        });
    }

    fn close_editor(self) {
        batch(|| {
            self.editor_open.set(false);
            self.draft.set(SchemaDraft::default());
            self.editing.set(None);
        });
    }

    /// `handleStartCreate`.
    fn start_create(self) {
        let draft = self
            .app
            .schemas
            .with_untracked(|s| draft_for_template("novel", s));
        self.open_editor(None, draft);
    }

    /// `handleStartEdit`.
    fn start_edit(self, def: SchemaDefinition) {
        let draft = draft_from_definition(&def);
        self.open_editor(Some(def), draft);
    }

    /// `handleExport`.
    fn export(self, def: SchemaDefinition) {
        let picked = pick_save_path(
            SaveDialog::new()
                .file_name(format!("{}.schema.json", def.schema.id))
                .filter(schema_file_filter()),
        );
        let backend = self.backend;
        self.owner.run(|| {
            spawn(async move {
                let path = match picked.await {
                    Ok(Some(path)) => path,
                    Ok(None) => return,
                    Err(e) => {
                        log::warn!("no save dialog: {e}");
                        return;
                    }
                };
                let shown = path.display().to_string();
                let id = def.schema.id.clone();
                let target = path.to_string_lossy().into_owned();
                match backend
                    .call(move |lib| schema_export(lib, id, target))
                    .await
                {
                    Ok(()) => ui::alert(format!("Exported \"{}\" to {shown}", def.schema.name)),
                    Err(e) => {
                        ui::alert(format!("Failed to export schema: {}", translate_error(&e)))
                    }
                }
            })
        });
    }

    /// `handleImport`.
    fn import(self) {
        let picked = pick_paths(OpenDialog::files().filter(schema_file_filter()));
        let backend = self.backend;
        self.owner.run(|| {
            spawn(async move {
                let path = match picked.await {
                    Ok(Some(paths)) => match paths.into_iter().next() {
                        Some(path) => path,
                        None => return,
                    },
                    Ok(None) => return,
                    Err(e) => {
                        log::warn!("no file dialog: {e}");
                        return;
                    }
                };
                let path = path.to_string_lossy().into_owned();
                match backend.call(move |_| schema_import_read(path)).await {
                    Ok(def) => {
                        let mut draft = draft_from_definition(&def);
                        // Nothing is persisted yet: every imported row is
                        // removable without a data-loss warning.
                        for field in &mut draft.fields {
                            field.is_new = true;
                        }
                        self.open_editor(None, draft);
                    }
                    Err(e) => ui::alert(describe_import_error(&e)),
                }
            })
        });
    }

    /// `handleSave`: the schema and its steps in one transaction, then the
    /// store reloads.
    fn save(self) {
        let draft = self.draft.get_untracked();
        let editing = self.editing.get_untracked();
        self.saving.set(true);
        let payload = draft_to_payload(&draft);
        let steps = draft_steps_to_inputs(&draft);
        let existing = editing.is_some();
        let saved_id = editing.map_or_else(|| draft.id.trim().to_owned(), |e| e.schema.id);
        let id = saved_id.clone();
        let result = self
            .backend
            .call(move |lib| save_definition(lib, id, payload, existing, Some(steps)));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        self.app.load_schemas();
                        self.close_editor();
                    }
                    Err(e) => ui::alert(describe_save_error(&saved_id, &e)),
                }
                self.saving.set(false);
            })
        });
    }

    /// `handleDelete`.
    fn delete(self) {
        let Some(def) = self.deleting.get_untracked() else {
            return;
        };
        self.delete_busy.set(true);
        let id = def.schema.id.clone();
        let result = self.backend.call(move |lib| schema_delete(lib, id));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(()) => {
                        self.app.load_schemas();
                        self.deleting.set(None);
                    }
                    Err(e) => ui::alert(describe_delete_error(&def.schema.name, &e)),
                }
                self.delete_busy.set(false);
            })
        });
    }

    /// `saveDisabled`.
    fn save_disabled(self) -> bool {
        if self.saving.get() {
            return true;
        }
        let creating = self.editing.with(Option::is_none);
        self.draft.with(|d| {
            d.name.trim().is_empty()
                || d.extensions_text.trim().is_empty()
                || (creating && d.id.trim().is_empty())
        })
    }
}

/// The page.
pub fn page() -> AnyElement {
    let page = Page::new();
    let schemas = page.app.schemas;

    view()
        .flex_1()
        .child(ui::page_header(
            Icon::Shapes,
            "Schemas",
            Some(Box::new(move || {
                let n = schemas.with(Vec::len);
                format!("— {n} {}", if n == 1 { "schema" } else { "schemas" }).into()
            })),
            Some(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        ui::button_with(
                            Variant::Outline,
                            BtnSize::Default,
                            Some(Icon::Upload),
                            "Import",
                        )
                        .on_press(move || page.import()),
                    )
                    .child(
                        ui::button_with(
                            Variant::Default,
                            BtnSize::Default,
                            Some(Icon::Plus),
                            "New Schema",
                        )
                        .on_press(move || page.start_create()),
                    )
                    .into_element(),
            ),
        ))
        .child(
            scroll().flex_1().child(
                view()
                    .px_8()
                    .py_6()
                    .child(
                        ui::muted(
                            "A schema defines a resource type: which files it accepts, which \
                             fields its files carry, and which import pipeline runs. Categories \
                             bind to a schema; files inherit it from their category. Built-in \
                             schemas can be edited but not deleted. Export shares a schema as a \
                             JSON file (fields and pipeline steps; prompts fall back to the \
                             template's).",
                        )
                        .text_xs()
                        .mb_4()
                        .max_w(px(672.0)),
                    )
                    .child(schema_table(page)),
            ),
        )
        .child(editor_dialog(page))
        .child(delete_dialog(page))
        .into_element()
}

/// The widths of the table's columns (`None`: a share of the rest).
const COLUMNS: [(&str, Option<f32>); 6] = [
    ("Name", None),
    ("Slug", Some(140.0)),
    ("Pipeline", Some(140.0)),
    ("Extensions", None),
    ("Fields", Some(90.0)),
    ("Actions", Some(130.0)),
];

/// A cell of column `index`: `p-2 align-middle`.
fn sized(cell: View, index: usize) -> View {
    match COLUMNS[index].1 {
        Some(width) => cell.w(px(width)).flex_shrink_0(),
        None => cell.flex_1().min_w(px(0.0)),
    }
}

/// The schemas in a bordered table.
fn schema_table(page: Page) -> impl IntoElement {
    let row_line = || {
        table_row()
            .border_b_1()
            .border_color(move || theme().border)
            .items_center()
    };
    view()
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .overflow_hidden()
        .child(
            table()
                .accessibility_label("Schemas")
                .w_full()
                .child(
                    table_header().child(row_line().children(COLUMNS.iter().enumerate().map(
                        |(i, (title, _))| {
                            table_head().child(
                                sized(view(), i).h_10().px_2().justify_center().child(
                                    text(*title)
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme().muted_foreground),
                                ),
                            )
                        },
                    ))),
                )
                .child(table_body().child(each(
                    page.app.schemas,
                    |d: &SchemaDefinition| d.schema.id.clone(),
                    move |def, _| schema_row(page, def, row_line()),
                ))),
        )
}

/// A ghost `h-8 w-8` icon button named `name`.
fn row_icon_button(glyph: Icon, name: impl Fn() -> String + 'static) -> ButtonElement {
    ui::btn(Variant::Ghost, BtnSize::Icon)
        .size_8()
        .accessibility_label(move || Some(SharedString::from(name())))
        .child(ui::icon(glyph))
}

/// One schema's row.
fn schema_row(
    page: Page,
    def: ReadSignal<SchemaDefinition>,
    row: nsh_base::TableRowElement,
) -> impl IntoElement {
    let cell = |i: usize, content: View| table_cell().child(sized(view(), i).p_2().child(content));
    let name = move || def.with(|d| d.schema.name.clone());
    let is_builtin = move || def.with(|d| d.schema.is_builtin);
    let small_muted =
        |content: Box<dyn Fn() -> SharedString>| ui::muted(move || content()).text_xs();
    row.hover(|s| s.bg(move || theme().muted.opacity(0.5)))
        .child(cell(
            0,
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(move || def.with(|d| SharedString::from(d.schema.name.clone()))).text_sm(),
                )
                .child(when(is_builtin, || {
                    ui::badge(BadgeVariant::Secondary, "Built-in")
                })),
        ))
        .child(cell(
            1,
            view().child(
                ui::mono(move || def.with(|d| SharedString::from(d.schema.id.clone())))
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
            ),
        ))
        .child(cell(
            2,
            view()
                .flex_row()
                .child(ui::badge(BadgeVariant::Gray, move || {
                    def.with(|d| SharedString::from(d.schema.pipeline_template.clone()))
                })),
        ))
        .child(cell(
            3,
            view().child(
                ui::mono(move || {
                    def.with(|d| {
                        SharedString::from(
                            crate::model::category_schema::accepted_extensions(d)
                                .iter()
                                .map(|e| format!(".{e}"))
                                .collect::<Vec<_>>()
                                .join(" "),
                        )
                    })
                })
                .text_xs()
                .text_color(move || theme().muted_foreground),
            ),
        ))
        .child(cell(
            4,
            view().child(small_muted(Box::new(move || {
                def.with(|d| d.fields.len().to_string().into())
            }))),
        ))
        .child(cell(
            5,
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    view()
                        .tooltip(ui::hint(move || {
                            SharedString::from(format!("Export {} as JSON", name()))
                        }))
                        .child(
                            row_icon_button(Icon::Download, move || format!("Export {}", name()))
                                .on_press(move || page.export(def.get_untracked())),
                        ),
                )
                .child(
                    row_icon_button(Icon::Pencil, move || format!("Edit {}", name()))
                        .on_press(move || page.start_edit(def.get_untracked())),
                )
                .child(when(
                    move || !is_builtin(),
                    move || {
                        row_icon_button(Icon::Trash2, move || format!("Delete {}", name()))
                            .text_color(move || theme().destructive)
                            .on_press(move || page.deleting.set(Some(def.get_untracked())))
                    },
                )),
        ))
}

/// The editor dialog: `max-w-2xl max-h-[90vh] overflow-y-auto`.
fn editor_dialog(page: Page) -> impl IntoElement {
    let close = move || {
        if !page.saving.get_untracked() {
            page.close_editor();
        }
    };
    ui::modal(page.editor_open, 672.0, close, move || {
        let editing = page.editing.get_untracked();
        let title: SharedString = match &editing {
            Some(def) => format!("Edit {}", def.schema.name).into(),
            None => "New Schema".into(),
        };
        let is_create = editing.is_none();
        scroll()
            .child(
                view()
                    .p_6()
                    .gap_4()
                    .child(ui::modal_title(title))
                    .child(editor_form::schema_editor_form(
                        page.draft,
                        is_create,
                        page.app.schemas,
                        page.backend,
                    ))
                    .child(
                        ui::modal_footer()
                            .child(
                                ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                                    .disabled(move || page.saving.get())
                                    .on_press(move || page.close_editor()),
                            )
                            .child(
                                ui::button_with(
                                    Variant::Default,
                                    BtnSize::Default,
                                    None,
                                    move || {
                                        SharedString::from(if page.saving.get() {
                                            "Saving…"
                                        } else if is_create {
                                            "Create"
                                        } else {
                                            "Save"
                                        })
                                    },
                                )
                                .disabled(move || page.save_disabled())
                                .on_press(move || page.save()),
                            ),
                    ),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

/// The "Delete schema" confirmation.
fn delete_dialog(page: Page) -> impl IntoElement {
    ui::action_dialog(
        move || page.deleting.with(Option::is_some),
        move || {
            let name = page
                .deleting
                .with_untracked(|d| d.as_ref().map(|d| d.schema.name.clone()))
                .unwrap_or_default();
            ActionDialog {
                title: "Delete schema".into(),
                description: ui::modal_description(format!(
                    "Delete \"{name}\"? Its prompts are deleted too. Categories using it must be \
                     moved to another schema first."
                )),
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if page.delete_busy.get() {
                        "Deleting…"
                    } else {
                        "Delete"
                    }
                    .into()
                }),
                action_disabled: Box::new(move || page.delete_busy.get()),
                destructive: true,
            }
        },
        move || page.delete(),
        move || page.deleting.set(None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_errors_read_as_v0_10_0() {
        assert_eq!(
            describe_import_error("IMPORT_READ_FAILED: gone"),
            "Could not read the file: IMPORT_READ_FAILED: gone"
        );
        assert_eq!(
            describe_import_error("IMPORT_NOT_A_SCHEMA_FILE: x"),
            "This file is not a Biblio schema export."
        );
        assert_eq!(
            describe_import_error("IMPORT_UNSUPPORTED_VERSION:7"),
            "This export uses format version 7, which this app cannot import."
        );
        assert_eq!(
            describe_import_error("boom"),
            "Failed to import schema: boom"
        );
    }

    #[test]
    fn save_and_delete_errors_read_as_v0_10_0() {
        assert_eq!(
            describe_save_error("novel", "SCHEMA_ID_EXISTS"),
            "A schema with slug \"novel\" already exists. Pick a different slug."
        );
        assert_eq!(
            describe_save_error("x", "INVALID_SCHEMA_ID"),
            "Failed to save schema: INVALID_SCHEMA_ID"
        );
        assert_eq!(
            describe_delete_error("Podcast", "SCHEMA_IN_USE:1"),
            "Cannot delete \"Podcast\": 1 category still use it. Move those categories to another schema first."
        );
        assert_eq!(
            describe_delete_error("Podcast", "SCHEMA_IN_USE:3"),
            "Cannot delete \"Podcast\": 3 categories still use it. Move those categories to another schema first."
        );
        assert_eq!(
            describe_delete_error("Podcast", "nope"),
            "Failed to delete schema: nope"
        );
    }
}
