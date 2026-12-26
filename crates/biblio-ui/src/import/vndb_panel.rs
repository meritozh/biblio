//! The VNDB match panel of v0.10.1's `ProcessingPipelineParts`, shown for
//! schemas whose `vndb` pipeline step is on (galgame's, by migration v7):
//! searches VNDB with the file's name on mount, lets the user search
//! again, and on a pick fills the title, the cover and the developer.

use super::ImportController;
use super::state::FileItem;
use crate::components::MetadataFormValues;
use crate::runtime::backend;
use crate::ui::{self, BtnSize, Variant};
use biblio_core::commands::vndb::{VNDB_ID_METADATA_KEY, vndb_fetch_cover, vndb_search};
use nsh_base::{button, theme};
use nsh_core::{element::ImageSrc, prelude::*};

/// A VNDB candidate (`VndbCandidate`).
#[derive(Clone, PartialEq, Debug)]
struct Candidate {
    id: String,
    title: String,
    alttitle: Option<String>,
    image_url: Option<String>,
    thumbnail: Option<String>,
    released: Option<String>,
    developers: Vec<String>,
}

impl Candidate {
    /// The alt title when it has one, else the title.
    fn shown_title(&self) -> String {
        match self.alttitle.as_deref().map(str::trim) {
            Some(alt) if !alt.is_empty() => alt.to_owned(),
            _ => self.title.clone(),
        }
    }
}

fn apply_candidate_fields(next: &mut MetadataFormValues, c: &Candidate) {
    let title = c.shown_title().trim().to_owned();
    if !title.is_empty() {
        next.display_name = title;
    }
    let vndb_id = c.id.trim();
    if !vndb_id.is_empty() {
        next.set_metadata(VNDB_ID_METADATA_KEY, vndb_id.to_owned(), "text");
    }
}

/// `VndbThumb`: the cover fetched through the core, a dashed box while it
/// loads or without one.
fn thumb(url: Option<String>) -> View {
    let src = signal(None::<String>);
    if let Some(url) = url {
        backend().run(
            move |_| vndb_fetch_cover(url),
            move |c| src.set(Some(format!("data:{};base64,{}", c.mime_type, c.data))),
            |_| {},
        );
    }
    view().child(
        when(
            move || src.with(Option::is_some),
            move || {
                image(move || ImageSrc::from(src.get().unwrap_or_default()))
                    .h_14()
                    .w_10()
                    .object_fit(ResizeMode::Cover)
                    .rounded_md()
                    .border_1()
                    .border_color(move || theme().border)
            },
        )
        .otherwise(|| {
            view()
                .h_14()
                .w_10()
                .rounded_md()
                .border_1()
                .border_dashed()
                .border_color(move || theme().border)
        }),
    )
}

/// `GalgameVndbPanel` for the item at `path`.
pub(super) fn vndb_panel(ctrl: ImportController, path: String, item: ReadSignal<FileItem>) -> View {
    let owner = Owner::current();
    let backend = backend();
    let initial = item.with_untracked(|i| {
        if i.form_values.display_name.is_empty() {
            i.prepared
                .as_ref()
                .map(|p| p.file_name.clone())
                .unwrap_or_default()
        } else {
            i.form_values.display_name.clone()
        }
    });
    let query = signal(initial);
    let candidates = signal(None::<Vec<Candidate>>);
    let searching = signal(false);
    let error = signal(None::<String>);
    let applying = signal(None::<String>);
    let apply_seq = stored(0_u64);

    let run_search = move |q: String| {
        apply_seq.with(|n| *n += 1);
        applying.set(None);
        let trimmed = q.trim().to_owned();
        if trimmed.is_empty() {
            candidates.set(Some(Vec::new()));
            return;
        }
        batch(|| {
            searching.set(true);
            error.set(None);
        });
        owner.run(|| {
            backend.run(
                move |_| vndb_search(trimmed),
                move |found| {
                    let list = found
                        .into_iter()
                        .map(|c| Candidate {
                            id: c.id,
                            title: c.title,
                            alttitle: c.alttitle,
                            image_url: c.image_url,
                            thumbnail: c.thumbnail,
                            released: c.released,
                            developers: c.developers,
                        })
                        .collect();
                    batch(|| {
                        candidates.set(Some(list));
                        searching.set(false);
                    });
                },
                move |e| {
                    batch(|| {
                        error.set(Some(e));
                        candidates.set(Some(Vec::new()));
                        searching.set(false);
                    });
                },
            )
        });
    };
    // Once, on mount.
    run_search(query.get_untracked());

    let apply = move |c: Candidate| {
        let seq = apply_seq.with(|n| {
            *n += 1;
            *n
        });
        applying.set(Some(c.id.clone()));
        let mut next: MetadataFormValues = item.with_untracked(|i| i.form_values.clone());
        apply_candidate_fields(&mut next, &c);
        let cover = c
            .image_url
            .clone()
            .map(|url| backend.call(move |_| vndb_fetch_cover(url)));
        let developer = c.developers.first().map(|d| d.trim().to_owned());
        let path = path.clone();
        owner.run(|| {
            spawn(async move {
                if let Some(cover) = cover {
                    match cover.await {
                        Ok(cover) => {
                            next.cover_data = Some(cover.data);
                            next.cover_mime_type = Some(cover.mime_type);
                            next.cover_removed = false;
                            next.staged_cover_path = None;
                        }
                        Err(e) => log::error!("VNDB cover fetch failed: {e}"),
                    }
                }
                if !apply_seq.with(|n| *n == seq) {
                    return;
                }
                ctrl.form_change(&path, next);
                if let Some(dev) = developer.filter(|d| !d.is_empty()) {
                    ctrl.approve_suggested_author(path, dev);
                }
                applying.set(None);
            })
        });
    };

    view()
        .gap_2()
        .child(
            text("VNDB match")
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    ui::text_field(query)
                        .h_8()
                        .flex_1()
                        .placeholder("Search VNDB by title…")
                        .on_submit(move |_: &str| run_search(query.get_untracked())),
                )
                .child(
                    ui::btn(Variant::Outline, BtnSize::Sm)
                        .disabled(searching)
                        .on_press(move || run_search(query.get_untracked()))
                        .child(
                            when(searching, || ui::spinner())
                                .otherwise(|| ui::btn_label("Search", BtnSize::Sm)),
                        ),
                ),
        )
        .child(when(
            move || error.with(Option::is_some),
            move || {
                text(move || format!("VNDB error: {}", error.get().unwrap_or_default()))
                    .text_xs()
                    .text_color(move || theme().destructive)
            },
        ))
        .child(when(
            move || {
                candidates.with(|c| c.as_ref().is_some_and(Vec::is_empty))
                    && !searching.get()
                    && error.with(Option::is_none)
            },
            || {
                text("No matches — edit the title and search again, or fill metadata manually below.")
                    .text_xs()
                    .text_color(move || theme().muted_foreground)
            },
        ))
        .child(
            view().gap(px(6.0)).child(each(
                move || candidates.get().unwrap_or_default(),
                |c: &Candidate| c.id.clone(),
                move |c, _| {
                    let c = c.get_untracked();
                    let mine = c.id.clone();
                    let busy = mine.clone();
                    let sub = [c.released.clone(), c.developers.first().cloned()]
                        .into_iter()
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let alt = c
                        .alttitle
                        .as_deref()
                        .is_some_and(|a| !a.trim().is_empty())
                        .then(|| c.title.clone());
                    let picked = c.clone();
                    let apply = apply.clone();
                    button()
                        .disabled(move || applying.with(Option::is_some))
                        .on_press(move || apply(picked.clone()))
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .rounded_md()
                        .border_1()
                        .border_color(move || theme().border)
                        .p_2()
                        .hover(|s| s.bg(move || theme().muted.opacity(0.5)))
                        .disabled_style(|s| s.opacity(0.5))
                        .accessibility_label(c.shown_title())
                        .child(thumb(c.thumbnail.clone().or(c.image_url.clone())))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    text(c.shown_title())
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .truncate(),
                                )
                                .child(alt.map(|t| {
                                    text(t)
                                        .text_xs()
                                        .truncate()
                                        .text_color(move || theme().muted_foreground)
                                }))
                                .child(
                                    text(if sub.is_empty() { "—".to_owned() } else { sub })
                                        .text_xs()
                                        .truncate()
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(when(
                            move || applying.with(|a| a.as_deref() == Some(busy.as_str())),
                            || ui::spinner(),
                        ))
                },
            )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_candidate_fields_sets_title_and_persists_vndb_id() {
        let mut values = MetadataFormValues::default();
        let c1 = Candidate {
            id: " v17 ".into(),
            title: "Ever17".into(),
            alttitle: Some("Ever17 -the out of infinity-".into()),
            image_url: None,
            thumbnail: None,
            released: None,
            developers: vec![],
        };
        apply_candidate_fields(&mut values, &c1);
        assert_eq!(values.display_name, "Ever17 -the out of infinity-");
        assert_eq!(values.metadata_value(VNDB_ID_METADATA_KEY), "v17");

        // Switching to another candidate replaces display_name and updates vndb_id cleanly.
        let c2 = Candidate {
            id: "v3144".into(),
            title: "素晴らしき日々".into(),
            alttitle: None,
            image_url: None,
            thumbnail: None,
            released: None,
            developers: vec![],
        };
        apply_candidate_fields(&mut values, &c2);
        assert_eq!(values.display_name, "素晴らしき日々");
        assert_eq!(values.metadata_value(VNDB_ID_METADATA_KEY), "v3144");
        assert_eq!(
            values
                .metadata
                .iter()
                .filter(|m| m.key == VNDB_ID_METADATA_KEY)
                .count(),
            1
        );
    }
}
