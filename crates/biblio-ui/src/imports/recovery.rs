use crate::{
    app::{App, Page, run_service},
    reader::navigation,
    ui::*,
};
use biblio_core::{
    Library,
    commands::{
        file::manual_import::{
            self, CatalogPhase, RecoveryAction, RecoveryItem, RecoveryScope, RecoveryState,
            RecoveryWork,
        },
        text_open::Entry,
    },
};
use nsh_core::prelude::*;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct State {
    items: Signal<Vec<RecoveryItem>>,
    return_focus: Stored<bool>,
}

impl State {
    pub fn new(db: &Library) -> Self {
        Self {
            items: signal(manual_import::recovery_results(db)),
            return_focus: stored(false),
        }
    }

    pub fn track(self, app: App) {
        effect(move || {
            app.import_entry.changes.get();
            let results = manual_import::recovery_results(&app.db());
            self.items.update(|items| {
                for item in results {
                    if item.actions.contains(&RecoveryAction::CheckAgain) {
                        upsert(items, item);
                    }
                }
            });
        });
    }
}

fn upsert(items: &mut Vec<RecoveryItem>, item: RecoveryItem) {
    if let Some(old) = items.iter_mut().find(|old| old.attempt == item.attempt) {
        *old = item;
    } else {
        items.push(item);
    }
}

pub(crate) fn shelf_entry(app: App) -> AnyElement {
    let state = app.recovery;
    let item_count = computed(move || state.items.with(Vec::len));
    dynamic(move || {
        let count = item_count.get();
        if count == 0 {
            return view().into_element();
        }
        let focus = element_ref();
        if state
            .return_focus
            .with(|returning| std::mem::take(returning))
        {
            spawn(async move {
                focus.focus();
            });
        }
        wrap()
            .px(inset)
            .gap_2()
            .items_center()
            .child(caption(format!(
                "{} to check",
                counted(count as i64, "import result", "import results")
            )))
            .child(
                button("Import recovery", move || {
                    app.navigate(Page::ImportRecovery)
                })
                .element_ref(&focus),
            )
            .into_element()
    })
    .into_element()
}

pub(crate) fn back(app: App) {
    app.recovery
        .return_focus
        .with(|returning| *returning = true);
    app.navigate(Page::Library);
}

pub(crate) fn screen(app: App) -> AnyElement {
    let screen_owner = Owner::current();
    let running = signal(None);
    let error = signal(String::new());
    let header = page_header(
        Icon::Import,
        "Import recovery",
        None,
        Some(small("Back to shelf", move || back(app)).into_element()),
    );
    page(
        header,
        page_scroll(
            760.,
            view()
                .gap_4()
                .child(when(
                    move || !error.with(String::is_empty),
                    move || notice(error.get()),
                ))
                .child(dynamic(move || {
                    let items = app.recovery.items.get();
                    if items.is_empty() {
                        return caption("All interrupted imports have been checked.")
                            .into_element();
                    }
                    let mut list = view().gap_4();
                    for item in items {
                        let name = item
                            .source
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        let id = item.attempt;
                        let mut details = section(format!("{} · {}", item.category_name, name))
                            .child(
                                caption(format!("Source · {}", item.source.display()))
                                    .selectable(true),
                            )
                            .child(
                                caption(format!(
                                    "Target folder · {}",
                                    item.target_directory.display()
                                ))
                                .selectable(true),
                            )
                            .child(label(match item.catalog {
                                CatalogPhase::BeforeRecord => "Catalog record pending".into(),
                                CatalogPhase::NoRecordExpected => {
                                    "Duplicate source disposition".into()
                                }
                                CatalogPhase::Recorded(id) => {
                                    format!("Catalog record #{id} exists")
                                }
                                CatalogPhase::RecordRemoved(id) => {
                                    format!("Catalog record #{id} was removed")
                                }
                            }))
                            .child(notice(state_text(&item.state)));
                        for work in &item.remaining {
                            details = details.child(caption(work_text(work)).selectable(true));
                        }
                        if let RecoveryState::NeedsInspection { paths, .. } = &item.state {
                            for path in paths {
                                details = details
                                    .child(caption(path.display().to_string()).selectable(true));
                            }
                        }
                        let mut actions = wrap().gap_2();
                        let pending = item.actions.contains(&RecoveryAction::CheckAgain);
                        for action in item.actions {
                            actions = match action {
                                RecoveryAction::CheckAgain => actions.child(
                                    button("Check again", move || {
                                        check(
                                            app,
                                            id,
                                            RecoveryScope::Retry(id),
                                            screen_owner,
                                            running,
                                            error,
                                        );
                                    })
                                    .accessibility_label(format!("Check again · {name}"))
                                    .disabled(move || running.get().is_some()),
                                ),
                                RecoveryAction::OpenBook(file_id) => {
                                    let title = name.clone();
                                    actions.child(
                                        button("Open book", move || {
                                            navigation::activate(
                                                app,
                                                file_id,
                                                &title,
                                                Entry::DetailOpen,
                                            );
                                        })
                                        .accessibility_label(format!("Open book · {name}")),
                                    )
                                }
                                RecoveryAction::InspectPaths => actions,
                                RecoveryAction::ConfirmOldBookRemoval(confirmation) => {
                                    let description = format!(
                                        "Keep book #{} and finish removing the previous book #{}.",
                                        confirmation.new_file_id(),
                                        confirmation.old_file_id()
                                    );
                                    actions.child(
                                        confirm(
                                            "Remove previous book",
                                            "Finish replacing the previous book?",
                                            description,
                                            true,
                                            move || {
                                                check(
                                                    app,
                                                    id,
                                                    RecoveryScope::FinishReplacement(
                                                        confirmation.clone(),
                                                    ),
                                                    screen_owner,
                                                    running,
                                                    error,
                                                )
                                            },
                                        )
                                        .disabled(move || running.get().is_some()),
                                    )
                                }
                            };
                        }
                        if !pending {
                            actions = actions.child(small("Close recovery result", move || {
                                manual_import::dismiss_recovery(&app.db(), id);
                                app.recovery
                                    .items
                                    .update(|items| items.retain(|item| item.attempt != id));
                            }));
                        }
                        list = list.child(details.child(actions));
                    }
                    list.into_element()
                })),
        ),
    )
    .into_element()
}

// The returned item belongs to the requested attempt. Another item's recovery
// status stays as it was, even if it uses the same storage volume.
fn check(
    app: App,
    id: Uuid,
    scope: RecoveryScope,
    screen_owner: Owner,
    running: Signal<Option<Uuid>>,
    error: Signal<String>,
) {
    if running.get_untracked().is_some() {
        return;
    }
    running.set(Some(id));
    error.set(String::new());
    let db = app.db();
    let task = run_service(async move {
        let result = manual_import::recover(&db, scope).await;
        let item = manual_import::recovery_results(&db)
            .into_iter()
            .find(|item| item.attempt == id);
        (result, item)
    });
    app.owner.run(|| {
        spawn(async move {
            let result = task.await;
            if let Ok((_, item)) = &result {
                app.recovery.items.update(|items| {
                    if let Some(item) = item {
                        upsert(items, item.clone());
                    } else {
                        items.retain(|item| item.attempt != id);
                    }
                });
                app.refresh();
            }
            // A refreshed result replaces its buttons. The pending state
            // belongs to the screen that also owns the new controls.
            if screen_owner.is_live() {
                running.set(None);
                match result {
                    Ok((Err(reason), _)) => error.set(reason),
                    Err(reason) => error.set(reason.to_string()),
                    Ok((Ok(_), _)) => {}
                }
            }
        })
    });
}

fn state_text(state: &RecoveryState) -> String {
    match state {
        RecoveryState::RolledBack => {
            "Unfinished write cleared. Add the source again to retry.".into()
        }
        RecoveryState::SourceRestored => "The source was restored to its original location.".into(),
        RecoveryState::ReplacementEnded { old_id, reason } => {
            format!("Previous book #{old_id} · {reason}")
        }
        RecoveryState::WaitingForVolume(path) => format!(
            "Reconnect the volume at {} and check again.",
            path.display()
        ),
        RecoveryState::NeedsInspection { reason, .. } => format!("Needs inspection · {reason}"),
        RecoveryState::Imported {
            file_id,
            source_retained,
            warning,
        } => {
            let mut status = format!("Imported as book #{file_id}");
            if let Some(reason) = source_retained {
                status.push_str(&format!(" · source retained\n{reason}"));
            }
            if let Some(warning) = warning {
                status.push_str(&format!("\n{warning}"));
            }
            status
        }
    }
}

fn work_text(work: &RecoveryWork) -> String {
    match work {
        RecoveryWork::Artifact(path) => format!("Check import output · {}", path.display()),
        RecoveryWork::CleanSource(path) => format!("Finish source cleanup · {}", path.display()),
        RecoveryWork::InspectIsolatedSource(path) => {
            format!("Check isolated source · {}", path.display())
        }
        RecoveryWork::RestoreSource(path) => format!("Restore source · {}", path.display()),
        RecoveryWork::VerifyPreviousBook { old, new } => {
            format!("Verify previous book #{old} and replacement #{new}")
        }
        RecoveryWork::RemotePart(part) => {
            let detail = part.detail.as_deref().unwrap_or_default();
            format!(
                "Part {} · {} · {}\n{detail}",
                part.index + 1,
                part.state,
                part.object
            )
        }
    }
}
