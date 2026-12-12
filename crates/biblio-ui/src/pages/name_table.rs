//! What the Tags and Authors routes share: v0.10.0's `TagsManagementPage`
//! and `AuthorsManagementPage` (the two were the same table over a
//! different noun; Tags adds multi-select) and the drill-down into a tag's
//! or an author's files (`FilteredFileList` on the same route).

use crate::{
    components::use_file_actions,
    file_list::{FilteredFileListProps, callback, filtered_file_list, reader, search_bar},
    model::filters::Condition,
    runtime::{Backend, backend},
    ui::{self, ActionDialog, BtnSize, Icon, Variant},
};
use biblio_core::Library;
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{cmp::Ordering, future::Future, pin::Pin, rc::Rc};

/// `PAGE_SIZE`.
const PAGE_SIZE: i64 = 200;
/// `ROW_HEIGHT`.
const ROW_HEIGHT: f32 = 44.0;
/// The width of the Actions column (`120px`).
const ACTIONS_WIDTH: f32 = 120.0;

/// A core call on the service runtime.
pub(super) type CoreFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// `TagWithUsage` / `AuthorWithUsage`, as the table shows them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    pub id: i64,
    pub name: String,
    pub usage_count: i64,
}

/// What the table manages: its copy and its core commands.
#[derive(Clone, Copy)]
pub(super) struct Kind {
    pub title: &'static str,
    /// The noun in the tally and the alerts (`tag`).
    pub one: &'static str,
    pub many: &'static str,
    pub icon: Icon,
    /// `Add Tag`.
    pub add_label: &'static str,
    /// `Create Tag`.
    pub create_title: &'static str,
    /// `Tag name`.
    pub placeholder: &'static str,
    /// `No tags yet.`
    pub empty_message: &'static str,
    /// `Search tags…`, the header search field's placeholder.
    pub search_placeholder: &'static str,
    /// `Search tags`, the header search field's accessible name.
    pub search_label: &'static str,
    /// `Delete Tag`.
    pub delete_title: &'static str,
    /// The delete confirmation's description for a name.
    pub delete_description: fn(&str) -> String,
    /// Tags offer the multi-select "Filter Library" flow.
    pub selectable: bool,
    /// One page with usage counts: `(limit, offset, name_query)`.
    pub list: fn(Library, i64, i64, Option<String>) -> CoreFuture<Vec<Row>>,
    /// The total, narrowed by `name_query`.
    pub count: fn(Library, Option<String>) -> CoreFuture<i64>,
    /// Creates one and answers its id.
    pub create: fn(Library, String) -> CoreFuture<i64>,
    pub rename: fn(Library, i64, String) -> CoreFuture<()>,
    pub delete: fn(Library, i64) -> CoreFuture<()>,
}

/// Where a row click (or Apply) takes the route: v0.10.0's search params
/// `?tag=N` / `?author=N` and `?tags=[..]`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Open {
    One(i64),
    Many(Vec<i64>),
}

/// `a.localeCompare(b)`, close enough for placing a new row: letters
/// compare without case, then lower case first.
fn locale_compare(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// `handleCreate`'s local diff: `created` before the first row whose name
/// sorts after it, else at the end.
fn insert_sorted(rows: &mut Vec<Row>, created: Row) {
    let at = rows
        .iter()
        .position(|r| locale_compare(&r.name, &created.name) == Ordering::Greater)
        .unwrap_or(rows.len());
    rows.insert(at, created);
}

/// `handleLoadMore`'s dedup: the rows of `page` not already in `rows`.
fn append_new(rows: &mut Vec<Row>, page: Vec<Row>) {
    for row in page {
        if !rows.iter().any(|r| r.id == row.id) {
            rows.push(row);
        }
    }
}

/// The empty state's message: v0.10.1's `No tags match "q".` while a
/// query is active, else the page's `No tags yet.`
fn empty_message(kind: &Kind, query: &str) -> String {
    if query.is_empty() {
        kind.empty_message.to_owned()
    } else {
        format!("No {} match \"{query}\".", kind.many)
    }
}

/// The header tally: `…` while loading, `N of M` while pages remain.
fn tally(loading: bool, loaded: usize, total: i64) -> String {
    if loading {
        "…".into()
    } else if (loaded as i64) < total {
        format!("{loaded} of {total}")
    } else {
        total.to_string()
    }
}

/// The management page's state (its `useState`s).
#[derive(Clone, Copy)]
struct Table {
    kind: Kind,
    /// The page's owner: tasks a dialog starts outlive the dialog.
    owner: Owner,
    backend: Backend,
    open: Signal<Option<Open>>,
    rows: Signal<Vec<Row>>,
    total: Signal<i64>,
    fetched_offset: Signal<i64>,
    loading: Signal<bool>,
    loading_more: Signal<bool>,
    create_open: Signal<bool>,
    new_name: Signal<String>,
    saving: Signal<bool>,
    editing_id: Signal<Option<i64>>,
    edit_name: Signal<String>,
    deleting: Signal<Option<Row>>,
    delete_busy: Signal<bool>,
    selection_mode: Signal<bool>,
    /// The picked ids, in the order they were picked.
    selected: Signal<Vec<i64>>,
    /// The search field's live text.
    search_input: Signal<String>,
    /// The committed, trimmed name search (`""` for none).
    name_query: Signal<String>,
}

impl Table {
    fn new(kind: Kind, open: Signal<Option<Open>>) -> Self {
        Self {
            kind,
            owner: Owner::current(),
            backend: backend(),
            open,
            rows: signal(Vec::new()),
            total: signal(0),
            fetched_offset: signal(0),
            loading: signal(true),
            loading_more: signal(false),
            create_open: signal(false),
            new_name: signal(String::new()),
            saving: signal(false),
            editing_id: signal(None),
            edit_name: signal(String::new()),
            deleting: signal(None),
            delete_busy: signal(false),
            selection_mode: signal(false),
            selected: signal(Vec::new()),
            search_input: signal(String::new()),
            name_query: signal(String::new()),
        }
    }

    /// Runs `task` under the page's owner.
    fn spawn(self, task: impl Future<Output = ()> + 'static) {
        self.owner.run(|| spawn(task));
    }

    /// The committed query as the core takes it: `None` for no search.
    fn query(self) -> Option<String> {
        Some(self.name_query.get_untracked()).filter(|q| !q.is_empty())
    }

    /// `reload`: the first page and the count for the committed query, on
    /// mount and when the query changes. Mutations patch the rows in place
    /// instead, unless a query is active.
    fn reload(self) {
        let kind = self.kind;
        let query = self.query();
        self.loading.set(true);
        let list_query = query.clone();
        let page = self
            .backend
            .call(move |lib| (kind.list)(lib, PAGE_SIZE, 0, list_query));
        let count_query = query.clone();
        let count = self.backend.call(move |lib| (kind.count)(lib, count_query));
        self.spawn(async move {
            let (page, count) = match (page.await, count.await) {
                (Ok(page), Ok(count)) => (page, count),
                (Err(e), _) | (_, Err(e)) => {
                    log::error!("Failed to load {}: {e}", kind.many);
                    return;
                }
            };
            // A later search started its own reload; this answer is stale.
            if self.query() != query {
                return;
            }
            batch(|| {
                self.fetched_offset.set(page.len() as i64);
                self.rows.set(page);
                self.total.set(count);
                self.loading.set(false);
            });
        });
    }

    /// `onSearch`: commits the trimmed text and refetches from offset 0
    /// when it differs from the committed query.
    fn search(self, text: String) {
        let trimmed = text.trim().to_owned();
        if self.name_query.get_untracked() == trimmed {
            return;
        }
        self.name_query.set(trimmed);
        self.reload();
    }

    /// `handleLoadMore`.
    fn load_more(self) {
        let offset = self.fetched_offset.get_untracked();
        if self.loading_more.get_untracked() || offset >= self.total.get_untracked() {
            return;
        }
        self.loading_more.set(true);
        let kind = self.kind;
        let query = self.query();
        let page_query = query.clone();
        let page = self
            .backend
            .call(move |lib| (kind.list)(lib, PAGE_SIZE, offset, page_query));
        self.spawn(async move {
            match page.await {
                // A search reset the list while this page was in flight.
                Ok(_) if self.query() != query => {}
                Ok(page) => {
                    let fetched = page.len() as i64;
                    batch(|| {
                        self.rows.update(|rows| append_new(rows, page));
                        self.fetched_offset.update(|o| *o += fetched);
                    });
                }
                Err(e) => log::error!("Failed to load more {}: {e}", kind.many),
            }
            self.loading_more.set(false);
        });
    }

    /// `handleCreate`.
    fn create(self) {
        let trimmed = self.new_name.get_untracked().trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.saving.set(true);
        let kind = self.kind;
        let name = trimmed.clone();
        let result = self.backend.call(move |lib| (kind.create)(lib, name));
        self.spawn(async move {
            match result.await {
                // A local diff can't tell whether the new row matches the
                // active search: refetch instead.
                Ok(_) if self.query().is_some() => {
                    batch(|| {
                        self.create_open.set(false);
                        self.new_name.set(String::new());
                    });
                    self.reload();
                }
                Ok(id) => batch(|| {
                    self.create_open.set(false);
                    self.new_name.set(String::new());
                    let created = Row {
                        id,
                        name: trimmed,
                        usage_count: 0,
                    };
                    self.rows.update(|rows| insert_sorted(rows, created));
                    self.total.update(|t| *t += 1);
                }),
                Err(e) => {
                    log::error!("Failed to create {}: {e}", kind.one);
                    ui::alert(format!("Failed to create {}: {e}", kind.one));
                }
            }
            self.saving.set(false);
        });
    }

    /// `handleStartEdit`.
    fn start_edit(self, row: &Row) {
        batch(|| {
            self.editing_id.set(Some(row.id));
            self.edit_name.set(row.name.clone());
        });
    }

    /// `handleCancelEdit`.
    fn cancel_edit(self) {
        batch(|| {
            self.editing_id.set(None);
            self.edit_name.set(String::new());
        });
    }

    /// `handleSaveEdit`: patches the name in place, without re-sorting, or
    /// refetches while a search is active.
    fn save_edit(self) {
        let trimmed = self.edit_name.get_untracked().trim().to_owned();
        let Some(id) = self.editing_id.get_untracked() else {
            return;
        };
        if trimmed.is_empty() {
            return;
        }
        let kind = self.kind;
        let name = trimmed.clone();
        let result = self.backend.call(move |lib| (kind.rename)(lib, id, name));
        self.spawn(async move {
            match result.await {
                Ok(()) if self.query().is_some() => {
                    self.cancel_edit();
                    self.reload();
                }
                Ok(()) => batch(|| {
                    self.cancel_edit();
                    self.rows.update(|rows| {
                        if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
                            row.name = trimmed;
                        }
                    });
                }),
                Err(e) => {
                    log::error!("Failed to update {}: {e}", kind.one);
                    ui::alert(format!("Failed to update {}: {e}", kind.one));
                }
            }
        });
    }

    /// `handleConfirmDelete`: drops the row and decrements the tally.
    fn confirm_delete(self) {
        let Some(row) = self.deleting.get_untracked() else {
            return;
        };
        self.delete_busy.set(true);
        let kind = self.kind;
        let id = row.id;
        let result = self.backend.call(move |lib| (kind.delete)(lib, id));
        self.spawn(async move {
            match result.await {
                Ok(()) => batch(|| {
                    self.deleting.set(None);
                    self.selected.update(|s| s.retain(|other| *other != id));
                    self.rows.update(|rows| rows.retain(|r| r.id != id));
                    self.total.update(|t| *t = (*t - 1).max(0));
                }),
                Err(e) => {
                    log::error!("Failed to delete {}: {e}", kind.one);
                    ui::alert(format!("Failed to delete {}: {e}", kind.one));
                }
            }
            self.delete_busy.set(false);
        });
    }

    /// `handleRowClick`: toggles the row in selection mode, else opens it.
    fn row_click(self, id: i64) {
        if self.selection_mode.get_untracked() {
            self.selected.update(|s| {
                if let Some(at) = s.iter().position(|other| *other == id) {
                    s.remove(at);
                } else {
                    s.push(id);
                }
            });
            return;
        }
        self.open.set(Some(Open::One(id)));
    }

    /// `handleApplySelection`.
    fn apply_selection(self) {
        let ids = self.selected.get_untracked();
        if ids.is_empty() {
            return;
        }
        self.open.set(Some(Open::Many(ids)));
    }

    /// `toggleSelectionMode`: leaving it clears the selection.
    fn toggle_selection_mode(self) {
        batch(|| {
            if self.selection_mode.get_untracked() {
                self.selected.set(Vec::new());
            }
            self.selection_mode.update(|on| *on = !*on);
        });
    }
}

/// The management table of `kind`; a row click or Apply sets `open`.
pub(super) fn management(kind: Kind, open: Signal<Option<Open>>) -> AnyElement {
    let table = Table::new(kind, open);
    table.reload();

    let subtitle = move || -> SharedString {
        let total = table.total.get();
        let loaded = table.rows.with(Vec::len);
        format!(
            "— {} {}",
            tally(table.loading.get(), loaded, total),
            if total == 1 { kind.one } else { kind.many }
        )
        .into()
    };

    #[derive(Clone, Copy, PartialEq)]
    enum Body {
        Loading,
        Empty,
        NoMatches,
        Rows,
    }
    let body = computed(move || {
        if table.loading.get() {
            Body::Loading
        } else if !table.rows.with(Vec::is_empty) {
            Body::Rows
        } else if table.name_query.with(String::is_empty) {
            Body::Empty
        } else {
            Body::NoMatches
        }
    });

    view()
        .flex_1()
        .child(ui::page_header(
            kind.icon,
            kind.title,
            Some(Box::new(subtitle)),
            Some(header_actions(table)),
        ))
        .child(
            view()
                .flex_1()
                .overflow_hidden()
                .px_8()
                .py_6()
                .child(dynamic(move || {
                    let shape = body.get();
                    untracked(|| match shape {
                        Body::Loading => ui::loading_state().into_element(),
                        Body::NoMatches => ui::empty_state(
                            Icon::Search,
                            empty_message(&kind, &table.name_query.get_untracked()),
                        )
                        .into_element(),
                        Body::Empty => ui::empty_state(kind.icon, kind.empty_message)
                            .child(
                                ui::button_with(
                                    Variant::Outline,
                                    BtnSize::Default,
                                    None,
                                    kind.add_label,
                                )
                                .on_press(move || table.create_open.set(true)),
                            )
                            .into_element(),
                        Body::Rows => rows_table(table).into_element(),
                    })
                })),
        )
        .child(create_dialog(table))
        .child(delete_dialog(table))
        .into_element()
}

/// The search field, Select / Filter Library (N) for tags, then Add.
fn header_actions(table: Table) -> AnyElement {
    let kind = table.kind;
    let selection_mode = table.selection_mode;
    let selected = table.selected;
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().w_56().child(search_bar(
            table.search_input,
            Rc::new(move |text: String| table.search(text)),
            kind.search_placeholder,
            kind.search_label,
        )))
        .child(kind.selectable.then(|| {
            dynamic(move || {
                let on = selection_mode.get();
                untracked(|| {
                    let variant = if on {
                        Variant::Default
                    } else {
                        Variant::Outline
                    };
                    ui::button_with(
                        variant,
                        BtnSize::Default,
                        None,
                        if on { "Done" } else { "Select" },
                    )
                    .on_press(move || table.toggle_selection_mode())
                    .into_element()
                })
            })
        }))
        .child(kind.selectable.then(|| {
            when(selection_mode, move || {
                ui::btn(Variant::Default, BtnSize::Default)
                    .disabled(move || selected.with(Vec::is_empty))
                    .on_press(move || table.apply_selection())
                    .child(ui::icon_sized(Icon::Filter, 14.0))
                    .child(ui::btn_label(
                        move || format!("Filter Library ({})", selected.with(Vec::len)),
                        BtnSize::Default,
                    ))
            })
        }))
        .child(
            ui::button_with(
                Variant::Default,
                BtnSize::Default,
                Some(Icon::Plus),
                kind.add_label,
            )
            .on_press(move || table.create_open.set(true)),
        )
        .into_element()
}

/// `rounded-md border h-full flex flex-col`: the column header over the
/// virtualized rows.
fn rows_table(table: Table) -> View {
    let rows = table.rows;
    let loading_more = table.loading_more;
    let selection_mode = table.selection_mode;
    view()
        .h_full()
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .overflow_hidden()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted.opacity(0.3))
                .text_color(move || theme().muted_foreground)
                .child(when(selection_mode, || view().w_4()))
                .child(column_title("Name").flex_1())
                .child(column_title("Actions").w(px(ACTIONS_WIDTH))),
        )
        .child(
            list(move || rows.with(Vec::len), move |at| row_cell(table, at))
                .keys(move || rows.with(|all| all.iter().map(|r| r.id).collect::<Vec<_>>()))
                .estimated_item_size(px(ROW_HEIGHT))
                .on_load_more(move || table.load_more())
                .footer(when(loading_more, || {
                    view().items_center().justify_center().py_3().child(
                        text("Loading more…")
                            .text_xs()
                            .text_color(move || theme().muted_foreground),
                    )
                }))
                .flex_1(),
        )
}

/// A column title: `text-xs font-medium uppercase tracking-wide`.
fn column_title(title: &'static str) -> Text {
    text(title)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .uppercase()
}

/// A ghost `h-8 w-8` icon button named `name`.
fn row_icon(glyph: Icon, name: impl Fn() -> String + 'static) -> nsh_base::ButtonElement {
    ui::btn(Variant::Ghost, BtnSize::Icon)
        .size_8()
        .accessibility_label(move || Some(SharedString::from(name())))
        .child(ui::icon(glyph))
}

/// One recycled cell of the list; it follows the row at its position.
fn row_cell(table: Table, at: Position) -> impl IntoElement {
    let rows = table.rows;
    let row = computed(move || rows.with(|r| r.get(at.index()).cloned()));
    let id = move || row.with(|r| r.as_ref().map_or(-1, |r| r.id));
    let name = move || row.with(|r| r.as_ref().map(|r| r.name.clone()).unwrap_or_default());
    let usage = move || row.with(|r| r.as_ref().map_or(0, |r| r.usage_count));
    let editing = move || table.editing_id.get() == Some(id());
    let checked = move || table.selected.with(|s| s.contains(&id()));

    view()
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(move || theme().border)
        .bg(move || {
            if checked() {
                theme().primary.opacity(0.05)
            } else {
                theme().background.opacity(0.0)
            }
        })
        .hover(|s| s.bg(move || theme().muted.opacity(0.3)))
        .child(when(table.selection_mode, move || {
            ui::check_box(checked)
                .accessibility_label(move || Some(SharedString::from(format!("Select {}", name()))))
                .on_change(move |_: &bool| table.row_click(id()))
        }))
        .child(
            view().flex_1().min_w(px(0.0)).child(
                when(editing, move || {
                    ui::text_field(table.edit_name)
                        .h_8()
                        .auto_focus(true)
                        .label("Name")
                })
                .otherwise(move || {
                    nsh_base::button()
                        .flex_row()
                        .items_baseline()
                        .self_start()
                        .text_color(move || theme().foreground)
                        .hover(|s| s.text_color(move || theme().primary).underline())
                        .accessibility_label(move || {
                            Some(SharedString::from(format!("Filter Library by {}", name())))
                        })
                        .on_press(move || table.row_click(id()))
                        .child(text(name).text_sm().number_of_lines(1))
                        .child(when(
                            move || usage() > 0,
                            move || {
                                text(move || format!("— {}", usage()))
                                    .ml_2()
                                    .text_xs()
                                    .text_color(move || theme().muted_foreground)
                            },
                        ))
                }),
            ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w(px(ACTIONS_WIDTH))
                .flex_shrink_0()
                .child(
                    when(editing, move || {
                        view()
                            .flex_row()
                            .gap_1()
                            .child(
                                ui::button_with(Variant::Default, BtnSize::Sm, None, "Save")
                                    .on_press(move || table.save_edit()),
                            )
                            .child(
                                ui::button_with(Variant::Ghost, BtnSize::Sm, None, "Cancel")
                                    .on_press(move || table.cancel_edit()),
                            )
                    })
                    .otherwise(move || {
                        view()
                            .flex_row()
                            .gap_1()
                            .child(
                                row_icon(Icon::Pencil, move || format!("Edit {}", name()))
                                    .on_press(move || {
                                        if let Some(row) = row.get_untracked() {
                                            table.start_edit(&row);
                                        }
                                    }),
                            )
                            .child(
                                row_icon(Icon::Trash2, move || format!("Delete {}", name()))
                                    .text_color(move || theme().destructive)
                                    .on_press(move || {
                                        if let Some(row) = row.get_untracked() {
                                            table.deleting.set(Some(row));
                                        }
                                    }),
                            )
                    }),
                ),
        )
}

/// The "Create Tag" dialog.
fn create_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    let close = move || table.create_open.set(false);
    let blank = move || table.new_name.with(|n| n.trim().is_empty());
    ui::modal(table.create_open, 512.0, close, move || {
        view()
            .p_6()
            .gap_4()
            .child(ui::modal_title(kind.create_title))
            .child(
                view().gap_2().py_4().child(ui::field_label("Name")).child(
                    ui::text_field(table.new_name)
                        .placeholder(kind.placeholder)
                        .label("Name")
                        .auto_focus(true)
                        .on_submit(move |_: &str| {
                            if !blank() {
                                table.create();
                            }
                        }),
                ),
            )
            .child(
                ui::modal_footer()
                    .child(
                        ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                            .on_press(close),
                    )
                    .child(
                        ui::button_with(Variant::Default, BtnSize::Default, None, move || {
                            SharedString::from(if table.saving.get() {
                                "Creating..."
                            } else {
                                "Create"
                            })
                        })
                        .disabled(move || table.saving.get() || blank())
                        .on_press(move || table.create()),
                    ),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

/// The "Delete Tag" confirmation.
fn delete_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    ui::action_dialog(
        move || table.deleting.with(Option::is_some),
        move || {
            let name = table
                .deleting
                .with_untracked(|d| d.as_ref().map(|d| d.name.clone()))
                .unwrap_or_default();
            ActionDialog {
                title: kind.delete_title.into(),
                description: ui::modal_description((kind.delete_description)(&name)),
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if table.delete_busy.get() {
                        "Deleting..."
                    } else {
                        "Delete"
                    }
                    .into()
                }),
                action_disabled: Box::new(move || table.delete_busy.get()),
                destructive: true,
            }
        },
        move || table.confirm_delete(),
        move || table.deleting.set(None),
    )
}

/// `FilteredFileList` scoped by `conditions`, with the edit and delete
/// dialogs of `useFileActions`; the back chip clears `open`.
pub(super) fn drill_down(
    back_label: &'static str,
    conditions: Vec<Condition>,
    view_key: String,
    open: Signal<Option<Open>>,
) -> AnyElement {
    let actions = use_file_actions();
    view()
        .flex_1()
        .child(filtered_file_list(FilteredFileListProps {
            title: None,
            back_label: back_label.into(),
            on_back: Rc::new(move || open.set(None)),
            seeded_conditions: reader(move || conditions.clone()),
            view_key: reader(move || view_key.clone()),
            tags: reader(move || actions.tags.get()),
            authors: reader(move || actions.authors.get()),
            on_file_edit: callback(move |file| actions.edit_file(file)),
            on_file_delete: callback(move |file| actions.delete_file(file)),
        }))
        .child(actions.dialogs())
        .into_element()
}

/// The route's body: the drill-down while `open` holds, else the table.
pub(super) fn route(
    kind: Kind,
    back_label: &'static str,
    drill: fn(&Open) -> (Vec<Condition>, String),
) -> AnyElement {
    let open = signal(None::<Open>);
    view()
        .flex_1()
        .child(dynamic(move || {
            // The shape follows whether a target is open; a target only
            // changes through the table, after the back chip.
            open.with(Option::is_some);
            untracked(|| match open.get() {
                Some(target) => {
                    let (conditions, key) = drill(&target);
                    drill_down(back_label, conditions, key, open)
                }
                None => management(kind, open),
            })
        }))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, name: &str) -> Row {
        Row {
            id,
            name: name.into(),
            usage_count: 0,
        }
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn a_created_row_lands_in_alphabetical_place() {
        let mut rows = vec![row(1, "alpha"), row(2, "Charlie"), row(3, "echo")];
        insert_sorted(&mut rows, row(4, "bravo"));
        insert_sorted(&mut rows, row(5, "Delta"));
        insert_sorted(&mut rows, row(6, "zulu"));
        insert_sorted(&mut rows, row(7, "Alpha"));
        assert_eq!(
            names(&rows),
            [
                "alpha", "Alpha", "bravo", "Charlie", "Delta", "echo", "zulu"
            ]
        );
    }

    #[test]
    fn more_rows_skip_ids_already_loaded() {
        let mut rows = vec![row(1, "a"), row(2, "b")];
        append_new(&mut rows, vec![row(2, "b"), row(3, "c")]);
        assert_eq!(names(&rows), ["a", "b", "c"]);
    }

    #[test]
    fn the_empty_state_tells_no_matches_from_none_yet() {
        let kind = Kind {
            title: "Tags",
            one: "tag",
            many: "tags",
            icon: Icon::Tag,
            add_label: "",
            create_title: "",
            placeholder: "",
            empty_message: "No tags yet.",
            search_placeholder: "",
            search_label: "",
            delete_title: "",
            delete_description: |_| String::new(),
            selectable: false,
            list: |_, _, _, _| Box::pin(async { Ok(Vec::new()) }),
            count: |_, _| Box::pin(async { Ok(0) }),
            create: |_, _| Box::pin(async { Ok(0) }),
            rename: |_, _, _| Box::pin(async { Ok(()) }),
            delete: |_, _| Box::pin(async { Ok(()) }),
        };
        assert_eq!(empty_message(&kind, ""), "No tags yet.");
        assert_eq!(empty_message(&kind, "mys"), "No tags match \"mys\".");
    }

    #[test]
    fn the_tally_reads_as_v0_10_0() {
        assert_eq!(tally(true, 0, 0), "…");
        assert_eq!(tally(false, 200, 450), "200 of 450");
        assert_eq!(tally(false, 3, 3), "3");
    }
}
