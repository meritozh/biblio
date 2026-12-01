use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
enum Bucket {
    Review,
    Ready,
    Failed,
}

pub(in crate::imports) fn queue(app: App) -> AnyElement {
    let tab = signal(Bucket::Ready);
    let editing = signal(None::<String>);
    let bucket = move |p: &FilePreparedImport| {
        if p.duplicate_of.is_some() || app.import.partial.with(|set| set.contains(&p.path)) {
            Bucket::Review
        } else {
            Bucket::Ready
        }
    };
    let list =
        dynamic(move || {
            let tab = tab.get();
            if tab == Bucket::Failed {
                let mut list = stack();
                for (path, message) in app.import.failed.get() {
                    list = list.child(wrap().child(note(format!("{path} · {message}"))).child(
                        small("Retry analysis", move || {
                            super::super::receive(app, vec![path.clone()])
                        }),
                    ));
                }
                return list.into_element();
            }
            let mut list = view().gap_1();
            for item in app.pending.get().iter().filter(|p| bucket(p) == tab) {
                let path = stored(item.path.clone());
                list = list.child(
                    row()
                        .child(tick(
                            format!("Select {}", item.file_name),
                            move || app.import.selected.with(|s| s.contains(&path.get())),
                            move || {
                                app.import.selected.update(|s| {
                                    let p = path.get();
                                    if !s.remove(&p) {
                                        s.insert(p);
                                    }
                                })
                            },
                        ))
                        .child(ghost(&item.display_name, move || {
                            editing.set(Some(path.get()))
                        })),
                );
            }
            list.into_element()
        });
    let current = computed(move || {
        let wanted = editing.get();
        let tab = tab.get();
        app.pending.with(|items| {
            let mut matching = items.iter().filter(|p| bucket(p) == tab);
            matching
                .clone()
                .find(|p| Some(&p.path) == wanted.as_ref())
                .or_else(|| matching.next())
                .map(|p| p.path.clone())
        })
    });
    let mut tabs = wrap();
    for (value, name) in [
        (Bucket::Review, "Review"),
        (Bucket::Ready, "Ready"),
        (Bucket::Failed, "Failed"),
    ] {
        tabs = tabs
            .child(
                control(name, Variant::Ghost, ButtonSize::Sm, None, move || {
                    tab.set(value)
                })
                .selected(move || tab.get() == value)
                .bg(move || if tab.get() == value { tint() } else { clear() }),
            )
            .child(count_caption(move || {
                if value == Bucket::Failed {
                    app.import.failed.with(BTreeMap::len)
                } else {
                    app.pending
                        .with(|v| v.iter().filter(|p| bucket(p) == value).count())
                }
                .to_string()
            }));
    }
    stack()
        .child(tabs)
        .child(list)
        .child(
            wrap()
                .child(ghost("Select all ready", move || {
                    app.import.selected.set(app.pending.with_untracked(|v| {
                        v.iter()
                            .filter(|p| bucket(p) == Bucket::Ready)
                            .map(|p| p.path.clone())
                            .collect()
                    }))
                }))
                .child(ghost("Clear selection", move || {
                    app.import.selected.set(BTreeSet::new())
                }))
                .child(
                    primary("Import selected", move || submit(app)).disabled(move || {
                        app.busy.get() || app.import.selected.with(BTreeSet::is_empty)
                    }),
                ),
        )
        .child(dynamic(move || {
            current
                .get()
                .and_then(|p| {
                    app.pending
                        .with_untracked(|v| v.iter().find(|i| i.path == p).cloned())
                })
                .map(|item| untracked(|| screen(app, item)))
        }))
        .into_element()
}

fn submit(app: App) {
    let selected = app.import.selected.get_untracked();
    let all = app.pending.get_untracked();
    let mut names = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for item in &all {
        let d = Draft::read(app, item);
        let key = (
            d.values.category_id,
            d.values.display_name.trim().to_lowercase(),
        );
        if !names.insert(key.clone()) {
            duplicates.insert(key);
        }
    }
    let mut work = Vec::new();
    for item in all.into_iter().filter(|p| selected.contains(&p.path)) {
        let draft = Draft::read(app, &item);
        if item.duplicate_of.is_some()
            || duplicates.contains(&(
                draft.values.category_id,
                draft.values.display_name.trim().to_lowercase(),
            ))
        {
            app.message.set(format!(
                "Review the duplicate “{}” before importing the selection.",
                draft.values.display_name
            ));
            return;
        }
        let root = app.roots.with(|r| r.get(&item.path).cloned());
        work.push((draft, item, root));
    }
    let db = app.db();
    let n = work.len();
    if n == 0 {
        return;
    }
    ask(
        format!("Import {}?", counted(n as i64, "file", "files")),
        "The selected files will be added using the configured import mode.",
        "Import",
        false,
        move || {
            app.job(
                async move {
                    let mut done = Vec::new();
                    let mut issues = Vec::new();
                    for (draft, item, root) in work {
                        let path = item.path.clone();
                        match draft.commit(db.clone(), item, None, root).await {
                            Ok(warning) => {
                                done.push(path);
                                issues.extend(warning);
                            }
                            Err(e) => issues.push(format!("{path} · {e}")),
                        }
                    }
                    Ok((done, issues))
                },
                move |(done, issues)| {
                    let count = done.len();
                    for path in done {
                        remove(app, &path);
                    }
                    app.refresh();
                    app.message.set(
                        format!("{count} imported {}", issues.join("\n"))
                            .trim_end()
                            .to_owned(),
                    );
                },
            )
        },
    );
}
