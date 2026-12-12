//! v0.10.0's `ImportModeSetting`: whether imports move or copy files into
//! storage. v0.10.0 mounted it nowhere; its Debug section draws the same
//! block, which [`super::debug`] shows through [`block`].

use super::{heading, loading};
use crate::runtime::backend;
use biblio_core::commands::settings::{settings_get, settings_set};
use nsh_base::theme;
use nsh_core::prelude::*;

/// `import_mode`'s values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Move,
    Copy,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Mode::Move => "move",
            Mode::Copy => "copy",
        }
    }
}

/// The Import Behavior block: its "Loading...", then Move and Copy with the
/// line that says what the chosen one does.
pub fn block() -> AnyElement {
    let backend = backend();
    let mode = signal(Mode::Move);
    let is_loading = signal(true);

    backend.run(
        |lib| settings_get(lib, "import_mode".into()),
        move |value| {
            batch(|| {
                if value.as_deref() == Some("copy") {
                    mode.set(Mode::Copy);
                }
                is_loading.set(false);
            })
        },
        move |e| {
            log::warn!("settings_get(import_mode) failed: {e}");
            is_loading.set(false);
        },
    );

    let choose = move |next: Mode| {
        mode.set(next);
        backend.run(
            move |lib| settings_set(lib, "import_mode".into(), next.key().into()),
            |()| {},
            |e| log::error!("settings_set(import_mode) failed: {e}"),
        );
    };

    when(is_loading, || loading(60.0))
        .otherwise(move || {
            view()
                .gap_3()
                .child(heading(
                    "Import Behavior",
                    "Choose whether to move or copy files into the storage folder",
                ))
                .child(crate::ui::segmented(
                    "Import behavior",
                    vec![
                        crate::ui::Segment::new(Mode::Move.key(), "Move"),
                        crate::ui::Segment::new(Mode::Copy.key(), "Copy"),
                    ],
                    move || mode.get().key(),
                    move |key| {
                        choose(if key == Mode::Copy.key() {
                            Mode::Copy
                        } else {
                            Mode::Move
                        })
                    },
                ))
                .child(
                    text(move || match mode.get() {
                        Mode::Move => "Files are moved into storage. The original is removed.",
                        Mode::Copy => "Files are copied into storage. The original stays in place.",
                    })
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
                )
        })
        .into_element()
}
