use crate::{admin, catalog, detail, imports, reader, settings, ui::*};
use biblio_core::{
    Library,
    commands::category::category_list,
    imports::batches::{AnalysisState, BatchId},
};
use nsh_core::{
    desktop::{MenuRole, TitleBarStyle},
    element::desktop::{MenuItem, set_application_menu, set_title_bar, title_bar},
    platform::Os,
    prelude::*,
};
use std::{collections::HashMap, future::Future, path::PathBuf, rc::Rc};
use tokio::sync::mpsc;

// The native engine and the headless renderer invoke components on a UI
// thread. SQLx, reqwest and the long-lived transfer queues share this runtime.
pub fn run_service<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("biblio-service")
                .build()
                .expect("start service runtime")
        })
        .spawn(future)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    File(i64),
    Reader(i64),
    Import,
    ImportRecovery,
    Categories,
    Tags,
    Authors,
    Schemas,
    Prompts,
    Cleanup,
    Settings,
}
#[derive(Clone, Copy)]
pub struct App {
    pub service: Stored<Library>,

    pub page: Signal<Page>,
    pub category: Signal<Option<i64>>,
    pub revision: Signal<u64>,
    pub imported: Signal<HashMap<i64, u64>>,
    pub message: Signal<String>,
    pub busy: Signal<bool>,
    pub import_entry: imports::entry::State,
    pub recovery: imports::recovery::State,
    pub browse: catalog::BrowseState,
    /// Bumped to ask the library's search field for the keyboard focus.
    pub find: Signal<u64>,
    /// The last request a search field took, so one made before the field
    /// existed (from another page) is taken when it appears.
    pub found: Stored<u64>,
    pub reader: reader::navigation::Navigation,
    pub writes: Stored<reader::writes::ReaderWrites>,
    pub owner: Owner,
}
impl App {
    pub fn db(self) -> Library {
        self.service.with(|s| s.clone())
    }
    pub fn navigate(self, page: Page) {
        if self.page.get_untracked() == Page::Library {
            self.browse.save();
        }
        self.show_page(page);
    }
    fn show_page(self, page: Page) {
        self.import_entry.next_intent();
        self.browse.cancel_reveal();
        self.import_entry.setup.set(false);
        self.import_entry.returning.set(false);
        self.import_entry.focus_add.with(|pending| *pending = false);
        self.import_entry.error.set(String::new());
        self.import_entry.checking.set(false);
        self.page.set(page);
    }
    pub fn open_shelf(self, category: Option<i64>) {
        batch(|| {
            self.navigate(Page::Library);
            self.category.set(category);
        });
    }
    pub(crate) fn show_shelf(self, category: i64) {
        batch(|| {
            self.show_page(Page::Library);
            self.category.set(Some(category));
        });
    }
    fn back(self) {
        match self.page.get_untracked() {
            Page::Import => self.navigate(Page::Library),
            Page::ImportRecovery => imports::recovery::back(self),
            _ => reader::navigation::back(self),
        }
    }
    pub fn refresh(self) {
        self.revision.update(|n| *n += 1);
    }
    pub fn job<T: Send + 'static>(
        self,
        f: impl Future<Output = Result<T, String>> + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.message.set("Working…".into());
        let task = run_service(f);
        self.owner.run(|| {
            spawn(async move {
                let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
                self.busy.set(false);
                match result {
                    Ok(value) => {
                        self.message.set(String::new());
                        done(value);
                    }
                    Err(e) => self.message.set(e),
                }
            })
        });
    }
    pub fn local_job<T: Send + 'static>(
        self,
        f: impl Future<Output = Result<T, String>> + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        let owner = Owner::current();
        self.job(f, move |value| {
            if owner.is_live() {
                owner.run(|| done(value))
            } else {
                self.refresh()
            }
        });
    }
    pub fn save<T: Send + 'static>(
        self,
        f: impl Future<Output = Result<T, String>> + Send + 'static,
    ) {
        self.job(f, move |_| {
            self.message.set("Saved".into());
            self.refresh();
        });
    }
    /// [`App::save`], then `then` (close the dialog that saved).
    pub fn save_then<T: Send + 'static>(
        self,
        f: impl Future<Output = Result<T, String>> + Send + 'static,
        then: impl FnOnce() + 'static,
    ) {
        self.local_job(f, move |_| {
            then();
            self.message.set("Saved".into());
            self.refresh();
        });
    }
    /// The latest result of `f`'s future: loaded at once, and again (the
    /// load running dropped) whenever a signal `f` reads changes. `None`
    /// until the first load ends.
    pub fn resource<T: Send + 'static, F>(
        self,
        f: impl Fn() -> F + 'static,
    ) -> Signal<Option<Rc<Result<T, String>>>>
    where
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let out = signal_with(None::<Rc<Result<T, String>>>, SignalEquals::Never);
        effect(move || {
            let task = run_service(f());
            let abort = task.abort_handle();
            cleanup(move || abort.abort());
            spawn(async move {
                match task.await {
                    Err(e) if e.is_cancelled() => {}
                    done => out.set(Some(Rc::new(
                        done.map_err(|e| e.to_string()).and_then(|r| r),
                    ))),
                }
            });
        });
        out
    }
    pub fn load<T: Send + 'static>(
        self,
        f: impl Future<Output = Result<T, String>> + Send + 'static,
        render: impl Fn(&T) -> AnyElement + 'static,
    ) -> AnyElement {
        let result = signal_with(None::<Rc<Result<T, String>>>, SignalEquals::Never);
        let task = run_service(f);
        let abort = task.abort_handle();
        cleanup(move || abort.abort());
        spawn(async move {
            result.set(Some(Rc::new(
                task.await.map_err(|e| e.to_string()).and_then(|r| r),
            )));
        });
        dynamic(move || match result.get().as_deref() {
            None => label("Loading…").into_element(),
            Some(Err(e)) => label(e.clone()).into_element(),
            Some(Ok(data)) => untracked(|| render(data)),
        })
        .into_element()
    }
}

pub fn start(dir: PathBuf, writes: reader::writes::ReaderWrites) -> AnyElement {
    start_with_import_options(dir, writes, imports::entry::ImportOptions::default())
}

pub fn start_with_import_options(
    dir: PathBuf,
    writes: reader::writes::ReaderWrites,
    options: imports::entry::ImportOptions,
) -> AnyElement {
    stored(reader::writes::WindowWriter(writes.clone()));
    let writes = stored(writes);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let open = run_service(async move {
        use biblio_core::commands::settings::settings_get;
        let db = Library::open(dir, move |name, data| {
            let _ = tx.send((name, data));
        })
        .await?;
        let scheme = settings_get(db.clone(), "theme".into())
            .await?
            .unwrap_or_default();
        let palette = settings_get(db.clone(), "design-theme".into())
            .await?
            .unwrap_or_default();
        Ok((db, scheme, palette))
    });
    let ready = signal_with(
        None::<Result<(Library, String, String), String>>,
        SignalEquals::Never,
    );
    spawn(async move {
        ready.set(Some(open.await.map_err(|e| e.to_string()).and_then(|r| r)));
    });
    let batch_changes = signal(0u64);
    let revision = signal(0u64);
    let imported = signal(HashMap::<i64, u64>::new());
    let message = signal(String::new());
    spawn(async move {
        let mut receipts = std::collections::HashMap::new();
        while let Some((name, data)) = rx.recv().await {
            if name == "import-batch-changed" {
                if let Ok(id) = serde_json::from_value::<BatchId>(data["batch"].clone()) {
                    let view = ready.with_untracked(|state| match state {
                        Some(Ok((db, _, _))) => db.imports().snapshot(id),
                        _ => None,
                    });
                    if let Some(view) = view {
                        let count = view
                            .items
                            .iter()
                            .filter(|row| matches!(row.state, AnalysisState::Imported(_)))
                            .count();
                        if count > 0 && receipts.insert(id, count) != Some(count) {
                            imported.update(|changes| {
                                *changes.entry(view.category).or_default() += 1;
                            });
                        }
                    }
                }
                batch_changes.update(|n| *n += 1);
            } else if name.starts_with("remote-") {
                let status = data["status"].as_str().unwrap_or_default();
                message.set(format!(
                    "{} · {}",
                    data["file_name"].as_str().unwrap_or_default(),
                    data["error"].as_str().unwrap_or(status)
                ));
                if status == "success" {
                    revision.update(|n| *n += 1);
                }
            }
        }
    });
    view()
        .w_full()
        .h(move || window().height)
        .child(dynamic(move || match ready.get() {
            None => title("Opening Biblio…").into_element(),
            Some(Err(e)) => stack()
                .p_4()
                .child(title("Could not open the library"))
                .child(label(e))
                .into_element(),
            Some(Ok((db, scheme, palette))) => untracked(|| {
                set_color_scheme(settings::appearance(&scheme));
                provide_context(Palette(signal(palette == "graphite")));
                let recovery = imports::recovery::State::new(&db);
                workspace(App {
                    service: stored(db),
                    browse: catalog::BrowseState::new(),
                    find: signal(0),
                    found: stored(0),
                    page: signal(Page::Library),
                    category: signal(None),
                    revision,
                    imported,
                    message,
                    busy: signal(false),
                    import_entry: imports::entry::State::new(batch_changes, options.clone()),
                    recovery,
                    reader: reader::navigation::Navigation::new(),
                    writes,
                    owner: Owner::current(),
                })
            }),
        }))
        .into_element()
}
/// The window chrome (macOS): the system title bar folds into the app so
/// the rail runs to the top edge under the window controls, and the menu
/// bar carries the app's commands with their shortcuts.
fn chrome(app: App, menu: Signal<bool>) {
    if os() != Os::MacOs {
        return;
    }
    set_title_bar(TitleBarStyle::Hidden, Some(px(52.)));
    let go = move |page: Page| {
        menu.set(false);
        app.navigate(page);
    };
    set_application_menu(vec![
        MenuItem::submenu(
            "Biblio",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                MenuItem::new("Settings…")
                    .shortcut("mod+,")
                    .on_select(move || go(Page::Settings)),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ),
        MenuItem::submenu(
            "File",
            [
                MenuItem::new("Import Files…")
                    .shortcut("mod+i")
                    .on_select(move || {
                        menu.set(false);
                        imports::entry::open(app);
                    }),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Close),
            ],
        ),
        MenuItem::submenu(
            "Edit",
            [
                MenuItem::role(MenuRole::Undo),
                MenuItem::role(MenuRole::Redo),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Cut),
                MenuItem::role(MenuRole::Copy),
                MenuItem::role(MenuRole::Paste),
                MenuItem::role(MenuRole::SelectAll),
                MenuItem::separator(),
                MenuItem::new("Find")
                    .shortcut("mod+f")
                    .on_select(move || find_on_current_page(app, menu)),
            ],
        ),
        MenuItem::submenu(
            "Go",
            [
                MenuItem::new("All Files")
                    .shortcut("mod+1")
                    .on_select(move || {
                        menu.set(false);
                        app.open_shelf(None);
                    }),
                MenuItem::new("Back to Library")
                    .shortcut("mod+[")
                    .on_select(move || {
                        menu.set(false);
                        app.back();
                    }),
                MenuItem::separator(),
                MenuItem::new("Categories").on_select(move || go(Page::Categories)),
                MenuItem::new("Tags").on_select(move || go(Page::Tags)),
                MenuItem::new("Authors").on_select(move || go(Page::Authors)),
                MenuItem::new("Cleanup").on_select(move || go(Page::Cleanup)),
            ],
        ),
        MenuItem::submenu(
            "Window",
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::separator(),
                MenuItem::role(MenuRole::ToggleFullScreen),
            ],
        ),
    ]);
}

/// Opens the library (if elsewhere) and focuses its search field.
fn find(app: App, menu: Signal<bool>) {
    menu.set(false);
    if !matches!(app.page.get_untracked(), Page::Library) {
        app.navigate(Page::Library);
    }
    app.import_entry.next_intent();
    app.browse.cancel_reveal();
    app.find.update(|n| *n += 1);
}

fn find_on_current_page(app: App, menu: Signal<bool>) {
    if matches!(app.page.get_untracked(), Page::Reader(_)) {
        menu.set(false);
        app.reader.find.update(|n| *n += 1);
    } else {
        find(app, menu);
    }
}

fn shortcuts(app: App, menu: Signal<bool>) {
    let go = move |page: Page| {
        menu.set(false);
        app.navigate(page);
    };
    on_key("mod+k", move |_| find(app, menu));
    on_key("mod+f", move |_| find_on_current_page(app, menu));
    on_key("mod+i", move |_| {
        menu.set(false);
        imports::entry::open(app);
    });
    on_key("mod+,", move |_| go(Page::Settings));
    on_key("mod+1", move |_| {
        menu.set(false);
        app.open_shelf(None);
    });
    on_key("mod+[", move |_| {
        menu.set(false);
        app.back();
    });
}

/// The foot of the workspace: what is running, then the latest result.
fn status_bar(app: App) -> View {
    row()
        .min_h(px(28.))
        .px(inset)
        .border_t_1()
        .border_color(rule)
        .bg(paper)
        .child(
            text(move || {
                if app.busy.get() {
                    "Working…".to_owned()
                } else {
                    app.message.get()
                }
            })
            .text_size(px(12.))
            .text_color(secondary)
            .number_of_lines(1)
            .flex_1(),
        )
}

fn workspace(app: App) -> AnyElement {
    app.import_entry.track_configuration(app);
    app.import_entry.track_transfer(app);
    app.recovery.track(app);
    let menu = signal(false);
    shortcuts(app, menu);
    chrome(app, menu);
    let workspace_page = computed(move || match app.page.get() {
        Page::Reader(_) => app.reader.return_page(),
        page => page,
    });
    let workspace = workspace_content(app, menu, workspace_page);
    let pages = nsh_base::nav_stack()
        .w_full()
        .flex_1()
        .min_h_0()
        .child(
            nsh_base::nav_page()
                .key("workspace")
                .header_visible(false)
                .child(workspace),
        )
        .child(dynamic(move || {
            let page = app.page.get();
            app.reader.page_epoch.with(|n| *n += 1);
            match page {
                Page::Reader(id) => Some(untracked(|| reader::navigation::screen(app, id))),
                _ => None,
            }
        }));
    view()
        .w_full()
        .h_full()
        .child(pages)
        .child(imports::results::footer(app))
        .into_element()
}

fn workspace_content(app: App, menu: Signal<bool>, workspace_page: Memo<Page>) -> AnyElement {
    let narrow = computed(compact);
    let page = view().flex_1().min_w_0().min_h_0().child(dynamic(move || {
        let page = workspace_page.get();
        untracked(|| match page {
            Page::Library => catalog::screen(app),
            Page::Reader(_) => unreachable!("the reader has its own navigation page"),
            Page::File(id) => detail::screen(app, id),
            Page::Import => imports::screen(app),
            Page::ImportRecovery => imports::recovery::screen(app),
            Page::Settings => settings::screen(app),
            page => admin::screen(app, page),
        })
    }));
    let main = view()
        .style_with(move |s| {
            if narrow.get() && menu.get() {
                s.hidden()
            } else {
                s
            }
        })
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(page)
        .child(when(
            move || app.busy.get() || !app.message.with(String::is_empty),
            move || status_bar(app),
        ));
    stack()
        .w_full()
        .h_full()
        .gap_0()
        .bg(paper)
        .child(when(
            move || narrow.get(),
            move || {
                row()
                    .justify_between()
                    .bg(rail)
                    .border_b_1()
                    .border_color(rule)
                    .window_drag(true)
                    .min_h(move || band().max(px(44.)))
                    .pl(move || controls() + px(4.))
                    .pr(move || title_bar().right + px(12.))
                    .py_2()
                    .child(wordmark())
                    .child(nav_button(
                        "Navigation",
                        Icon::Menu,
                        move || menu.get(),
                        move || menu.update(|v| *v = !*v),
                    ))
            },
        ))
        .child(
            row()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_stretch()
                .gap_0()
                .child(when(
                    move || !narrow.get() || menu.get(),
                    move || navigation(app, menu, narrow),
                ))
                .child(main),
        )
        .into_element()
}

fn wordmark() -> View {
    row()
        .gap_2()
        .px_2()
        .child(index_mark(true))
        .child(subheading("Biblio").text_size(px(19.)))
}

fn nav_group(name: &str) -> Text {
    caption(name.to_owned())
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(10.))
        .pb(px(6.))
}

fn navigation(app: App, menu: Signal<bool>, narrow: Memo<bool>) -> View {
    let categories = app.resource(move || {
        app.revision.get();
        category_list(app.db())
    });
    let categories = computed(move || {
        categories.with(|result| {
            result
                .as_deref()
                .and_then(|result| result.as_ref().ok())
                .map(|list| {
                    list.iter()
                        .map(|category| (category.id, category.name.clone()))
                        .collect::<Vec<_>>()
                })
        })
    });
    let library = view()
        .gap(px(2.))
        .child(nav_group("Library"))
        .child(nav_item(
            app,
            menu,
            "All files",
            Icon::Library,
            Page::Library,
            None,
        ))
        .child(dynamic(move || {
            let Some(categories) = categories.get() else {
                return caption("Loading…").into_element();
            };
            let mut list = view().gap(px(2.));
            for (id, name) in categories {
                list = list.child(nav_item(
                    app,
                    menu,
                    &name,
                    Icon::Book,
                    Page::Library,
                    Some(id),
                ));
            }
            list.into_element()
        }));
    let group = |name: &str, items: &[(Page, &str, Icon)]| {
        let mut list = view().gap(px(2.)).child(nav_group(name));
        for &(target, caption_text, glyph) in items {
            list = list.child(nav_item(app, menu, caption_text, glyph, target, None));
        }
        list
    };
    let manage = group(
        "Manage",
        &[
            (Page::Categories, "Categories", Icon::Categories),
            (Page::Tags, "Tags", Icon::Tags),
            (Page::Authors, "Authors", Icon::Authors),
            (Page::Cleanup, "Cleanup", Icon::Cleanup),
        ],
    );
    let advanced = group(
        "Advanced",
        &[
            (Page::Schemas, "Schemas", Icon::Schemas),
            (Page::Prompts, "Prompts", Icon::Prompts),
        ],
    );
    let footer = view()
        .px_3()
        .py_3()
        .border_t_1()
        .border_color(rule)
        .child(nav_item(
            app,
            menu,
            "Settings",
            Icon::Settings,
            Page::Settings,
            None,
        ));
    view()
        .test_id("navigation")
        .w(move || {
            if narrow.get() {
                window().width
            } else {
                px(232.)
            }
        })
        .flex_shrink_0()
        .h_full()
        .bg(rail)
        .border_r_1()
        .border_color(rule)
        .child(when(
            move || !narrow.get(),
            move || {
                // The wordmark sits at the foot of the title bar's band,
                // past the window controls.
                row()
                    .flex_shrink_0()
                    .items_end()
                    .window_drag(true)
                    .h(move || {
                        if band() > px(0.) {
                            band() + px(12.)
                        } else {
                            px(56.)
                        }
                    })
                    .pl(move || {
                        if band() > px(0.) {
                            controls() - px(4.)
                        } else {
                            px(20.)
                        }
                    })
                    .pb(px(10.))
                    .child(wordmark())
            },
        ))
        .child(
            scroll().flex_1().min_h_0().child(
                view()
                    .px_3()
                    .pt(move || px(if narrow.get() { 12. } else { 8. }))
                    .pb_4()
                    .gap_6()
                    .child(library)
                    .child(manage)
                    .child(view().h(px(1.)).mx(px(10.)).bg(rule))
                    .child(advanced),
            ),
        )
        .child(footer)
}

fn nav_button(
    name: &str,
    glyph: Icon,
    selected: impl Fn() -> bool + Copy + 'static,
    action: impl Fn() + 'static,
) -> nsh_base::ButtonElement {
    nsh_base::button()
        .accessibility_label(name.to_owned())
        .selected(selected)
        .on_press(action)
        .rounded(px(RADIUS))
        .px(px(10.))
        .min_h(px(32.))
        .min_w_0()
        .justify_center()
        .bg(move || if selected() { tint() } else { clear() })
        .transition_colors()
        .duration(tween(INSTANT))
        .hover(move |s| if selected() { s } else { s.bg(wash) })
        .active(|s| s.bg(rule))
        .focus(|s| s.outline(px(2.)).outline_color(accent))
        .child(
            row()
                .gap_3()
                .min_w_0()
                .child(icon(
                    glyph,
                    move || {
                        if selected() { accent() } else { secondary() }
                    },
                ))
                .child(label(name).number_of_lines(1).style_with(move |s| {
                    if selected() {
                        s.font_weight(FontWeight::MEDIUM).text_color(accent)
                    } else {
                        s.font_weight(FontWeight::NORMAL)
                    }
                })),
        )
}

fn nav_item(
    app: App,
    menu: Signal<bool>,
    name: &str,
    glyph: Icon,
    target: Page,
    category: Option<i64>,
) -> impl IntoElement {
    let selected = move || match (target, app.page.get()) {
        (Page::Library, Page::Library | Page::File(_)) => app.category.get() == category,
        (_, page) => target == page,
    };
    nav_button(name, glyph, selected, move || {
        if target == Page::Library {
            app.open_shelf(category);
        } else {
            app.navigate(target);
        }
        menu.set(false);
    })
}
