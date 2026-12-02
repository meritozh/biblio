//! The Categories page: v0.10.0's `routes/categories.tsx`. A table of the
//! categories with their schema, folder and view defaults, and the New /
//! Edit Category dialog (name, description, schema, the Library's default
//! view mode, sort and filters, and the "Open with" app).
//!
//! v0.10.0's `CategoryManager.tsx` and `CategoryDetailPage.tsx` were not
//! mounted by any route, so they have no port.

use crate::{
    components::{FilterEditorProps, filter_editor},
    model::{
        SortKey, ViewMode,
        category_schema::{CustomFilterField, all_schemas, coerce_schema_slug, schema_label},
        filters::Condition,
        types::CategoryViewMode,
        view_config::{
            CATEGORY_SORT_OPTIONS, CATEGORY_VIEW_MODE_OPTIONS, CategoryViewConfig,
            ResolvedViewConfig, ViewSort, parse_view_config, serialize_view_config,
            summarize_view_config,
        },
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, BadgeVariant, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::{
    Category, Tag,
    category::{category_create, category_update},
    schemas::SchemaDefinition,
    tag::tag_list,
};
use nsh_base::{
    ButtonElement, input, table, table_body, table_cell, table_head, table_header, table_row, theme,
};
use nsh_core::prelude::*;
use std::rc::Rc;

/// `CategoryFormState`, shared by the New and Edit dialogs.
#[derive(Clone, Debug, PartialEq)]
struct CategoryForm {
    name: String,
    description: String,
    schema_slug: String,
    view_config: CategoryViewConfig,
}

/// `EMPTY_FORM`.
fn empty_form() -> CategoryForm {
    CategoryForm {
        name: String::new(),
        description: String::new(),
        schema_slug: "novel".into(),
        view_config: CategoryViewConfig::default(),
    }
}

/// `resolveViewConfig` over the form's draft: every field filled in, so the
/// form always shows a concrete value.
fn effective(config: &CategoryViewConfig) -> ResolvedViewConfig {
    let defaults = ResolvedViewConfig::default();
    ResolvedViewConfig {
        view_mode: config.view_mode.unwrap_or(defaults.view_mode),
        sort_by: config
            .sort
            .as_ref()
            .map_or(defaults.sort_by, |s| s.by.clone()),
        sort_desc: config.sort.as_ref().map_or(defaults.sort_desc, |s| s.desc),
        conditions: config.conditions.clone().unwrap_or(defaults.conditions),
    }
}

/// `openAppPlaceholder`: the "Open with" hint for this platform.
fn open_app_placeholder() -> &'static str {
    if cfg!(target_os = "macos") {
        "iA Writer"
    } else if cfg!(target_os = "windows") {
        "C:\\Program Files\\AppName\\app.exe"
    } else {
        "app-command"
    }
}

/// The value of a view mode in a select.
fn view_mode_value(mode: ViewMode) -> &'static str {
    mode.as_str()
}

fn view_mode_from(value: &str) -> Option<CategoryViewMode> {
    CATEGORY_VIEW_MODE_OPTIONS
        .iter()
        .map(|(mode, _)| *mode)
        .find(|mode| mode.as_str() == value)
}

/// The filterable custom fields of the schema `slug` (the editor's
/// "Custom field" choices).
fn custom_fields(schemas: &[SchemaDefinition], slug: &str) -> Vec<CustomFilterField> {
    schemas
        .iter()
        .find(|d| d.schema.id == slug)
        .map(|def| {
            def.fields
                .iter()
                .filter(|f| f.semantic.is_none() && f.filterable)
                .map(|f| CustomFilterField {
                    key: f.field_key.clone(),
                    label: f.label.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The page's state.
#[derive(Clone, Copy)]
struct Page {
    /// The page's owner: tasks a dialog starts outlive the dialog.
    owner: Owner,
    app: AppState,
    backend: Backend,
    tags: Signal<Vec<Tag>>,
    editing_id: Signal<Option<i64>>,
    edit_form: Signal<CategoryForm>,
    create_open: Signal<bool>,
    create_form: Signal<CategoryForm>,
    creating: Signal<bool>,
}

impl Page {
    fn new() -> Self {
        Self {
            owner: Owner::current(),
            app: app(),
            backend: backend(),
            tags: signal(Vec::new()),
            editing_id: signal(None),
            edit_form: signal(empty_form()),
            create_open: signal(false),
            create_form: signal(empty_form()),
            creating: signal(false),
        }
    }

    /// The mount effect: reloads the categories and loads the tags the
    /// filter editor offers.
    fn load(self) {
        self.app.load_categories();
        self.backend.run(
            |lib| tag_list(lib, None, None, None, None),
            move |page| {
                self.tags.set(
                    page.tags
                        .into_iter()
                        .map(|t| Tag {
                            id: t.id,
                            name: t.name,
                            color: t.color,
                            created_at: t.created_at,
                        })
                        .collect(),
                )
            },
            |e| log::error!("Failed to load tags: {e}"),
        );
    }

    /// `handleStartCreate`.
    fn start_create(self) {
        batch(|| {
            self.create_form.set(empty_form());
            self.create_open.set(true);
        });
    }

    fn close_create(self) {
        batch(|| {
            self.create_open.set(false);
            self.create_form.set(empty_form());
        });
    }

    /// `handleSaveCreate`.
    fn save_create(self) {
        let form = self.create_form.get_untracked();
        let name = form.name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.creating.set(true);
        let description = Some(form.description.trim().to_owned()).filter(|d| !d.is_empty());
        let view_config = serialize_view_config(&form.view_config);
        let slug = form.schema_slug;
        let result = self
            .backend
            .call(move |lib| category_create(lib, name, description, slug, view_config));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        self.close_create();
                        self.app.load_categories();
                    }
                    Err(e) => {
                        log::error!("Failed to create category: {e}");
                        ui::alert(format!("Failed to create category: {e}"));
                    }
                }
                self.creating.set(false);
            })
        });
    }

    /// `handleStartEdit`.
    fn start_edit(self, category: &Category) {
        let slug = self
            .app
            .schemas
            .with_untracked(|s| coerce_schema_slug(s, Some(&category.schema_slug)));
        batch(|| {
            self.editing_id.set(Some(category.id));
            self.edit_form.set(CategoryForm {
                name: category.name.clone(),
                description: category.description.clone().unwrap_or_default(),
                schema_slug: slug,
                view_config: parse_view_config(category.view_config.as_deref()),
            });
        });
    }

    /// `handleCancelEdit`.
    fn cancel_edit(self) {
        batch(|| {
            self.editing_id.set(None);
            self.edit_form.set(empty_form());
        });
    }

    /// `handleSaveEdit`: no override at all clears the stored blob.
    fn save_edit(self) {
        let Some(id) = self.editing_id.get_untracked() else {
            return;
        };
        let form = self.edit_form.get_untracked();
        let name = form.name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let description = Some(form.description.trim().to_owned()).filter(|d| !d.is_empty());
        let serialized = serialize_view_config(&form.view_config);
        let clear = serialized.is_none();
        let slug = form.schema_slug;
        let result = self.backend.call(move |lib| {
            category_update(
                lib,
                id,
                Some(name),
                None,
                description,
                Some(slug),
                serialized,
                Some(clear),
            )
        });
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        self.cancel_edit();
                        self.app.load_categories();
                    }
                    Err(e) => {
                        log::error!("Failed to update category: {e}");
                        ui::alert(format!("Failed to update category: {e}"));
                    }
                }
            })
        });
    }
}

/// The page.
pub fn page() -> AnyElement {
    let page = Page::new();
    page.load();
    let categories = page.app.categories;

    view()
        .flex_1()
        .child(ui::page_header(
            Icon::FolderOpen,
            "Categories",
            Some(Box::new(move || {
                let n = categories.with(Vec::len);
                format!("— {n} {}", if n == 1 { "category" } else { "categories" }).into()
            })),
            Some(
                ui::button_with(
                    Variant::Default,
                    BtnSize::Default,
                    Some(Icon::Plus),
                    "New Category",
                )
                .on_press(move || page.start_create())
                .into_element(),
            ),
        ))
        .child(
            scroll().flex_1().child(
                view().px_8().py_6().child(
                    when(
                        move || categories.with(Vec::is_empty),
                        move || {
                            ui::empty_state(Icon::FolderOpen, "No categories yet.").child(
                                ui::button_with(
                                    Variant::Outline,
                                    BtnSize::Default,
                                    None,
                                    "New Category",
                                )
                                .on_press(move || page.start_create()),
                            )
                        },
                    )
                    .otherwise(move || category_table(page)),
                ),
            ),
        )
        .child(create_dialog(page))
        .child(edit_dialog(page))
        .into_element()
}

/// The widths of the table's columns (`None`: a share of the rest).
const COLUMNS: [(&str, Option<f32>); 6] = [
    ("Name", None),
    ("Description", None),
    ("Schema", Some(120.0)),
    ("Folder", Some(150.0)),
    ("View defaults", Some(140.0)),
    ("Actions", Some(100.0)),
];

/// A cell of column `index`.
fn sized(cell: View, index: usize) -> View {
    match COLUMNS[index].1 {
        Some(width) => cell.w(px(width)).flex_shrink_0(),
        None => cell.flex_1().min_w(px(0.0)),
    }
}

/// The categories in a bordered table.
fn category_table(page: Page) -> impl IntoElement {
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
                .accessibility_label("Categories")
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
                    page.app.categories,
                    |c: &Category| c.id,
                    move |category, _| category_row(page, category, row_line()),
                ))),
        )
}

/// One category's row.
fn category_row(
    page: Page,
    category: ReadSignal<Category>,
    row: nsh_base::TableRowElement,
) -> impl IntoElement {
    let cell = |i: usize, content: View| table_cell().child(sized(view(), i).p_2().child(content));
    let name = move || category.with(|c| c.name.clone());
    let schemas = page.app.schemas;
    row.hover(|s| s.bg(move || theme().muted.opacity(0.5)))
        .child(cell(
            0,
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(text(name).text_sm())
                .child(when(
                    move || category.with(|c| c.is_default),
                    || ui::badge(BadgeVariant::Secondary, "Default"),
                )),
        ))
        .child(cell(
            1,
            view().child(
                ui::muted(move || {
                    category.with(|c| {
                        SharedString::from(
                            c.description
                                .clone()
                                .filter(|d| !d.is_empty())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                })
                .text_xs(),
            ),
        ))
        .child(cell(
            2,
            view()
                .flex_row()
                .child(ui::badge(BadgeVariant::Gray, move || {
                    let slug = category.with(|c| c.schema_slug.clone());
                    schemas.with(|s| {
                        let coerced = coerce_schema_slug(s, Some(&slug));
                        SharedString::from(schema_label(s, Some(&coerced)))
                    })
                })),
        ))
        .child(cell(
            3,
            view().child(
                ui::mono(move || {
                    category.with(|c| {
                        SharedString::from(
                            c.folder_name
                                .clone()
                                .filter(|f| !f.is_empty())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                })
                .text_xs()
                .text_color(move || theme().muted_foreground),
            ),
        ))
        .child(cell(
            4,
            view().child(
                ui::muted(move || category.with(|c| SharedString::from(summarize_view_config(c))))
                    .text_xs(),
            ),
        ))
        .child(cell(
            5,
            view().flex_row().child(
                ui::btn(Variant::Ghost, BtnSize::Icon)
                    .size_8()
                    .accessibility_label(move || {
                        Some(SharedString::from(format!("Edit {}", name())))
                    })
                    .on_press(move || page.start_edit(&category.get_untracked()))
                    .child(ui::icon(Icon::Pencil)),
            ),
        ))
}

/// A form label: `text-sm font-medium mb-2`.
fn form_label(content: &'static str) -> Text {
    ui::field_label(content).mb_2()
}

/// A section's small label: `text-xs font-medium text-muted-foreground
/// uppercase tracking-wide mb-2`.
fn small_label(content: &'static str) -> Text {
    text(content)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .uppercase()
        .mb_2()
        .text_color(move || theme().muted_foreground)
}

/// A hint under a field: `text-xs text-muted-foreground mt-1.5`.
fn field_hint(content: &'static str) -> Text {
    ui::muted(content).text_xs().mt(px(6.0))
}

/// A text input bound to one string of the form.
fn form_input(
    form: Signal<CategoryForm>,
    label: &'static str,
    placeholder: &'static str,
    get: fn(&CategoryForm) -> String,
    set: fn(&mut CategoryForm, String),
) -> nsh_base::Input {
    ui::field_style(input())
        .label(label)
        .placeholder(placeholder)
        .value(move || form.with(get))
        .on_change(move |next: &str| form.update(|f| set(f, next.to_owned())))
}

/// A section's heading row: `h3` and its hint on the right.
fn section_heading(title: &'static str, hint: &'static str) -> View {
    view()
        .flex_row()
        .items_baseline()
        .justify_between()
        .mb_3()
        .child(text(title).text_sm().font_weight(FontWeight::MEDIUM))
        .child(ui::muted(hint).text_xs())
}

/// `CategoryFormFields`.
fn category_form_fields(page: Page, form: Signal<CategoryForm>) -> impl IntoElement {
    let schemas = page.app.schemas;
    let tags = page.tags;
    let resolved = computed(move || form.with(|f| effective(&f.view_config)));
    let patch = move |f: Box<dyn FnOnce(&mut CategoryViewConfig)>| {
        form.update(|form| f(&mut form.view_config))
    };
    let patch = Rc::new(patch);

    let schema_choices = move || {
        schemas.with(|s| {
            all_schemas(s)
                .iter()
                .map(|d| Choice::new(d.schema.id.clone(), d.schema.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    let view_mode_choices = || {
        CATEGORY_VIEW_MODE_OPTIONS
            .iter()
            .map(|(mode, label)| Choice::new(view_mode_value(*mode), *label))
            .collect::<Vec<_>>()
    };
    let sort_choices = || {
        CATEGORY_SORT_OPTIONS
            .iter()
            .map(|(key, label)| Choice::new(key.as_string(), *label))
            .collect::<Vec<_>>()
    };

    let set_view_mode = patch.clone();
    let set_sort_by = patch.clone();
    let flip_sort = patch.clone();
    let set_conditions = patch.clone();
    let set_open_app = patch;

    view()
        .gap_5()
        .py_4()
        .child(view().child(form_label("Name")).child(form_input(
            form,
            "Name",
            "Category name",
            |f| f.name.clone(),
            |f, v| f.name = v,
        )))
        .child(
            view()
                .child(form_label("Description"))
                .child(form_input(
                    form,
                    "Description",
                    "e.g., Chinese web novels, light novels, manga...",
                    |f| f.description.clone(),
                    |f, v| f.description = v,
                ))
                .child(field_hint(
                    "Helps the LLM pick the right category during import.",
                )),
        )
        .child(
            view()
                .child(form_label("Schema"))
                .child(
                    ui::select_field(
                        schema_choices,
                        move || Some(SharedString::from(form.with(|f| f.schema_slug.clone()))),
                        "",
                    )
                    .accessibility_label("Schema")
                    .on_change(move |next: &Option<SharedString>| {
                        if let Some(next) = next {
                            form.update(|f| f.schema_slug = next.to_string());
                        }
                    }),
                )
                .child(field_hint(
                    "Decides which form fields appear in import / edit dialogs, what the file \
                     card shows, and which prompts the LLM runs.",
                )),
        )
        .child(
            view()
                .pt_2()
                .border_t_1()
                .border_color(move || theme().border)
                .child(section_heading(
                    "View defaults",
                    "Applied when you open this category in Library",
                ))
                .child(when(
                    move || form.with(|f| f.schema_slug == "comic"),
                    move || {
                        let set_view_mode = set_view_mode.clone();
                        view()
                            .mb_4()
                            .child(small_label("Default view mode"))
                            .child(
                                ui::select_field(
                                    view_mode_choices,
                                    move || {
                                        Some(SharedString::from(view_mode_value(
                                            resolved.with(|r| r.view_mode),
                                        )))
                                    },
                                    "",
                                )
                                .accessibility_label("Default view mode")
                                .on_change(
                                    move |next: &Option<SharedString>| {
                                        if let Some(mode) = next.as_deref().and_then(view_mode_from)
                                        {
                                            set_view_mode(Box::new(move |c| {
                                                c.view_mode = Some(mode)
                                            }));
                                        }
                                    },
                                ),
                            )
                            .child(field_hint(
                                "How the file list opens for this category. \"By author\" / \"By \
                                 series\" collapse the grid into collection cards.",
                            ))
                    },
                ))
                .child(
                    view().mb_4().child(small_label("Default sort")).child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::select_field(
                                    sort_choices,
                                    move || {
                                        Some(SharedString::from(
                                            resolved.with(|r| r.sort_by.as_string()),
                                        ))
                                    },
                                    "",
                                )
                                .accessibility_label("Default sort")
                                .flex_1()
                                .on_change(
                                    move |next: &Option<SharedString>| {
                                        let Some(by) = next.as_deref().and_then(SortKey::parse)
                                        else {
                                            return;
                                        };
                                        let desc = resolved.with_untracked(|r| r.sort_desc);
                                        set_sort_by(Box::new(move |c| {
                                            c.sort = Some(ViewSort { by, desc })
                                        }));
                                    },
                                ),
                            )
                            .child(sort_direction_button(resolved, move || {
                                let (by, desc) =
                                    resolved.with_untracked(|r| (r.sort_by.clone(), r.sort_desc));
                                flip_sort(Box::new(move |c| {
                                    c.sort = Some(ViewSort { by, desc: !desc })
                                }));
                            })),
                    ),
                )
                .child(filter_editor(FilterEditorProps {
                    conditions: Rc::new(move || resolved.with(|r| r.conditions.clone())),
                    on_conditions_change: Rc::new(move |next: Vec<Condition>| {
                        set_conditions(Box::new(move |c| {
                            c.conditions = if next.is_empty() { None } else { Some(next) }
                        }))
                    }),
                    tags: Rc::new(move || tags.get()),
                    authors: Rc::new(Vec::new),
                    custom_fields: Rc::new(move || {
                        let slug = form.with(|f| f.schema_slug.clone());
                        schemas.with(|s| custom_fields(s, &slug))
                    }),
                    buffer_until_apply: false,
                    on_close: None,
                })),
        )
        .child(
            view()
                .pt_2()
                .border_t_1()
                .border_color(move || theme().border)
                .child(section_heading(
                    "Open behavior",
                    "Used by the Open action on file cards",
                ))
                .child(small_label("Open with"))
                .child(
                    ui::field_style(input())
                        .label("Open with")
                        .placeholder(open_app_placeholder())
                        .value(move || {
                            form.with(|f| f.view_config.open_app.clone().unwrap_or_default())
                        })
                        .on_change(move |next: &str| {
                            let next = next.to_owned();
                            set_open_app(Box::new(move |c| c.open_app = Some(next)))
                        }),
                )
                .child(field_hint(
                    "Leave empty to use the system default app. Format is platform-specific: \
                     macOS app name or bundle id (\"iA Writer\", \"com.apple.Preview\"); Windows \
                     full path to the .exe; Linux command name in PATH.",
                )),
        )
}

/// The outline `h-9` button that flips the sort direction, titled with
/// the current one.
fn sort_direction_button(
    resolved: Memo<ResolvedViewConfig>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let title = move || {
        SharedString::from(if resolved.with(|r| r.sort_desc) {
            "Descending"
        } else {
            "Ascending"
        })
    };
    let button: ButtonElement = ui::btn(Variant::Outline, BtnSize::Sm)
        .h_9()
        .accessibility_label(move || Some(title()))
        .on_press(on_press)
        .child(dynamic(move || {
            let desc = resolved.with(|r| r.sort_desc);
            untracked(|| {
                ui::icon(if desc { Icon::ArrowDown } else { Icon::ArrowUp }).into_element()
            })
        }));
    view().tooltip(ui::hint(title)).child(button)
}

/// A category dialog: `max-w-lg max-h-[90vh] overflow-y-auto`.
fn form_dialog(
    page: Page,
    open: impl IntoReactive<bool> + 'static,
    title: &'static str,
    form: Signal<CategoryForm>,
    on_close: impl Fn() + Clone + 'static,
    footer: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    let close = on_close.clone();
    ui::modal(open, 512.0, on_close, move || {
        let close = close.clone();
        scroll()
            .child(
                view()
                    .p_6()
                    .gap_4()
                    .child(ui::modal_title(title))
                    .child(category_form_fields(page, form))
                    .child(footer()),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

/// The "New Category" dialog; it stays open while the create runs.
fn create_dialog(page: Page) -> impl IntoElement {
    let close = move || {
        if !page.creating.get_untracked() {
            page.close_create();
        }
    };
    form_dialog(
        page,
        page.create_open,
        "New Category",
        page.create_form,
        close,
        move || {
            ui::modal_footer()
                .child(
                    ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                        .disabled(move || page.creating.get())
                        .on_press(move || page.close_create()),
                )
                .child(
                    ui::button_with(Variant::Default, BtnSize::Default, None, move || {
                        SharedString::from(if page.creating.get() {
                            "Creating…"
                        } else {
                            "Create"
                        })
                    })
                    .disabled(move || {
                        page.creating.get() || page.create_form.with(|f| f.name.trim().is_empty())
                    })
                    .on_press(move || page.save_create()),
                )
                .into_element()
        },
    )
}

/// The "Edit Category" dialog.
fn edit_dialog(page: Page) -> impl IntoElement {
    form_dialog(
        page,
        move || page.editing_id.with(Option::is_some),
        "Edit Category",
        page.edit_form,
        move || page.cancel_edit(),
        move || {
            ui::modal_footer()
                .child(
                    ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                        .on_press(move || page.cancel_edit()),
                )
                .child(
                    ui::button_with(Variant::Default, BtnSize::Default, None, "Save")
                        .disabled(move || page.edit_form.with(|f| f.name.trim().is_empty()))
                        .on_press(move || page.save_edit()),
                )
                .into_element()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_resolves_missing_view_fields_to_defaults() {
        let resolved = effective(&CategoryViewConfig::default());
        assert_eq!(resolved, ResolvedViewConfig::default());
        let resolved = effective(&CategoryViewConfig {
            view_mode: Some(ViewMode::Author),
            sort: Some(ViewSort {
                by: SortKey::Created,
                desc: true,
            }),
            ..CategoryViewConfig::default()
        });
        assert_eq!(resolved.view_mode, ViewMode::Author);
        assert_eq!(resolved.sort_by, SortKey::Created);
        assert!(resolved.sort_desc);
    }

    #[test]
    fn view_modes_round_trip_through_their_select_values() {
        for (mode, _) in CATEGORY_VIEW_MODE_OPTIONS {
            assert_eq!(view_mode_from(view_mode_value(mode)), Some(mode));
        }
        assert_eq!(view_mode_from("grid"), None);
    }
}
