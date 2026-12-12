//! Open manga volume session: archive loading, bounded page/thumbnail LRU
//! caches, prefetching, spread calculation, keyboard shortcuts, and state sync.

use super::{controls, pages_panel, scrubber, stage, toolbar};
use crate::{
    reader::{
        kit::{compact, dialog_frame, error_line, note, outline},
        lane::Lane,
        navigation::ReaderNav,
        toolbar::side_panel,
        writes::MangaCheckpoint,
    },
    runtime::run_service,
    ui,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use biblio_core::manga_reader::{
    CancellationToken,
    book::{MangaBook, PageSource},
    layout::{
        FitMode, PageMode, ReadingDirection, Spread, compute_spreads, next_spread_page,
        prev_spread_page, spread_index_for_page,
    },
    store::{MangaBookEdit, MangaPreferenceEdit, MangaReaderState, MangaStore},
};
use nsh_base::theme;
use nsh_core::{element::ImageSrc, prelude::*};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Instant,
};
use tokio::sync::Semaphore;

const MAX_PAGE_CACHE_ENTRIES: usize = 24;
const MAX_THUMB_CACHE_ENTRIES: usize = 120;
const THUMB_MAX_WIDTH: u32 = 220;

#[derive(Clone)]
pub(super) struct CachedImage {
    pub src: ImageSrc,
}

#[derive(Clone)]
pub(super) enum PageLoadState {
    Loading,
    Ready(CachedImage),
    Failed(String),
}

struct PageCache {
    map: HashMap<usize, PageLoadState>,
    order: VecDeque<usize>,
}

impl PageCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn touch(&mut self, index: usize) {
        if let Some(pos) = self.order.iter().position(|&p| p == index) {
            self.order.remove(pos);
        }
        self.order.push_back(index);
    }

    fn insert(&mut self, index: usize, value: PageLoadState, protected: &[usize]) {
        self.map.insert(index, value);
        self.touch(index);
        while self.map.len() > MAX_PAGE_CACHE_ENTRIES {
            let Some(evict) = self.order.iter().copied().find(|p| !protected.contains(p)) else {
                break;
            };
            if let Some(pos) = self.order.iter().position(|&p| p == evict) {
                self.order.remove(pos);
            }
            self.map.remove(&evict);
        }
    }
}

struct ThumbCache {
    map: HashMap<usize, PageLoadState>,
    order: VecDeque<usize>,
}

impl ThumbCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, index: usize, value: PageLoadState) {
        self.map.insert(index, value);
        if let Some(pos) = self.order.iter().position(|&p| p == index) {
            self.order.remove(pos);
        }
        self.order.push_back(index);
        while self.map.len() > MAX_THUMB_CACHE_ENTRIES {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

/// Opens the local manga volume at `path`, loads saved preferences & resume
/// position, and renders the manga reader when ready.
pub(super) fn screen(
    nav: ReaderNav,
    id: i64,
    title: String,
    path: PathBuf,
    retry: Signal<u64>,
) -> AnyElement {
    let store = MangaStore::new(nav.library());
    let saved = nav
        .writes()
        .ordered(async move { store.load(Some(id)).await.map_err(|e| e.to_string()) });
    let loaded = signal_with(None, SignalEquals::Never);
    let open = Lane::new();
    let session_title = title.clone();

    spawn(async move {
        match saved.await.map_err(|e| e.to_string()).and_then(|r| r) {
            Err(e) => loaded.set(Some(Err(e))),
            Ok(state) => {
                open.run(
                    move |cancel| {
                        let book = MangaBook::open(&path, cancel).map_err(|e| e.to_string())?;
                        let page_count = book.page_count();
                        let initial_page = state
                            .book
                            .as_ref()
                            .map_or(0, |b| b.page_index as usize)
                            .min(page_count.saturating_sub(1));
                        let mut preload = vec![initial_page];
                        if initial_page + 1 < page_count {
                            preload.push(initial_page + 1);
                        }
                        for p in preload {
                            let _ = book.probe_dimensions(p, cancel);
                        }
                        let dims = book.known_dimensions();
                        Ok((Arc::new(book), state, dims, initial_page))
                    },
                    move |res| {
                        loaded.set(Some(res.map(|(book, state, dims, initial_page)| {
                            MangaSession::new(
                                nav,
                                id,
                                session_title.clone(),
                                book,
                                state,
                                dims,
                                initial_page,
                            )
                        })));
                    },
                );
            }
        }
    });

    let header_title = title.clone();
    dynamic(move || {
        loaded.with(|res| match res {
            None => view()
                .flex_1()
                .min_h(px(0.0))
                .child(toolbar::minimal_header(nav, header_title.clone()))
                .child(
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(note("Opening manga…")),
                )
                .into_element(),
            Some(Err(err)) => {
                let err = err.clone();
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(toolbar::minimal_header(nav, header_title.clone()))
                    .child(
                        view()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .gap_4()
                            .p_8()
                            .child(
                                view()
                                    .max_w(px(480.0))
                                    .gap_1()
                                    .items_center()
                                    .child(ui::serif_text("Could not open this manga").text_2xl())
                                    .child(error_line(move || err.clone()).text_center()),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(outline("Back to library", move || nav.back()))
                                    .child(crate::reader::kit::primary("Retry", move || {
                                        retry.update(|n| *n += 1)
                                    })),
                            ),
                    )
                    .into_element()
            }
            Some(Ok(session)) => {
                let session = *session;
                untracked(|| session.body())
            }
        })
    })
}

/// Active manga reader session handle (`Copy`).
#[derive(Clone, Copy)]
pub(super) struct MangaSession {
    pub nav: ReaderNav,
    pub id: i64,
    pub title: Stored<String>,
    pub book: Stored<Arc<MangaBook>>,
    pub state: Signal<Rc<MangaReaderState>>,
    pub current_page: Signal<usize>,
    pub dimensions: Signal<Rc<Vec<Option<(u32, u32)>>>>,
    pub spreads: Memo<Rc<Vec<Spread>>>,
    pub zoom: Signal<f32>,
    pub hud_visible: Signal<bool>,
    pub open_pages: Signal<bool>,
    pub open_settings: Signal<bool>,
    pub dialogs: Signal<u32>,
    pub vertical_jump: Signal<(usize, u64)>,
    pub error: Signal<String>,
    owner: Owner,
    cancel: Stored<CancellationToken>,
    page_cache: Stored<Rc<RefCell<PageCache>>>,
    page_rev: Signal<u64>,
    page_semaphore: Stored<Arc<Semaphore>>,
    thumb_cache: Stored<Rc<RefCell<ThumbCache>>>,
    thumb_rev: Signal<u64>,
    thumb_semaphore: Stored<Arc<Semaphore>>,
    probe_lane: Lane,
    wheel_accum: Stored<(f32, Option<Instant>)>,
    sent: Stored<u64>,
    published: Stored<u64>,
}

impl MangaSession {
    fn new(
        nav: ReaderNav,
        id: i64,
        title: String,
        book: Arc<MangaBook>,
        state: MangaReaderState,
        initial_dims: Vec<Option<(u32, u32)>>,
        initial_page: usize,
    ) -> Self {
        let cancel = CancellationToken::new();
        let cancel_on_drop = cancel.clone();
        let writes = nav.writes();
        cleanup(move || {
            cancel_on_drop.cancel();
            writes.finish_session();
        });

        let state_sig = signal_with(Rc::new(state), SignalEquals::Never);
        let dimensions = signal_with(Rc::new(initial_dims), SignalEquals::Never);
        let page_count = book.page_count();

        let spreads = computed(move || {
            let st = state_sig.get();
            let mode = st.effective_page_mode();
            let first_single = st.effective_first_page_single();
            dimensions.with(|dims| Rc::new(compute_spreads(page_count, dims, mode, first_single)))
        });

        let session = Self {
            nav,
            id,
            title: stored(title),
            book: stored(book),
            state: state_sig,
            current_page: signal(initial_page),
            dimensions,
            spreads,
            zoom: signal(1.0),
            hud_visible: signal(true),
            open_pages: signal(false),
            open_settings: signal(false),
            dialogs: signal(0),
            vertical_jump: signal((initial_page, 0)),
            error: signal(String::new()),
            owner: Owner::current(),
            cancel: stored(cancel),
            page_cache: stored(Rc::new(RefCell::new(PageCache::new()))),
            page_rev: signal(0),
            page_semaphore: stored(Arc::new(Semaphore::new(2))),
            thumb_cache: stored(Rc::new(RefCell::new(ThumbCache::new()))),
            thumb_rev: signal(0),
            thumb_semaphore: stored(Arc::new(Semaphore::new(2))),
            probe_lane: Lane::new(),
            wheel_accum: stored((0.0, None)),
            sent: stored(0),
            published: stored(0),
        };

        session.start_dimension_probe();
        session
    }

    fn start_dimension_probe(self) {
        let book = self.book.get();
        let count = book.page_count();
        self.probe_lane.run(
            move |cancel| {
                for idx in 0..count {
                    if cancel.is_cancelled() {
                        return Err("Cancelled".into());
                    }
                    let _ = book.probe_dimensions(idx, cancel);
                }
                Ok(book.known_dimensions())
            },
            move |res| {
                if let Ok(dims) = res {
                    self.dimensions.set(Rc::new(dims));
                }
            },
        );
    }

    pub fn page_count(self) -> usize {
        self.book.with(|b| b.page_count())
    }

    pub fn current_spread(self) -> Spread {
        let page = self.current_page.get();
        self.spreads.with(|list| {
            if list.is_empty() {
                Spread::Single(0)
            } else {
                list[spread_index_for_page(list, page)]
            }
        })
    }

    pub fn progress_ratio(self) -> f32 {
        let total = self.spreads.with(|s| s.len());
        if total <= 1 {
            return if self.page_count() > 0 { 1.0 } else { 0.0 };
        }
        let idx = self
            .spreads
            .with(|s| spread_index_for_page(s, self.current_page.get()));
        (idx as f32 / (total - 1) as f32).clamp(0.0, 1.0)
    }

    /// Reads the cached load state for `page_index`, queueing an async load +
    /// neighbor prefetch when absent.
    pub fn page_image(self, page_index: usize) -> Option<PageLoadState> {
        let _ = self.page_rev.get();
        let existing = self.page_cache.with(|cache| {
            let mut c = cache.borrow_mut();
            if let Some(entry) = c.map.get(&page_index).cloned() {
                c.touch(page_index);
                Some(entry)
            } else {
                None
            }
        });
        if existing.is_some() {
            return existing;
        }
        self.ensure_page_loaded(page_index);
        self.prefetch_around(page_index);
        Some(PageLoadState::Loading)
    }

    fn protected_pages(self) -> Vec<usize> {
        let cur = self.current_page.get_untracked();
        let total = self.page_count();
        let start = cur.saturating_sub(2);
        let end = (cur + 5).min(total);
        (start..end).collect()
    }

    fn ensure_page_loaded(self, page_index: usize) {
        if page_index >= self.page_count() {
            return;
        }
        let already = self.page_cache.with(|cache| {
            let mut c = cache.borrow_mut();
            if c.map.contains_key(&page_index) {
                true
            } else {
                let protected = self.protected_pages();
                c.insert(page_index, PageLoadState::Loading, &protected);
                false
            }
        });
        if already {
            return;
        }

        let book = self.book.get();
        let cancel = self.cancel.get();
        let sem = self.page_semaphore.get();
        let task = run_service(async move {
            let permit = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".to_owned()),
                p = sem.acquire_owned() => p.map_err(|e| e.to_string())?,
            };
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let loaded = book.read_page(page_index, &cancel).map_err(|e| e.to_string())?;
                let src = page_source_to_image_src(loaded.source, loaded.dimensions);
                Ok((src, loaded.dimensions))
            })
            .await
            .map_err(|e| e.to_string())?
        });

        let owner = self.owner;
        let cancel_check = self.cancel.get();
        owner.run(|| {
            spawn(async move {
                let res = task.await.and_then(|r| r);
                if cancel_check.is_cancelled() {
                    return;
                }
                match res {
                    Ok((src, dims)) => {
                        if let Some(d) = dims {
                            let needs_update = self
                                .dimensions
                                .with_untracked(|vec| vec.get(page_index).copied().flatten() != Some(d));
                            if needs_update {
                                self.dimensions.update(|vec| {
                                    let mut next = (**vec).clone();
                                    if page_index < next.len() {
                                        next[page_index] = Some(d);
                                    }
                                    *vec = Rc::new(next);
                                });
                            }
                        }
                        self.page_cache.with(|cache| {
                            let protected = self.protected_pages();
                            cache.borrow_mut().insert(
                                page_index,
                                PageLoadState::Ready(CachedImage { src }),
                                &protected,
                            );
                        });
                        self.page_rev.update(|n| *n += 1);
                    }
                    Err(err) => {
                        self.page_cache.with(|cache| {
                            let protected = self.protected_pages();
                            cache.borrow_mut().insert(
                                page_index,
                                PageLoadState::Failed(err),
                                &protected,
                            );
                        });
                        self.page_rev.update(|n| *n += 1);
                    }
                }
            });
        });
    }

    pub fn prefetch_around(self, center: usize) {
        let count = self.page_count();
        for offset in [1usize, 2, 3, 4] {
            if center + offset < count {
                self.ensure_page_loaded(center + offset);
            }
        }
        for offset in [1usize, 2] {
            if let Some(prev) = center.checked_sub(offset) {
                self.ensure_page_loaded(prev);
            }
        }
    }

    pub fn retry_page(self, page_index: usize) {
        if page_index >= self.page_count() {
            return;
        }
        self.page_cache.with(|cache| {
            let mut c = cache.borrow_mut();
            c.map.remove(&page_index);
            if let Some(pos) = c.order.iter().position(|&p| p == page_index) {
                c.order.remove(pos);
            }
        });
        self.ensure_page_loaded(page_index);
        self.page_rev.update(|n| *n += 1);
    }

    /// Reads or lazily generates the thumbnail for `page_index`.
    pub fn thumbnail_image(self, page_index: usize) -> PageLoadState {
        let _ = self.thumb_rev.get();
        if let Some(entry) = self
            .thumb_cache
            .with(|c| c.borrow().map.get(&page_index).cloned())
        {
            return entry;
        }
        if page_index >= self.page_count() {
            return PageLoadState::Failed("Out of range".into());
        }
        self.thumb_cache
            .with(|c| c.borrow_mut().insert(page_index, PageLoadState::Loading));

        let book = self.book.get();
        let cancel = self.cancel.get();
        let sem = self.thumb_semaphore.get();
        let task = run_service(async move {
            let permit = tokio::select! {
                _ = cancel.cancelled() => return Err("Cancelled".to_owned()),
                p = sem.acquire_owned() => p.map_err(|e| e.to_string())?,
            };
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let thumb = book
                    .read_thumbnail(page_index, THUMB_MAX_WIDTH, &cancel)
                    .map_err(|e| e.to_string())?;
                let dims = thumb.width.zip(thumb.height);
                let src = bytes_to_image_src(&thumb.mime, &thumb.data, dims);
                Ok((src, dims))
            })
            .await
            .map_err(|e| e.to_string())?
        });

        let cancel_check = self.cancel.get();
        self.owner.run(|| {
            spawn(async move {
                let res = task.await.and_then(|r| r);
                if cancel_check.is_cancelled() {
                    return;
                }
                let entry = match res {
                    Ok((src, _dims)) => PageLoadState::Ready(CachedImage { src }),
                    Err(err) => PageLoadState::Failed(err),
                };
                self.thumb_cache
                    .with(|c| c.borrow_mut().insert(page_index, entry));
                self.thumb_rev.update(|n| *n += 1);
            });
        });

        PageLoadState::Loading
    }

    fn save_position(self, page: usize) {
        let stamp = self.book.with(|b| b.source_stamp().clone());
        let count = self.page_count() as u32;
        self.nav.writes().manga_position(
            MangaStore::new(self.nav.library()),
            self.id,
            MangaCheckpoint {
                page_index: page as u32,
                page_count: count,
                source_stamp: Some(stamp),
            },
        );
    }

    /// Navigates to `page` and triggers Vertical jump scrolling when in Vertical mode.
    pub fn go_to_page(self, page: usize) {
        let total = self.page_count();
        if total == 0 {
            return;
        }
        let clamped = page.min(total - 1);
        self.current_page.set(clamped);
        self.vertical_jump.update(|(target, seq)| {
            *target = clamped;
            *seq += 1;
        });
        self.prefetch_around(clamped);
        self.save_position(clamped);
    }

    /// Updates the current page observed from Vertical scroll without re-triggering
    /// `scroll_to_index`.
    pub fn set_visible_page(self, page: usize) {
        let total = self.page_count();
        if total == 0 {
            return;
        }
        let clamped = page.min(total - 1);
        if self.current_page.get_untracked() != clamped {
            self.current_page.set(clamped);
            self.prefetch_around(clamped);
            self.save_position(clamped);
        }
    }

    pub fn next_step(self) {
        let cur = self.current_page.get_untracked();
        let next = self.spreads.with_untracked(|s| next_spread_page(s, cur));
        if let Some(p) = next {
            self.go_to_page(p);
        }
    }

    pub fn prev_step(self) {
        let cur = self.current_page.get_untracked();
        let prev = self.spreads.with_untracked(|s| prev_spread_page(s, cur));
        if let Some(p) = prev {
            self.go_to_page(p);
        }
    }

    pub fn first_page(self) {
        self.go_to_page(0);
    }

    pub fn last_page(self) {
        let last = self.page_count().saturating_sub(1);
        self.go_to_page(last);
    }

    pub fn zoom_in(self) {
        self.zoom.update(|z| *z = (*z + 0.25).clamp(1.0, 4.0));
    }

    pub fn zoom_out(self) {
        self.zoom.update(|z| *z = (*z - 0.25).clamp(1.0, 4.0));
    }

    pub fn zoom_reset(self) {
        self.zoom.set(1.0);
    }

    pub fn toggle_zoom(self) {
        let z = self.zoom.get_untracked();
        if z > 1.05 {
            self.zoom.set(1.0);
        } else {
            self.zoom.set(2.0);
        }
    }

    pub fn should_turn_on_wheel(self, dy: f32) -> bool {
        let now = Instant::now();
        self.wheel_accum.with(|(acc, last_turn)| {
            if let Some(prev) = *last_turn
                && now.duration_since(prev).as_millis() < 220
            {
                *acc = 0.0;
                return false;
            }
            if acc.signum() != dy.signum() && *acc != 0.0 {
                *acc = 0.0;
            }
            *acc += dy;
            if acc.abs() >= 60.0 {
                *acc = 0.0;
                *last_turn = Some(now);
                true
            } else {
                false
            }
        })
    }

    pub fn commit_pref(self, edit: MangaPreferenceEdit) {
        self.commit_store(true, Some(edit), None);
    }

    pub fn commit_book(self, edit: MangaBookEdit) {
        self.commit_store(false, None, Some(edit));
    }

    fn commit_store(
        self,
        _is_pref: bool,
        pref: Option<MangaPreferenceEdit>,
        book: Option<MangaBookEdit>,
    ) {
        let seq = self.sent.with(|n| {
            *n += 1;
            *n
        });
        let file_id = self.id;
        let store = MangaStore::new(self.nav.library());
        let rx = self.nav.writes().ordered(async move {
            if let Some(p) = pref {
                store.edit_preference(p).await.map_err(|e| e.to_string())?;
            }
            if let Some(b) = book {
                store.edit_book(file_id, b).await.map_err(|e| e.to_string())?;
            }
            store.load(Some(file_id)).await.map_err(|e| e.to_string())
        });
        self.error.set(String::new());
        self.owner.run(|| {
            spawn(async move {
                let res = rx.await.map_err(|e| e.to_string()).and_then(|r| r);
                if self.published.get() > seq {
                    return;
                }
                self.published.replace(seq);
                match res {
                    Ok(st) => {
                        self.state.set(Rc::new(st));
                    }
                    Err(e) => self.error.set(e),
                }
            });
        });
    }

    pub fn set_page_mode(self, mode: PageMode) {
        if mode == PageMode::Vertical {
            let cur = self.current_page.get_untracked();
            self.vertical_jump.update(|(p, seq)| {
                *p = cur;
                *seq += 1;
            });
        }
        self.zoom_reset();
        self.commit_book(MangaBookEdit::PageMode(Some(mode)));
    }

    pub fn toggle_direction(self) {
        let next = match self.state.get_untracked().effective_direction() {
            ReadingDirection::Rtl => ReadingDirection::Ltr,
            ReadingDirection::Ltr => ReadingDirection::Rtl,
        };
        self.commit_book(MangaBookEdit::Direction(Some(next)));
    }

    pub fn toggle_cover_offset(self) {
        let next = !self.state.get_untracked().effective_first_page_single();
        self.commit_book(MangaBookEdit::FirstPageSingle(Some(next)));
    }

    pub fn cycle_fit_mode(self) {
        let next = match self.state.get_untracked().prefs.fit_mode {
            FitMode::Contain => FitMode::Width,
            FitMode::Width => FitMode::Height,
            FitMode::Height => FitMode::Original,
            FitMode::Original => FitMode::Contain,
        };
        self.zoom_reset();
        self.commit_pref(MangaPreferenceEdit::FitMode(next));
    }

    fn bind_keys(self) {
        fn bind(
            dialogs: Signal<u32>,
            key: &'static str,
            repeat: bool,
            handler: impl Fn() + 'static,
        ) {
            on_key_with(
                key,
                KeyOptions {
                    when: nsh_core::keymap::When::NotEditing,
                    repeat,
                    over_focused: nsh_core::keymap::OverFocused::Always,
                    ..KeyOptions::default()
                },
                move |_| {
                    if dialogs.get_untracked() == 0 {
                        handler();
                    }
                },
            );
        }

        let dialogs = self.dialogs;

        // Horizontal arrows / A & D respect RTL vs LTR.
        bind(dialogs, "left", true, move || {
            match self.state.get_untracked().effective_direction() {
                ReadingDirection::Rtl => self.next_step(),
                ReadingDirection::Ltr => self.prev_step(),
            }
        });
        bind(dialogs, "a", true, move || {
            match self.state.get_untracked().effective_direction() {
                ReadingDirection::Rtl => self.next_step(),
                ReadingDirection::Ltr => self.prev_step(),
            }
        });
        bind(dialogs, "right", true, move || {
            match self.state.get_untracked().effective_direction() {
                ReadingDirection::Rtl => self.prev_step(),
                ReadingDirection::Ltr => self.next_step(),
            }
        });
        bind(dialogs, "d", true, move || {
            match self.state.get_untracked().effective_direction() {
                ReadingDirection::Rtl => self.prev_step(),
                ReadingDirection::Ltr => self.next_step(),
            }
        });

        // Forward / back keys for paged modes.
        for key in ["space", "pagedown", "down", "j"] {
            bind(dialogs, key, true, move || {
                if self.state.get_untracked().effective_page_mode() != PageMode::Vertical {
                    self.next_step();
                }
            });
        }
        for key in ["shift+space", "pageup", "up", "k"] {
            bind(dialogs, key, true, move || {
                if self.state.get_untracked().effective_page_mode() != PageMode::Vertical {
                    self.prev_step();
                }
            });
        }

        bind(dialogs, "home", false, move || self.first_page());
        bind(dialogs, "end", false, move || self.last_page());
        bind(dialogs, "1", false, move || self.set_page_mode(PageMode::Single));
        bind(dialogs, "2", false, move || self.set_page_mode(PageMode::Double));
        bind(dialogs, "3", false, move || self.set_page_mode(PageMode::Vertical));
        bind(dialogs, "r", false, move || self.toggle_direction());
        bind(dialogs, "o", false, move || self.toggle_cover_offset());
        bind(dialogs, "f", false, move || self.cycle_fit_mode());

        for key in ["=", "shift+=", "mod+="] {
            bind(dialogs, key, true, move || self.zoom_in());
        }
        for key in ["-", "mod+-"] {
            bind(dialogs, key, true, move || self.zoom_out());
        }
        for key in ["0", "mod+0"] {
            bind(dialogs, key, false, move || self.zoom_reset());
        }

        for key in ["t", "g"] {
            bind(dialogs, key, false, move || {
                self.open_settings.set(false);
                self.open_pages.update(|v| *v = !*v);
            });
        }
        bind(dialogs, "h", false, move || {
            self.hud_visible.update(|v| *v = !*v)
        });
        bind(dialogs, "escape", false, move || {
            if self.open_pages.get_untracked() || self.open_settings.get_untracked() {
                self.open_pages.set(false);
                self.open_settings.set(false);
            } else if !self.hud_visible.get_untracked() {
                self.hud_visible.set(true);
            } else {
                self.nav.back();
            }
        });
    }

    fn body(self) -> AnyElement {
        self.bind_keys();
        let open_pages = self.open_pages;
        let open_settings = self.open_settings;

        view()
            .flex_1()
            .min_h(px(0.0))
            .child(when(
                move || self.hud_visible.get(),
                move || toolbar::header(self),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(when(
                        move || open_pages.get() && !compact(),
                        move || {
                            side_panel(
                                "Pages",
                                open_pages,
                                288.0,
                                pages_panel::panel(self).flex_1().min_h(px(0.0)),
                            )
                            .border_r_1()
                            .border_color(move || theme().border)
                        },
                    ))
                    .child(stage::viewport(self))
                    .child(when(
                        move || open_settings.get() && !compact(),
                        move || {
                            side_panel(
                                "Reading settings",
                                open_settings,
                                320.0,
                                scroll()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .child(
                                        view()
                                            .px_4()
                                            .pt_5()
                                            .pb_6()
                                            .child(controls::session_panel(self)),
                                    ),
                            )
                            .border_l_1()
                            .border_color(move || theme().border)
                        },
                    )),
            )
            .child(when(
                move || self.hud_visible.get(),
                move || scrubber::bar(self),
            ))
            .child(ui::modal(
                move || open_pages.get() && compact(),
                440.0,
                move || open_pages.set(false),
                move || {
                    self.dialogs.update(|n| *n += 1);
                    cleanup(move || self.dialogs.update(|n| *n = n.saturating_sub(1)));
                    dialog_frame(
                        "Pages",
                        move || open_pages.set(false),
                        pages_panel::panel(self).h(move || window().height * 0.55),
                    )
                },
            ))
            .child(ui::modal(
                move || open_settings.get() && compact(),
                400.0,
                move || open_settings.set(false),
                move || {
                    self.dialogs.update(|n| *n += 1);
                    cleanup(move || self.dialogs.update(|n| *n = n.saturating_sub(1)));
                    dialog_frame(
                        "Reading settings",
                        move || open_settings.set(false),
                        controls::session_panel(self),
                    )
                },
            ))
            .into_element()
    }
}

fn page_source_to_image_src(source: PageSource, dims: Option<(u32, u32)>) -> ImageSrc {
    match source {
        PageSource::File(path) => {
            let mut src = ImageSrc::from(path.to_string_lossy().into_owned());
            if let Some((w, h)) = dims {
                src = src.size(size(px(w as f32), px(h as f32)));
            }
            src
        }
        PageSource::Bytes { data, mime } => bytes_to_image_src(&mime, &data, dims),
    }
}

fn bytes_to_image_src(mime: &str, data: &[u8], dims: Option<(u32, u32)>) -> ImageSrc {
    let uri = format!("data:{mime};base64,{}", STANDARD.encode(data));
    let mut src = ImageSrc::from(uri);
    if let Some((w, h)) = dims {
        src = src.size(size(px(w as f32), px(h as f32)));
    }
    src
}
