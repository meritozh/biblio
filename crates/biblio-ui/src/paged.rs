//! Offset-addressed pages. A query generation owns its loaded and in-flight
//! pages, so a refresh never combines results from different generations.
use crate::app::{App, run_service};
use nsh_core::prelude::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    rc::Rc,
};

type Chunk<T> = Pin<Box<dyn Future<Output = Result<(Vec<T>, i64), String>> + Send>>;
pub type Fetch<T> = Rc<dyn Fn(i64, i64) -> Chunk<T>>;

pub fn fetcher<T, F>(f: impl Fn(i64, i64) -> F + 'static) -> Fetch<T>
where
    F: Future<Output = Result<(Vec<T>, i64), String>> + Send + 'static,
{
    Rc::new(move |offset, limit| Box::pin(f(offset, limit)) as Chunk<T>)
}

type Pages<T> = BTreeMap<usize, Vec<Rc<T>>>;

pub struct Paged<T: 'static> {
    /// The loaded prefix, for consumers that grow their table as they scroll.
    pub rows: Signal<Rc<Vec<Rc<T>>>>,
    pages: Signal<Rc<Pages<T>>>,
    pub total: Signal<Option<i64>>,
    pub loading: Signal<bool>,
    pub error: Signal<Option<String>>,
    chunk: usize,
    generation: Stored<u64>,
    pending: Stored<BTreeSet<usize>>,
    fetch: Stored<Option<Fetch<T>>>,
    app: App,
    owner: Owner,
}

impl<T> Clone for Paged<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Paged<T> {}

impl<T: Send + 'static> Paged<T> {
    pub fn new<K: PartialEq + 'static>(
        app: App,
        chunk: i64,
        first: i64,
        source: impl Fn() -> (K, Fetch<T>) + 'static,
    ) -> Self {
        Self::start(app, chunk as usize, move || first as usize, source, true)
    }

    pub fn at_offset<K: PartialEq + 'static>(
        app: App,
        chunk: i64,
        anchor: impl Fn() -> usize + 'static,
        source: impl Fn() -> (K, Fetch<T>) + 'static,
    ) -> Self {
        Self::start(app, chunk as usize, anchor, source, false)
    }

    fn start<K: PartialEq + 'static>(
        app: App,
        chunk: usize,
        anchor: impl Fn() -> usize + 'static,
        source: impl Fn() -> (K, Fetch<T>) + 'static,
        prefix: bool,
    ) -> Self {
        let this = Self {
            rows: signal_with(Rc::new(Vec::new()), SignalEquals::Never),
            pages: signal_with(Rc::new(BTreeMap::new()), SignalEquals::Never),
            total: signal(None),
            loading: signal(false),
            error: signal(None),
            chunk,
            generation: stored(0),
            pending: stored(BTreeSet::new()),
            fetch: stored(None),
            app,
            owner: Owner::current(),
        };
        let last = stored(None::<K>);
        effect(move || {
            let (key, fetch) = source();
            untracked(|| {
                let same = last.with(|k| k.as_ref() == Some(&key));
                last.replace(Some(key));
                let offset = this.offset(anchor());
                let previous = this.len();
                let end = if same && prefix {
                    let all = this.total.get().is_some_and(|n| previous as i64 >= n);
                    this.offset(if all {
                        previous
                    } else {
                        previous.saturating_sub(1)
                    })
                } else {
                    offset
                };
                this.generation.with(|n| *n += 1);
                this.fetch.replace(Some(fetch));
                this.pending.with(BTreeSet::clear);
                batch(|| {
                    this.error.set(None);
                    this.pages.set(Rc::new(BTreeMap::new()));
                    if !same {
                        this.rows.set(Rc::new(Vec::new()));
                        this.total.set(None);
                    }
                    let start = if prefix { 0 } else { offset };
                    for page in (start..=end).step_by(chunk) {
                        this.load(page, prefix);
                    }
                });
            });
        });
        this
    }

    fn offset(self, index: usize) -> usize {
        index / self.chunk * self.chunk
    }

    fn load(self, offset: usize, prefix: bool) {
        if self.pages.with_untracked(|p| p.contains_key(&offset))
            || !self.pending.with(|pending| pending.insert(offset))
        {
            return;
        }
        let Some(chunk) = self
            .fetch
            .with(|f| f.as_ref().map(|f| f(offset as i64, self.chunk as i64)))
        else {
            return;
        };
        let generation = self.generation.get();
        self.loading.set(true);
        let task = run_service(chunk);
        self.owner.run(|| {
            spawn(async move {
                let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !self.owner.is_live() || self.generation.get() != generation {
                    return;
                }
                let pending = self.pending.with(|p| {
                    p.remove(&offset);
                    !p.is_empty()
                });
                batch(|| {
                    self.loading.set(pending);
                    match result {
                        Ok((items, total)) => {
                            self.total.set(Some(total));
                            self.pages.update(|pages| {
                                Rc::make_mut(pages)
                                    .insert(offset, items.into_iter().map(Rc::new).collect());
                            });
                            if prefix {
                                let rows = self.pages.with_untracked(|p| {
                                    (0..)
                                        .step_by(self.chunk)
                                        .map_while(|at| p.get(&at))
                                        .flatten()
                                        .cloned()
                                        .collect()
                                });
                                self.rows.set(Rc::new(rows));
                            }
                        }
                        Err(e) => {
                            self.error.set(Some(e.clone()));
                            self.app.message.set(e);
                        }
                    }
                });
            })
        });
    }

    /// Incremental loading for a table that grows with its loaded prefix.
    pub fn more(self) {
        if !self.loading.get_untracked() && untracked(|| self.has_more()) {
            self.load(self.offset(untracked(|| self.len())), true);
        }
    }

    /// Loads visible pages and starts the next one as the viewport approaches.
    pub fn load_visible(self, first: usize, last: usize) {
        let count = untracked(|| self.count());
        if count == 0 || self.error.get_untracked().is_some() {
            return;
        }
        let end = last.saturating_add(self.chunk / 4).min(count - 1);
        for offset in (self.offset(first)..=self.offset(end)).step_by(self.chunk) {
            self.load(offset, false);
        }
    }

    pub fn len(self) -> usize {
        self.rows.with(|r| r.len())
    }

    pub fn has_more(self) -> bool {
        (self.len() as i64) < self.total.get().unwrap_or_default()
    }

    pub fn count(self) -> usize {
        self.total.get().unwrap_or_default() as usize
    }

    pub fn covers(self, index: usize) -> bool {
        self.pages.with(|p| p.contains_key(&self.offset(index)))
    }

    pub fn at(self, index: usize) -> Option<Rc<T>> {
        let offset = self.offset(index);
        self.pages
            .with(|p| p.get(&offset)?.get(index - offset).cloned())
    }

    pub fn loaded<R>(
        self,
        visit: impl FnOnce(&mut dyn Iterator<Item = (usize, &Rc<T>)>) -> R,
    ) -> R {
        self.pages.with(|p| {
            visit(&mut p.iter().flat_map(|(&offset, page)| {
                page.iter()
                    .enumerate()
                    .map(move |(i, row)| (offset + i, row))
            }))
        })
    }

    pub fn caption(self, one: &str, many: &str) -> String {
        match self.total.get() {
            None | Some(0) => String::new(),
            Some(total) => {
                let shown = self.len() as i64;
                let all = crate::ui::counted(total, one, many);
                if shown < total {
                    format!("{shown} of {all}")
                } else {
                    all
                }
            }
        }
    }
}
