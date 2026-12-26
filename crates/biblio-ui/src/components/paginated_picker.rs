//! v0.10.0's `PaginatedPicker`: the searchable, paginated list inside the
//! tag / author pickers' popovers. The owner keeps the selection, the
//! popover and its trigger; this is the search field and the list.

use super::{CreateFn, Handler, LocalFuture, reader};
use crate::runtime::Backend;
use crate::ui::{self, Icon};
use biblio_core::commands::{author::author_list, tag::tag_list};
use nsh_base::{button, input, theme};
use nsh_core::{Color, prelude::*};
use std::{rc::Rc, time::Duration};

/// `PickerItem`: one row. Tags carry their color.
#[derive(Clone, PartialEq, Debug)]
pub struct PickerItem {
    pub id: i64,
    pub name: String,
    pub color: Option<String>,
}

/// `PickerPage`: one page and the total of rows matching the query, which
/// tells the picker when to stop asking for more.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct PickerPage {
    pub items: Vec<PickerItem>,
    pub total: usize,
}

/// What the picker asks its fetcher for. `query` is trimmed; empty means
/// no filter.
#[derive(Clone, PartialEq, Debug)]
pub struct PickerQuery {
    pub query: String,
    pub offset: usize,
    pub limit: usize,
}

/// The paginated fetcher.
pub type PickerFetcher = Rc<dyn Fn(PickerQuery) -> LocalFuture<Result<PickerPage, String>>>;

/// `mode`: `Multi` toggles a row in and out of the selection; `Single`
/// reports the picked row, and the owner closes the popover.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerMode {
    Single,
    Multi,
}

/// `PaginatedPickerProps`.
#[derive(Clone)]
pub struct PaginatedPickerProps {
    /// The selected ids, for the checkmarks (tracked). The owner keeps
    /// the selection.
    pub selected_ids: Rc<dyn Fn() -> Vec<i64>>,
    pub mode: PickerMode,
    pub fetcher: PickerFetcher,
    /// Multi: the next whole selection on each toggle.
    pub on_toggle: Option<Rc<dyn Fn(Vec<i64>)>>,
    /// Single: the picked id and row.
    pub on_select: Option<Rc<dyn Fn((i64, PickerItem))>>,
    /// The "Create" row, offered while the query has no exact match. The
    /// created row joins the selection (multi) or is picked (single).
    pub on_create: Option<CreateFn<PickerItem>>,
    pub search_placeholder: SharedString,
    /// Shown when nothing exists.
    pub empty_label: SharedString,
    /// Shown when the query matches nothing.
    pub no_match_label: SharedString,
}

impl PaginatedPickerProps {
    /// A picker with v0.10.0's default labels and no callbacks.
    pub fn new(
        mode: PickerMode,
        fetcher: PickerFetcher,
        selected_ids: Rc<dyn Fn() -> Vec<i64>>,
    ) -> Self {
        Self {
            selected_ids,
            mode,
            fetcher,
            on_toggle: None,
            on_select: None,
            on_create: None,
            search_placeholder: "Search…".into(),
            empty_label: "Nothing here yet".into(),
            no_match_label: "No matches".into(),
        }
    }
}

const PAGE_SIZE: usize = 200;
const ROW_HEIGHT: f32 = 36.0;
const DEBOUNCE: Duration = Duration::from_millis(200);
const LIST_HEIGHT: f32 = 256.0;

/// The picker's total from a page of `tag_list` / `author_list`, which
/// count nothing: a full page means there may be more.
fn approximate_total(offset: usize, got: usize, limit: usize) -> usize {
    if got < limit {
        offset + got
    } else {
        offset + got + 1
    }
}

fn name_query(query: &str) -> Option<String> {
    (!query.is_empty()).then(|| query.to_owned())
}

/// TagManager's adapter from the picker's fetcher to `tag_list`.
pub fn tag_page_fetcher(backend: Backend) -> PickerFetcher {
    Rc::new(move |q: PickerQuery| {
        let request = backend.call(move |lib| {
            tag_list(
                lib,
                None,
                Some(q.limit as i64),
                Some(q.offset as i64),
                name_query(&q.query),
            )
        });
        Box::pin(async move {
            let page = request.await?.tags;
            Ok(PickerPage {
                total: approximate_total(q.offset, page.len(), q.limit),
                items: page
                    .into_iter()
                    .map(|t| PickerItem {
                        id: t.id,
                        name: t.name,
                        color: t.color,
                    })
                    .collect(),
            })
        })
    })
}

/// AuthorManager's adapter from the picker's fetcher to `author_list`.
pub fn author_page_fetcher(backend: Backend) -> PickerFetcher {
    Rc::new(move |q: PickerQuery| {
        let request = backend.call(move |lib| {
            author_list(
                lib,
                None,
                Some(q.limit as i64),
                Some(q.offset as i64),
                name_query(&q.query),
            )
        });
        Box::pin(async move {
            let page = request.await?.authors;
            Ok(PickerPage {
                total: approximate_total(q.offset, page.len(), q.limit),
                items: page
                    .into_iter()
                    .map(|a| PickerItem {
                        id: a.id,
                        name: a.name,
                        color: None,
                    })
                    .collect(),
            })
        })
    })
}

/// What the list area shows.
#[derive(Clone, Copy, PartialEq)]
enum Body {
    Loading,
    Empty,
    Rows,
}

/// A tag's swatch color, as the CSS `backgroundColor` read it.
pub(crate) fn swatch(color: &str) -> Option<Color> {
    Color::parse(color)
}

/// The picker body: `w-72`, a search field over a virtualized list
/// (`max-h-64`), and the Create row under it.
pub fn paginated_picker(props: PaginatedPickerProps) -> AnyElement {
    let mode = props.mode;
    let fetcher = stored(props.fetcher.clone());
    let selected = reader(props.selected_ids.clone());
    let on_toggle = props.on_toggle.clone().map(Handler::new);
    let on_select = props.on_select.clone().map(Handler::new);
    let on_create = props.on_create.clone().map(stored);

    let raw_query = signal(String::new());
    let query = signal(String::new());
    let items = signal(Vec::<PickerItem>::new());
    let total = signal(0_usize);
    let loading = signal(false);
    let loading_more = signal(false);
    let creating = signal(false);
    let query_version = signal(0_u64);

    let fetch = move |q: PickerQuery| fetcher.with(|f| f(q));

    // The raw text drives the field; the trimmed text, 200 ms later,
    // drives the fetch.
    effect(move || {
        let raw = raw_query.get();
        spawn(async move {
            timer(DEBOUNCE).await;
            query.set(raw.trim().to_owned());
        });
    });

    // The first page, again on each query. A rerun drops the last task,
    // so only the latest answer lands.
    effect(move || {
        let q = query.get();
        untracked(|| loading.set(true));
        let page = fetch(PickerQuery {
            query: q,
            offset: 0,
            limit: PAGE_SIZE,
        });
        spawn(async move {
            match page.await {
                Ok(page) => batch(|| {
                    items.set(page.items);
                    total.set(page.total);
                }),
                Err(error) => {
                    log::error!("Picker fetch failed: {error}");
                    batch(|| {
                        items.set(Vec::new());
                        total.set(0);
                    });
                }
            }
            loading.set(false);
        });
    });

    let load_more = move || {
        let count = items.with_untracked(Vec::len);
        if loading_more.get_untracked() || loading.get_untracked() || count >= total.get_untracked()
        {
            return;
        }
        loading_more.set(true);
        let asked = query.get_untracked();
        let page = fetch(PickerQuery {
            query: asked.clone(),
            offset: count,
            limit: PAGE_SIZE,
        });
        spawn(async move {
            match page.await {
                // A page of an earlier query does not belong to this list.
                Ok(page) if query.get_untracked() == asked => batch(|| {
                    items.update(|all| all.extend(page.items));
                    total.set(page.total);
                }),
                Ok(_) => {}
                Err(error) => log::error!("Picker load-more failed: {error}"),
            }
            loading_more.set(false);
        });
    };

    let toggle = move |item: PickerItem| match mode {
        PickerMode::Single => {
            if let Some(on_select) = on_select {
                on_select.call((item.id, item));
            }
        }
        PickerMode::Multi => {
            let current = selected.get_untracked();
            let next = if current.contains(&item.id) {
                current.into_iter().filter(|x| *x != item.id).collect()
            } else {
                let mut next = current;
                next.push(item.id);
                next
            };
            if let Some(on_toggle) = on_toggle {
                on_toggle.call(next);
            }
        }
    };

    let show_create = move || {
        on_create.is_some() && {
            let q = query.get();
            let lower = q.to_lowercase();
            !q.is_empty() && !items.with(|all| all.iter().any(|it| it.name.to_lowercase() == lower))
        }
    };

    let create = move || {
        let Some(on_create) = on_create else { return };
        let name = query.get_untracked();
        if name.is_empty() || creating.get_untracked() || raw_query.get_untracked().trim() != name {
            return;
        }
        let version = query_version.get_untracked();
        let selection = selected.get_untracked();
        creating.set(true);
        let created = on_create.with(|f| f(name));
        spawn(async move {
            match created.await {
                Ok(item)
                    if query_version.get_untracked() == version
                        && selected.get_untracked() == selection =>
                {
                    if !items.with_untracked(|all| all.iter().any(|it| it.id == item.id)) {
                        batch(|| {
                            items.update(|all| all.insert(0, item.clone()));
                            total.update(|t| *t += 1);
                        });
                    }
                    match mode {
                        PickerMode::Single => {
                            if let Some(on_select) = on_select {
                                on_select.call((item.id, item));
                            }
                        }
                        PickerMode::Multi => {
                            let mut next = selected.get_untracked();
                            next.push(item.id);
                            if let Some(on_toggle) = on_toggle {
                                on_toggle.call(next);
                            }
                        }
                    }
                    raw_query.set(String::new());
                }
                Ok(_) => {}
                Err(error) => log::error!("Picker create failed: {error}"),
            }
            creating.set(false);
        });
    };

    let body = computed(move || {
        if loading.get() && items.with(Vec::is_empty) {
            Body::Loading
        } else if items.with(Vec::is_empty) {
            Body::Empty
        } else {
            Body::Rows
        }
    });
    let empty_label = props.empty_label.clone();
    let no_match_label = props.no_match_label.clone();

    let row = move |at: Position| {
        let item = computed(move || items.with(|all| all.get(at.index()).cloned()));
        let is_selected = move || {
            item.with(|it| {
                it.as_ref()
                    .is_some_and(|it| selected.with(|s| s.contains(&it.id)))
            })
        };
        let color = move || {
            item.with(|it| {
                it.as_ref()
                    .and_then(|it| it.color.as_deref().and_then(swatch))
            })
        };
        button()
            .on_press(move || {
                if let Some(it) = item.get_untracked() {
                    toggle(it);
                }
            })
            .h(px(ROW_HEIGHT))
            .mx_1()
            .flex_row()
            .items_center()
            .gap_3()
            .px_2()
            .py_2()
            .rounded_md()
            .hover(|s| s.bg(move || theme().accent))
            .child(
                view()
                    .size_4()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(move || {
                        if is_selected() {
                            theme().primary
                        } else {
                            theme().muted_foreground.opacity(0.3)
                        }
                    })
                    .bg(move || {
                        if is_selected() {
                            theme().primary
                        } else {
                            theme().primary.opacity(0.0)
                        }
                    })
                    .text_color(move || theme().primary_foreground)
                    .child(
                        ui::icon_sized(Icon::Check, 12.0)
                            .style_when(move || !is_selected(), |s| s.hidden()),
                    ),
            )
            .child(
                view()
                    .size_3()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(move || color().unwrap_or(Color::TRANSPARENT))
                    .style_when(move || color().is_none(), |s| s.hidden()),
            )
            .child(
                text(move || {
                    item.with(|it| it.as_ref().map(|it| it.name.clone()).unwrap_or_default())
                })
                .flex_1()
                .text_sm()
                .number_of_lines(1),
            )
    };

    view()
        .w_72()
        .child(
            view()
                .p_3()
                .border_b_1()
                .border_color(move || theme().border)
                .child(
                    ui::field_style(input())
                        .h_8()
                        .value(move || raw_query.get())
                        .on_change(move |next: &str| {
                            query_version.update(|v| *v += 1);
                            raw_query.set(next.to_owned());
                        })
                        .placeholder(props.search_placeholder.to_string())
                        .auto_focus(true),
                ),
        )
        .child(dynamic(move || {
            let empty_label = empty_label.clone();
            let no_match_label = no_match_label.clone();
            match body.get() {
                Body::Loading => untracked(|| {
                    view()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .py_8()
                        .text_color(move || theme().muted_foreground)
                        .child(ui::spinner().size(px(14.0)))
                        .child(text("Loading…").text_sm())
                        .into_element()
                }),
                Body::Empty => untracked(|| {
                    text(move || {
                        if query.get().is_empty() {
                            empty_label.clone()
                        } else {
                            no_match_label.clone()
                        }
                    })
                    .px_3()
                    .py_6()
                    .text_center()
                    .text_sm()
                    .text_color(move || theme().muted_foreground)
                    .into_element()
                }),
                Body::Rows => untracked(|| {
                    list(move || items.with(Vec::len), row)
                        .keys(move || {
                            items.with(|all| all.iter().map(|it| it.id).collect::<Vec<_>>())
                        })
                        .estimated_item_size(px(ROW_HEIGHT))
                        .on_load_more(load_more)
                        .test_id("picker-list")
                        .h(move || px((items.with(Vec::len) as f32 * ROW_HEIGHT).min(LIST_HEIGHT)))
                        .into_element()
                }),
            }
        }))
        .child(when(loading_more, || {
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_2()
                .py_2()
                .text_color(move || theme().muted_foreground)
                .child(ui::spinner().size(px(12.0)))
                .child(text("loading more…").text_xs())
        }))
        .child(when(show_create, move || {
            button()
                .on_press(create)
                .disabled(creating)
                .w_full()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(move || theme().border)
                .text_color(move || theme().primary)
                .hover(|s| s.bg(move || theme().accent))
                .disabled_style(|s| s.opacity(0.5))
                .child(when(creating, || ui::spinner()).otherwise(|| ui::icon(Icon::Plus)))
                .child(
                    text(move || format!("Create “{}”", query.get()))
                        .text_sm()
                        .number_of_lines(1),
                )
        }))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::approximate_total;

    #[test]
    fn a_full_page_promises_one_more() {
        assert_eq!(approximate_total(0, 200, 200), 201);
        assert_eq!(approximate_total(200, 30, 200), 230);
        assert_eq!(approximate_total(0, 0, 200), 0);
    }
}
