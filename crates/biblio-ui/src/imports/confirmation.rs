use super::{import_mode, sources::source_label};
use crate::{
    app::{App, run_service},
    ui::*,
};
use biblio_core::imports::batches::{BatchId, Confirmation, ReviewAction, SubmitScope};
use nsh_core::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct ConfirmImport {
    opened: Signal<bool>,
    busy: Signal<bool>,
    frozen: Stored<Option<Confirmation>>,
    opener: Stored<Option<ElementRef>>,
    owner: Owner,
}

impl ConfirmImport {
    pub(super) fn new() -> Self {
        Self {
            opened: signal(false),
            busy: signal(false),
            frozen: stored(None),
            opener: stored(None),
            owner: Owner::current(),
        }
    }

    pub(super) fn prepare(self, app: App, batch: BatchId, scope: SubmitScope, focus: ElementRef) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        let imports = app.db().imports();
        let intent = app.import_entry.sequence.with(|n| *n);
        let task = run_service(async move { imports.prepare(batch, scope).await });
        app.owner.run(|| {
            spawn(async move {
                let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !self.owner.is_live() {
                    return;
                }
                self.busy.set(false);
                if !app.import_entry.current(intent) {
                    return;
                }
                match result {
                    Ok(confirmation) => {
                        self.opener.with(|opener| *opener = Some(focus));
                        self.frozen.with(|frozen| *frozen = Some(confirmation));
                        self.opened.set(true);
                    }
                    Err(e) => app.import_entry.error.set(e),
                }
            })
        });
    }

    pub(super) fn dialog(self, app: App) -> AnyElement {
        effect(move || {
            if !self.opened.get()
                && let Some(opener) = self.opener.with(Option::take)
            {
                opener.focus();
            }
        });
        modal(
            self.opened,
            || "Confirm import".into(),
            580.,
            move || {
                let Some(confirmation) = self.frozen.with(|frozen| frozen.clone()) else {
                    return view().into_element();
                };
                on_key_with(
                    "escape",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        ..Default::default()
                    },
                    move |_| self.opened.set(false),
                );
                let target = confirmation.target();
                let mode = import_mode(target.mode);
                let batch = confirmation.batch();
                let scope = confirmation.scope();
                let duplicate = matches!(
                    scope,
                    SubmitScope::Reviewed(_, ReviewAction::KeepBoth | ReviewAction::Replace(_))
                );
                let snapshot = if duplicate {
                    app.db().imports().snapshot(batch)
                } else {
                    None
                };
                let mut titles = view().gap_1().test_id("confirmation-files");
                for item in confirmation.items() {
                    titles = titles.child(label(item.title.clone()));
                    if let Some(book) = item.replacement() {
                        let target = super::review::catalog_book_label(book);
                        titles = titles.child(caption(format!("Replace {target}")).selectable(true));
                    }
                    if duplicate {
                        titles = titles.child(
                            caption(source_label(&item.path, snapshot.as_deref())).selectable(true),
                        );
                    }
                }
                let cancel = element_ref();
                spawn(async move {
                    cancel.focus();
                });
                view().gap_4()
                .child(subheading(format!(
                    "{} into {}",
                    counted(confirmation.items().len() as i64, "file", "files"),
                    target.category_name,
                )))
                .child(caption(target.directory.display().to_string()).selectable(true))
                .child(label(mode))
                .child(when(
                    move || matches!(scope, SubmitScope::Reviewed(_, ReviewAction::Replace(_))),
                    move || notice("The new book inherits the existing book's metadata. The previous book is removed after the new one is recorded."),
                ))
                .child(scroll().max_h(px(200.)).child(titles))
                .child(wrap().justify_end().gap_2()
                    .child(button("Cancel", move || self.opened.set(false)).element_ref(&cancel))
                    .child(primary("Confirm import", move || {
                        if self.busy.get_untracked() {
                            return;
                        }
                        self.busy.set(true);
                        let imports = app.db().imports();
                        let confirmation = confirmation.clone();
                        let entry = app.import_entry;
                        let intent = entry.sequence.with(|serial| *serial);
                        entry.submitted.with(|submissions| submissions.insert(batch, intent));
                        let task = run_service(async move { imports.submit(confirmation).await });
                        self.owner.run(|| spawn(async move {
                            let result = task.await;
                            self.busy.set(false);
                            match result {
                                Ok(Ok(_)) => self.opened.set(false),
                                Ok(Err(e)) if e == "IMPORT_TARGET_CHANGED" => {
                                    let focus = self.opener.with(Option::take);
                                    self.opened.set(false);
                                    if let Some(focus) = focus {
                                        self.prepare(app, batch, scope, focus);
                                    }
                                }
                                Ok(Err(e)) => {
                                    self.opened.set(false);
                                    app.import_entry.error.set(e);
                                }
                                Err(error) => {
                                    self.opened.set(false);
                                    app.import_entry.error.set(error.to_string());
                                }
                            }
                        }));
                    })),
                )
                .into_element()
            },
        )
    }
}
