//! The searchable, paginated body shared by author and tag popovers.
#![allow(dead_code)] // Pages adopt the picker in later features.

use super::*;
use std::{future::Future, pin::Pin, rc::Rc, time::Duration};

const ROW_HEIGHT: f32 = 32.;
const VISIBLE_ROWS: usize = 8;
const DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Clone, PartialEq)]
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

type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
pub type Fetch = Rc<dyn Fn(String, usize) -> LocalBoxFuture<'static, Result<PickPage, String>>>;
pub type Create = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<PickItem, String>>>;

#[derive(Clone, Copy)]
pub enum Pick {
    One(Signal<Option<i64>>),
    Many(Signal<Vec<i64>>),
}

impl Pick {
    fn contains(self, id: i64) -> bool {
        match self {
            Self::One(picked) => picked.get() == Some(id),
            Self::Many(picked) => picked.with(|ids| ids.contains(&id)),
        }
    }

    fn select(self, id: i64, toggle: bool) {
        match self {
            Self::One(picked) => picked.set(Some(id)),
            Self::Many(picked) => picked.update(|ids| {
                if !ids.contains(&id) {
                    ids.push(id);
                } else if toggle {
                    ids.retain(|&selected| selected != id);
                }
            }),
        }
    }
}

pub struct Words {
    pub search: &'static str,
    pub empty: &'static str,
    pub no_match: &'static str,
}

#[derive(Clone, Default)]
struct Results {
    query: String,
    generation: u64,
    items: Vec<PickItem>,
    // Counts source rows only, even while a newly created item is pinned first.
    offset: usize,
    last: bool,
    loading: bool,
    first_failed: bool,
    created: Option<PickItem>,
}

#[derive(Clone, Copy)]
struct Picker {
    raw: Signal<String>,
    results: Signal<Results>,
    creating: Signal<bool>,
    fetch: Stored<Fetch>,
    pick: Pick,
    list: ElementRef,
    owner: Owner,
}

impl Picker {
    fn search(self, query: String) {
        batch(|| {
            self.results.update(|results| {
                let created = if query.is_empty() {
                    results.created.take()
                } else {
                    None
                };
                *results = Results {
                    query,
                    generation: results.generation + 1,
                    items: created.iter().cloned().collect(),
                    created,
                    ..Default::default()
                };
            });
            self.load();
        });
        self.list.scroll_to_offset(px(0.), false);
    }

    fn load(self) {
        let request = self.results.with_untracked(|results| {
            (!results.loading && !results.last)
                .then(|| (results.generation, results.query.clone(), results.offset))
        });
        let Some((generation, query, offset)) = request else {
            return;
        };
        self.results.update(|results| results.loading = true);
        let fetch = self.fetch.get();
        self.owner.run(|| {
            spawn(async move {
                let page = fetch(query, offset).await;
                if self.results.with_untracked(|r| r.generation) != generation {
                    return;
                }
                self.results.update(|results| {
                    results.loading = false;
                    match page {
                        Ok(page) => {
                            results.offset += page.items.len();
                            results.last = page.last;
                            let created = results.created.as_ref().map(|item| item.id);
                            results.items.extend(
                                page.items
                                    .into_iter()
                                    .filter(|item| Some(item.id) != created),
                            );
                        }
                        Err(_) if offset == 0 => {
                            results.items.clear();
                            results.created = None;
                            results.last = true;
                            results.first_failed = true;
                        }
                        Err(_) => {}
                    }
                });
            });
        });
    }

    fn create(self, create: Create, name: String) {
        self.creating.set(true);
        self.owner.run(|| {
            spawn(async move {
                let Ok(item) = create(name).await else {
                    self.creating.set(false);
                    return;
                };
                batch(|| {
                    self.creating.set(false);
                    self.pick.select(item.id, false);
                    self.results.update(|results| {
                        results.items.retain(|existing| existing.id != item.id);
                        results.items.insert(0, item.clone());
                        results.created = Some(item);
                    });
                    self.raw.set(String::new());
                });
                self.list.scroll_to_offset(px(0.), false);
            });
        });
    }
}

/// The body of a picker popover: a search field, the rows, the next page as
/// the list nears its end, and an optional pinned Create row.
/// `fetch(query, offset)` returns up to 200 rows from `offset`.
pub fn picker(fetch: Fetch, pick: Pick, create: Option<Create>, words: Words) -> AnyElement {
    let state = Picker {
        raw: signal(String::new()),
        results: signal_with(Results::default(), SignalEquals::Never),
        creating: signal(false),
        fetch: stored(fetch),
        pick,
        list: element_ref(),
        owner: Owner::current(),
    };
    state.load();
    effect(move || {
        let query = state.raw.with(|raw| raw.trim().to_owned());
        if state
            .results
            .with_untracked(|results| results.query != query)
        {
            // The effect owns the timer, so another edit cancels it.
            set_timeout(DEBOUNCE, move || state.search(query));
        }
    });

    let mut body = view()
        .w(px(280.))
        .gap_2()
        .child(input(words.search, state.raw).auto_focus(true))
        .child(when(
            move || state.results.with(|r| r.items.is_empty()),
            move || {
                let empty = words.empty;
                let no_match = words.no_match;
                dynamic(move || {
                    let (loading_first, empty) = state.results.with(|r| {
                        let empty = if r.query.is_empty() || r.first_failed {
                            empty
                        } else {
                            no_match
                        };
                        (r.loading, empty)
                    });
                    if loading_first {
                        loading(None)
                    } else {
                        row().justify_center().py_4().child(note(empty))
                    }
                })
            },
        ))
        .child(when(
            move || state.results.with(|r| !r.items.is_empty()),
            move || item_list(state),
        ))
        .child(when(
            move || state.results.with(|r| r.loading && r.offset > 0),
            || loading(Some("Loading more…")).p_0(),
        ));
    if let Some(create) = create {
        body = body.child(create_row(state, create));
    }
    body.into_element()
}

fn item_list(state: Picker) -> VirtualList {
    virtual_list(
        move || state.results.with(|r| r.items.len()),
        move |at| {
            let item = computed(move || state.results.with(|r| r.items.get(at.index()).cloned()));
            dynamic(move || {
                item.get().map_or_else(
                    || view().into_element(),
                    |item| item_row(item, state.pick).into_element(),
                )
            })
        },
    )
    .keys(move || {
        state
            .results
            .with(|r| r.items.iter().map(|item| item.id).collect::<Vec<_>>())
    })
    .estimated_item_size(px(ROW_HEIGHT))
    .h(move || px(ROW_HEIGHT * state.results.with(|r| r.items.len().min(VISIBLE_ROWS)) as f32))
    .on_load_more(move || state.load())
    .element_ref(&state.list)
}

fn row_button(name: String) -> nsh_base::ButtonElement {
    nsh_base::button()
        .accessibility_label(name)
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(px(RADIUS))
        .transition_colors()
        .duration(tween(INSTANT))
        .hover(|style| style.bg(wash))
        .active(|style| style.bg(rule))
        .focus(|style| style.outline(px(2.)).outline_color(accent))
}

fn item_row(item: PickItem, pick: Pick) -> nsh_base::ButtonElement {
    let id = item.id;
    let selected = move || pick.contains(id);
    let mut row = row_button(item.name.clone())
        .bg(move || if selected() { tint() } else { clear() })
        .selected(selected)
        .on_press(move || pick.select(id, true))
        .child(icon(Icon::Check, move || {
            if selected() { accent() } else { clear() }
        }));
    if let Some(color) = item
        .color
        .as_deref()
        .and_then(|color| color.strip_prefix('#'))
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
    {
        row = row.child(
            view()
                .size(px(10.))
                .flex_shrink_0()
                .rounded(px(RADIUS_SM))
                .bg(rgb(color)),
        );
    }
    row.child(label(item.name).number_of_lines(1).flex_1().min_w_0())
}

fn create_row(state: Picker, create: Create) -> AnyElement {
    let offered = computed(move || {
        state.results.with(|r| {
            if r.query.is_empty() || (r.loading && r.offset == 0) {
                return None;
            }
            let folded = r.query.to_lowercase();
            (!r.items
                .iter()
                .any(|item| item.name.to_lowercase() == folded))
            .then(|| r.query.clone())
        })
    });
    dynamic(move || {
        let name = offered.get()?;
        let create = create.clone();
        let words = format!("Create “{name}”");
        Some(
            view().child(separator()).child(
                row_button(words.clone())
                    .disabled(state.creating)
                    .on_press(move || state.create(create.clone(), name.clone()))
                    .child(dynamic(move || {
                        if state.creating.get() {
                            icon(Icon::Loading, accent)
                                .app_class(Some("motion-safe:animate-spin".into()))
                        } else {
                            icon(Icon::Plus, accent)
                        }
                    }))
                    .child(
                        label(words)
                            .text_color(accent)
                            .number_of_lines(1)
                            .flex_1()
                            .min_w_0(),
                    ),
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{super::testing::mount, *};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };
    use tokio::sync::oneshot;

    const SEARCH: &str = "label:Search names";
    const EMPTY: &str = "No names yet";
    const NO_MATCH: &str = "No matching names";

    fn item(id: i64, name: &str) -> PickItem {
        PickItem {
            id,
            name: name.into(),
            color: None,
        }
    }

    fn last(items: Vec<PickItem>) -> PickPage {
        PickPage { items, last: true }
    }

    fn choices(_: String, _: usize) -> LocalBoxFuture<'static, Result<PickPage, String>> {
        Box::pin(async { Ok(last(vec![item(1, "Alpha"), item(2, "Beta")])) })
    }

    fn fixture(fetch: Fetch, pick: Pick, create: Option<Create>) -> AnyElement {
        view()
            .items_start()
            .child(picker(
                fetch,
                pick,
                create,
                Words {
                    search: "Search names",
                    empty: EMPTY,
                    no_match: NO_MATCH,
                },
            ))
            .child(text(move || match pick {
                Pick::One(value) => format!("Picked {:?}", value.get()),
                Pick::Many(value) => format!("Picked {:?}", value.get()),
            }))
            .into_element()
    }

    #[test]
    fn picker_waits_for_typing_to_stop_then_loads_the_first_page() -> Result<(), String> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let mut app = mount(move || {
            let observed = observed.clone();
            let fetch: Fetch = Rc::new(move |query, offset| {
                observed
                    .lock()
                    .unwrap()
                    .push((query.clone(), offset, Instant::now()));
                Box::pin(async move {
                    let name = if query.is_empty() {
                        "Initial result"
                    } else {
                        "Query result"
                    };
                    Ok(last(vec![item(1, name)]))
                })
            });
            fixture(fetch, Pick::Many(signal(vec![])), None)
        });
        app.wait_for("Initial result")?;
        app.type_text(SEARCH, "  ar")?;
        let final_edit = Instant::now();
        app.type_text(SEARCH, "t  ")?;
        app.wait_for("Query result")?;
        let requests = requests.lock().unwrap();
        assert_eq!(
            requests
                .iter()
                .map(|(query, offset, _)| (query.as_str(), *offset))
                .collect::<Vec<_>>(),
            [("", 0), ("art", 0)]
        );
        assert!(requests[1].2.duration_since(final_edit) >= Duration::from_millis(200));
        Ok(())
    }

    #[test]
    fn picker_loads_the_next_page_near_the_end() -> Result<(), String> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let mut app = mount(move || {
            let observed = observed.clone();
            let fetch: Fetch = Rc::new(move |query, offset| {
                observed.lock().unwrap().push((query, offset));
                Box::pin(async move {
                    let end = (offset + 200).min(210);
                    Ok(PickPage {
                        items: (offset..end)
                            .map(|n| item(n as i64, &format!("Name {n:03}")))
                            .collect(),
                        last: end == 210,
                    })
                })
            });
            fixture(fetch, Pick::Many(signal(vec![])), None)
        });
        app.wait_for("Name 000")?;
        assert_eq!(*requests.lock().unwrap(), [("".into(), 0)]);
        assert!(!app.shows("Name 150"));
        app.scroll("label:Name 000", px(6144.))?;
        app.wait_for("label:Name 197")?;
        app.scroll("label:Name 197", px(320.))?;
        app.wait_for("label:Name 209")?;
        assert_eq!(
            *requests.lock().unwrap(),
            [("".into(), 0), ("".into(), 200)]
        );
        Ok(())
    }

    #[test]
    fn picker_drops_a_page_for_an_older_query() -> Result<(), String> {
        let (send_first, first) = oneshot::channel();
        let (send_more, more) = oneshot::channel();
        let replies = Arc::new(Mutex::new((Some(first), Some(more))));
        let mut app = mount(move || {
            let replies = replies.clone();
            let fetch: Fetch = Rc::new(move |query, offset| {
                let delayed = match (query.as_str(), offset) {
                    ("", 0) => replies.lock().unwrap().0.take(),
                    ("paged", 24) => replies.lock().unwrap().1.take(),
                    _ => None,
                };
                Box::pin(async move {
                    if let Some(reply) = delayed {
                        return reply.await.map_err(|err| err.to_string());
                    }
                    Ok(match query.as_str() {
                        "paged" => PickPage {
                            items: (0..24).map(|n| item(n, &format!("Paged {n:02}"))).collect(),
                            last: false,
                        },
                        "fresh" => last(vec![item(98, "Fresh result")]),
                        _ => last(vec![item(99, "Current result")]),
                    })
                })
            });
            fixture(fetch, Pick::Many(signal(vec![])), None)
        });
        app.wait_for("Loading…")?;
        app.type_text(SEARCH, "current")?;
        app.wait_for("Current result")?;
        let _ = send_first.send(last(vec![item(100, "Old first page")]));
        app.wait(Duration::from_millis(50))?;
        assert!(app.shows("Current result"));
        assert!(!app.shows("Old first page"));

        app.clear(SEARCH)?;
        app.type_text(SEARCH, "paged")?;
        app.wait_for("Paged 00")?;
        app.scroll("label:Paged 00", px(450.))?;
        app.wait_for("Loading more…")?;
        app.clear(SEARCH)?;
        app.type_text(SEARCH, "fresh")?;
        app.wait_for("Fresh result")?;
        let _ = send_more.send(last(vec![item(101, "Old next page")]));
        app.wait(Duration::from_millis(50))?;
        assert!(app.shows("Fresh result"));
        assert!(!app.shows("Old next page"));
        Ok(())
    }

    #[test]
    fn picker_toggles_ids_in_multi_mode() -> Result<(), String> {
        let mut app = mount(|| fixture(Rc::new(choices), Pick::Many(signal(vec![1])), None));
        app.wait_for("Picked [1]")?;
        app.wait_for("label:Beta")?;
        app.press("label:Beta")?;
        app.wait_for("Picked [1, 2]")?;
        assert!(app.screen().accessibility_state("label:Beta")?.selected);
        app.press("label:Alpha")?;
        app.wait_for("Picked [2]")?;
        assert!(!app.screen().accessibility_state("label:Alpha")?.selected);
        Ok(())
    }

    #[test]
    fn picker_sets_one_id_in_single_mode() -> Result<(), String> {
        let mut app = mount(|| fixture(Rc::new(choices), Pick::One(signal(Some(1))), None));
        app.wait_for("Picked Some(1)")?;
        app.wait_for("label:Beta")?;
        app.press("label:Beta")?;
        app.wait_for("Picked Some(2)")?;
        app.press("label:Beta")?;
        app.wait_for("Picked Some(2)")
    }

    #[test]
    fn picker_creates_an_unmatched_name_and_selects_it() -> Result<(), String> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let mut app = mount(move || {
            let fetch: Fetch = Rc::new(|query, _| {
                Box::pin(async move {
                    let rows = if query == "New" {
                        vec![]
                    } else {
                        vec![item(1, "Alpha")]
                    };
                    Ok(last(rows))
                })
            });
            let observed = observed.clone();
            let create: Create = Rc::new(move |name| {
                observed.lock().unwrap().push(name.clone());
                Box::pin(async move { Ok(item(2, &name)) })
            });
            fixture(fetch, Pick::Many(signal(vec![1])), Some(create))
        });
        app.wait_for("Alpha")?;
        app.type_text(SEARCH, "ALPHA")?;
        app.wait(Duration::from_millis(225))?;
        assert!(!app.screen().matches("label:Create “ALPHA”")?);
        app.clear(SEARCH)?;
        app.type_text(SEARCH, "  New  ")?;
        app.wait_for(NO_MATCH)?;
        app.press("label:Create “New”")?;
        app.wait_for("Picked [1, 2]")?;
        app.wait_for("label:New")?;
        app.wait_for("label:Alpha")?;
        assert_eq!(app.screen().input_text(SEARCH)?, Some(""));
        assert!(!app.screen().matches("label:Create “New”")?);
        assert_eq!(*requests.lock().unwrap(), ["New"]);
        Ok(())
    }

    #[test]
    fn picker_keeps_create_after_a_failure() -> Result<(), String> {
        let (fail, first) = oneshot::channel();
        let first = Arc::new(Mutex::new(Some(first)));
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let mut app = mount(move || {
            let fetch: Fetch = Rc::new(|_, _| Box::pin(async { Ok(last(vec![])) }));
            let calls = calls.clone();
            let first = first.clone();
            let create: Create = Rc::new(move |name| {
                calls.fetch_add(1, Ordering::Relaxed);
                let first = first.lock().unwrap().take();
                Box::pin(async move {
                    if let Some(failure) = first {
                        failure.await.map_err(|err| err.to_string())?;
                        Err("creation failed".into())
                    } else {
                        Ok(item(1, &name))
                    }
                })
            });
            fixture(fetch, Pick::One(signal(None)), Some(create))
        });
        let create = "label:Create “New”";
        app.wait_for(SEARCH)?;
        app.type_text(SEARCH, "New")?;
        app.wait_for(create)?;
        app.press(create)?;
        assert!(app.screen().accessibility_state(create)?.disabled);
        fail.send(())
            .map_err(|()| "create did not await its result")?;
        app.wait_until(
            "Create to be enabled again",
            Duration::from_secs(2),
            |screen| {
                screen
                    .accessibility_state(create)
                    .is_ok_and(|state| !state.disabled)
            },
        )?;
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert!(app.shows("Picked None"));
        app.press(create)?;
        app.wait_for("Picked Some(1)")?;
        assert_eq!(count.load(Ordering::Relaxed), 2);
        Ok(())
    }

    #[test]
    fn picker_shows_empty_and_no_match_words() -> Result<(), String> {
        let mut app = mount(|| {
            let fetch: Fetch = Rc::new(|query, _| {
                Box::pin(async move {
                    if query == "fail" {
                        Err("fetch failed".into())
                    } else {
                        Ok(last(vec![]))
                    }
                })
            });
            fixture(fetch, Pick::Many(signal(vec![])), None)
        });
        app.wait_for(EMPTY)?;
        app.type_text(SEARCH, "missing")?;
        app.wait_for(NO_MATCH)?;
        assert!(!app.shows(EMPTY));
        app.clear(SEARCH)?;
        app.type_text(SEARCH, "fail")?;
        app.wait_for(EMPTY)?;
        assert!(!app.shows(NO_MATCH));
        Ok(())
    }
}
