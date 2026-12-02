//! `model::file_store::use_view` on the real engine: it fetches on mount,
//! on a key change and on `refresh_active_view`, drops a stale result, and
//! shows single-row patches without a fetch.

use biblio_ui::model::{
    FileEntry,
    file_store::{ViewFetcherResult, provide_file_store, use_view},
};
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use std::time::Duration;

fn row(id: i64) -> FileEntry {
    FileEntry {
        id,
        display_name: format!("File {id}"),
        file_status: "available".into(),
        ..FileEntry::default()
    }
}

fn press(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button().on_press(on_press).p_2().child(text(label))
}

#[component]
fn Harness() -> impl IntoElement {
    let store = provide_file_store();
    let page = signal(1_i64);
    let calls = signal(0_i64);
    let handle = use_view(
        move || format!("page::{}", page.get()),
        move || {
            calls.update(|n| *n += 1);
            let call = calls.get();
            let page = page.get();
            async move {
                // The first fetch is slow; a reload started meanwhile wins.
                if call == 1 {
                    timer(Duration::from_millis(400)).await;
                }
                Ok(ViewFetcherResult {
                    files: vec![row(page * 100 + call), row(page * 100 + 50)],
                    total: 10 + call,
                })
            }
        },
    );
    view()
        .gap_2()
        .child(text(move || {
            let names: Vec<String> = handle
                .ids()
                .into_iter()
                .map(|id| store.file(id).map(|f| f.display_name).unwrap_or_default())
                .collect();
            format!("shown {} of {}", names.join(", "), handle.total())
        }))
        .child(text(move || format!("loading {}", handle.loading())))
        .child(press("Refresh", move || store.refresh_active_view()))
        .child(press("Next page", move || page.update(|p| *p += 1)))
        .child(press("Rename", move || {
            store.patch_file(250, |f| f.display_name = "Renamed".into())
        }))
        .child(press("More", move || {
            handle.append_more(ViewFetcherResult {
                files: vec![row(999)],
                total: 99,
            })
        }))
}

#[test]
fn use_view_fetches_reloads_and_follows_patches() -> Result<(), String> {
    let mut app =
        Headless::start(EngineConfig::new(Root::of::<Harness>())).map_err(|e| e.to_string())?;
    app.wait_for("loading true")?;
    // A refresh during the slow first fetch: only the second result lands.
    app.press("Refresh")?;
    app.wait_for("shown File 102, File 150 of 12")?;
    app.wait_for("loading false")?;
    app.wait(Duration::from_millis(500))?;
    assert!(app.shows("shown File 102, File 150 of 12"));

    app.press("Next page")?;
    app.wait_for("shown File 203, File 250 of 13")?;
    app.press("Rename")?;
    app.wait_for("shown File 203, Renamed of 13")?;
    app.press("More")?;
    app.wait_for("shown File 203, Renamed, File 999 of 99")?;
    Ok(())
}
