//! The built-in Japanese-first Manga Reader over the whole window.

mod controls;
mod pages_panel;
mod scrubber;
mod session;
mod stage;
mod toolbar;

use super::navigation::{OpenStatus, Opened, ReaderNav, failed, waiting, watch_copy};
use nsh_core::prelude::*;

pub(in crate::reader) use controls::settings_section;

/// Full-window manga reader flow: waits for any remote download, opens the
/// archive, and mounts the reading stage.
pub(super) fn screen(nav: ReaderNav, opened: Opened, retry: Signal<u64>) -> AnyElement {
    let title = opened.title.clone();
    dynamic(move || {
        retry.get();
        let opened = opened.clone();
        let title = title.clone();
        untracked(move || copy_screen(nav, opened, title, retry))
    })
    .into_element()
}

fn copy_screen(
    nav: ReaderNav,
    opened: Opened,
    title: String,
    retry: Signal<u64>,
) -> AnyElement {
    let id = opened.id;
    let status = watch_copy(nav, &opened, retry);
    dynamic(move || match &*status.get() {
        OpenStatus::Waiting(stage) => view()
            .flex_1()
            .min_h(px(0.0))
            .child(toolbar::minimal_header(nav, title.clone()))
            .child(waiting(stage))
            .into_element(),
        OpenStatus::Failed(error) => view()
            .flex_1()
            .min_h(px(0.0))
            .child(toolbar::minimal_header(nav, title.clone()))
            .child(failed(error.clone(), nav, retry))
            .into_element(),
        OpenStatus::Ready(path) => {
            let path = path.clone();
            let title = title.clone();
            untracked(|| session::screen(nav, id, title, path, retry))
        }
    })
}
