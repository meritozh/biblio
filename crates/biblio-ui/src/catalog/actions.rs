//! Shared file commands for a card, a table row and a Lucky pick.
use super::*;
use crate::reader::navigation;
use biblio_core::commands::{cache, remote, text_open::Entry};
use nsh_core::element::desktop::MenuItem;

#[derive(Clone, Copy)]
struct RemoteEnabled(Memo<bool>);

pub(super) fn watch_remote(app: App) -> Memo<bool> {
    let config = app.resource(move || {
        app.revision.get();
        remote::remote_config_get(app.db())
    });
    let enabled = computed(move || matches!(config.get().as_deref(),Some(Ok(c)) if c.enabled));
    provide_context(RemoteEnabled(enabled));
    enabled
}

struct Action {
    name: &'static str,
    glyph: Icon,
    run: Rc<dyn Fn()>,
}
impl Action {
    fn new(name: &'static str, glyph: Icon, run: impl Fn() + 'static) -> Self {
        Self {
            name,
            glyph,
            run: Rc::new(run),
        }
    }
    fn item(self) -> AnyElement {
        if self.name == "Delete file" {
            menu_danger(self.name, self.glyph, move || (self.run)()).into_element()
        } else {
            menu_item(self.name, Some(self.glyph), move || (self.run)()).into_element()
        }
    }
}

fn commands(
    app: App,
    file: &FileListItem,
    selection: Selection,
    remote_enabled: bool,
) -> Vec<Action> {
    let id = file.id;
    let title = file.display_name.clone();
    let name = title.clone();
    let favorite = file.is_favorite;
    let path = file.path.clone();
    let remote_file = file.storage_kind.as_deref() == Some("remote");
    let cached = file.local_cache_path.clone();
    let local = cached
        .clone()
        .or_else(|| (!remote_file).then(|| path.clone()));
    let mut items = Vec::new();
    if local.is_some() {
        items.push(Action::new("Open file", Icon::Open, move || {
            navigation::activate(app, id, &title, Entry::DetailOpen)
        }));
    }
    items.extend([
        Action::new("Edit file", Icon::Edit, move || app.editor.show(id)),
        Action::new("View details", Icon::Book, move || {
            navigation::details(app, id)
        }),
        Action::new(
            if favorite { "Unfavorite" } else { "Favorite" },
            Icon::Star,
            move || {
                app.save(file::update_favorite::file_set_favorite(
                    app.db(),
                    id,
                    !favorite,
                ))
            },
        ),
        Action::new("Copy path", Icon::Copy, move || {
            set_clipboard(path.clone());
            app.message.set("Path copied".into());
        }),
    ]);
    if let Some(local) = local {
        items.push(Action::new("Show in folder", Icon::Reveal, move || {
            detail::reveal_in_folder(app, local.clone())
        }));
    }
    if cached.is_some() {
        items.push(Action::new("Clear cached file", Icon::Trash, move || {
            ask(
                "Clear the cached copy?",
                "The remote copy stays available.",
                "Clear cached file",
                false,
                move || app.save(cache::cache_clear(app.db(), id)),
            )
        }));
    }
    if remote_enabled && !app.transfers.active(id) {
        if remote_file && cached.is_none() {
            items.push(Action::new("Download", Icon::Download, move || {
                app.job(
                    remote::file_download_from_remote(app.db(), vec![id]),
                    |_| {},
                )
            }));
        } else if crate::selection::Eligible::Upload.accepts(app, file) {
            items.push(Action::new(
                "Move to Baidu Netdisk",
                Icon::Upload,
                move || {
                    ask(
                        "Move this file to Baidu Netdisk?",
                        "Biblio encrypts and uploads the file, then removes its local copy.",
                        "Move to Baidu Netdisk",
                        false,
                        move || app.job(remote::file_upload_to_remote(app.db(), vec![id]), |_| {}),
                    )
                },
            ));
        }
    }
    items.push(Action::new(
        if selection.ids.with_untracked(|s| s.contains(&id)) {
            "Deselect"
        } else {
            "Select"
        },
        Icon::Select,
        move || {
            selection.active.set(true);
            selection.toggle(id);
        },
    ));
    items.push(Action::new("Delete file", Icon::Trash, move || {
        detail::delete_file(app, id, &name)
    }));
    items
}

pub(super) fn remote_enabled() -> bool {
    use_context::<RemoteEnabled>().is_some_and(|r| r.0.get())
}

pub(super) fn native(app: App, file: &FileListItem, selection: Selection) -> Vec<MenuItem> {
    let remote = use_context::<RemoteEnabled>().is_some_and(|r| r.0.get_untracked());
    commands(app, file, selection, remote)
        .into_iter()
        .map(|a| MenuItem::new(a.name).on_select(move || (a.run)()))
        .collect()
}

pub(super) fn button(app: App, file: &FileListItem, selection: Selection) -> AnyElement {
    let enabled = remote_enabled();
    menu(
        trigger(
            &format!("Actions for {}", file.display_name),
            Some(Icon::More),
            false,
            false,
        )
        .bg(sheet),
    )
    .align(Align::End)
    .children(
        commands(app, file, selection, enabled)
            .into_iter()
            .map(Action::item)
            .collect::<Vec<_>>(),
    )
    .into_element()
}

pub(super) fn context(
    app: App,
    file: &FileListItem,
    selection: Selection,
    body: View,
) -> AnyElement {
    let enabled = remote_enabled();
    context_menu(body)
        .children(
            commands(app, file, selection, enabled)
                .into_iter()
                .map(Action::item)
                .collect::<Vec<_>>(),
        )
        .into_element()
}
