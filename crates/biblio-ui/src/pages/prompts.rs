//! The Prompts page: v0.10.0's `routes/prompts.tsx`. Lists every prompt
//! with its schema and step, creates, edits and deletes them, and marks
//! the active one of each `(schema, step)` bucket.

use crate::{
    errors::translate_error,
    model::category_schema::{all_schemas, coerce_schema_slug, prompt_steps_for, schema_label},
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, ActionDialog, BadgeVariant, BtnSize, Icon, Variant},
};
use biblio_core::commands::prompts::{
    Prompt, PromptCreate, prompt_create, prompt_delete, prompt_list, prompt_set_default,
    prompt_update,
};
use nsh_base::{radio_group, theme};
use nsh_core::prelude::*;

/// `STEP_LABEL`: the step's word on a prompt's badge.
pub fn step_badge_label(step: &str) -> &str {
    match step {
        "filename" => "filename",
        "content" => "content",
        "cover_pick" => "cover",
        "filename_folder" => "folder filename",
        other => other,
    }
}

/// `promptHelpText`: what runs with a prompt of `slug` and `step`.
pub fn prompt_help_text(slug: &str, step: &str) -> &'static str {
    match (slug, step) {
        ("novel", "content") => {
            "Categories, tags, and authors from your library are automatically appended at runtime."
        }
        ("novel", "filename") => {
            "Filename extraction has no runtime context — this prompt is used verbatim."
        }
        ("comic", "filename") => {
            "Used for comic archive filenames (.zip / .cbz / .rar / .cbr). No runtime context appended."
        }
        ("comic", "filename_folder") => {
            "Used for comic folder names. Author is taken from the parent folder separately, so this prompt does not extract authors. No runtime context appended."
        }
        _ => {
            "Used to rank candidate cover filenames inside a comic archive. No runtime context appended."
        }
    }
}

/// `truncateText`: the first `max` characters and `...` when longer.
pub fn truncate_text(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some((cut, _)) => format!("{}...", &text[..cut]),
    }
}

/// The page's state (`PromptsPage`'s `useState`s).
#[derive(Clone, Copy)]
struct Page {
    /// The page's owner: the tasks its dialogs start outlive the dialogs.
    owner: Owner,
    app: AppState,
    backend: Backend,
    prompts: Signal<Vec<Prompt>>,
    loading: Signal<bool>,
    create_open: Signal<bool>,
    edit_open: Signal<bool>,
    new_name: Signal<String>,
    new_content: Signal<String>,
    /// `newPromptForm`: `(schemaSlug, step)`.
    new_slug: Signal<String>,
    new_step: Signal<String>,
    saving: Signal<bool>,
    editing: Signal<Option<Prompt>>,
    edit_name: Signal<String>,
    edit_content: Signal<String>,
    delete_open: Signal<bool>,
    deleting_prompt: Signal<Option<Prompt>>,
    deleting: Signal<bool>,
}

impl Page {
    fn new() -> Self {
        Self {
            owner: Owner::current(),
            app: app(),
            backend: backend(),
            prompts: signal(Vec::new()),
            loading: signal(true),
            create_open: signal(false),
            edit_open: signal(false),
            new_name: signal(String::new()),
            new_content: signal(String::new()),
            new_slug: signal("novel".to_owned()),
            new_step: signal("content".to_owned()),
            saving: signal(false),
            editing: signal(None),
            edit_name: signal(String::new()),
            edit_content: signal(String::new()),
            delete_open: signal(false),
            deleting_prompt: signal(None),
            deleting: signal(false),
        }
    }

    /// `loadPrompts`.
    fn load(self) {
        self.loading.set(true);
        let backend = self.backend;
        self.owner.run(|| {
            backend.run(
                |lib| prompt_list(lib, None, None),
                move |list| {
                    batch(|| {
                        self.prompts.set(list);
                        self.loading.set(false);
                    })
                },
                move |e| {
                    log::error!("prompt_list failed: {e}");
                    self.loading.set(false);
                },
            )
        });
    }

    /// `isValidStep`.
    fn is_valid_step(self, slug: &str, step: &str) -> bool {
        self.app.schemas.with(|s| {
            prompt_steps_for(s, Some(slug))
                .iter()
                .any(|e| e.step == step)
        })
    }

    /// The help line of a prompt of `slug` (coerced) and `step`.
    fn help(self, slug: Option<&str>, step: &str) -> &'static str {
        let slug = self.app.schemas.with(|s| coerce_schema_slug(s, slug));
        prompt_help_text(&slug, step)
    }

    /// `handleCreate`.
    fn create(self) {
        let name = self.new_name.get_untracked();
        let content = self.new_content.get_untracked();
        if name.trim().is_empty() || content.trim().is_empty() {
            return;
        }
        self.saving.set(true);
        let payload = PromptCreate {
            name: name.trim().to_owned(),
            content: content.trim().to_owned(),
            schema_slug: self.new_slug.get_untracked(),
            step: self.new_step.get_untracked(),
        };
        let result = self.backend.call(move |lib| prompt_create(lib, payload));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        batch(|| {
                            self.create_open.set(false);
                            self.new_name.set(String::new());
                            self.new_content.set(String::new());
                            self.new_slug.set("novel".to_owned());
                            self.new_step.set("content".to_owned());
                        });
                        self.load();
                    }
                    Err(e) => {
                        log::error!("Failed to create prompt: {e}");
                        ui::alert(format!("Failed to create prompt: {}", translate_error(&e)));
                    }
                }
                self.saving.set(false);
            })
        });
    }

    /// `handleStartEdit`.
    fn start_edit(self, prompt: Prompt) {
        batch(|| {
            self.edit_name.set(prompt.name.clone());
            self.edit_content.set(prompt.content.clone());
            self.editing.set(Some(prompt));
            self.edit_open.set(true);
        });
    }

    /// `handleSaveEdit`.
    fn save_edit(self) {
        let Some(editing) = self.editing.get_untracked() else {
            return;
        };
        let name = self.edit_name.get_untracked();
        let content = self.edit_content.get_untracked();
        if name.trim().is_empty() || content.trim().is_empty() {
            return;
        }
        self.saving.set(true);
        let payload = PromptCreate {
            name: name.trim().to_owned(),
            content: content.trim().to_owned(),
            schema_slug: self
                .app
                .schemas
                .with_untracked(|s| coerce_schema_slug(s, editing.schema_slug.as_deref())),
            step: editing.step.clone(),
        };
        let id = editing.id;
        let result = self
            .backend
            .call(move |lib| prompt_update(lib, id, payload));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        batch(|| {
                            self.edit_open.set(false);
                            self.editing.set(None);
                            self.edit_name.set(String::new());
                            self.edit_content.set(String::new());
                        });
                        self.load();
                    }
                    Err(e) => {
                        log::error!("Failed to update prompt: {e}");
                        ui::alert(format!("Failed to update prompt: {}", translate_error(&e)));
                    }
                }
                self.saving.set(false);
            })
        });
    }

    /// `handleDeleteClick`.
    fn delete_click(self, prompt: Prompt) {
        batch(|| {
            self.deleting_prompt.set(Some(prompt));
            self.delete_open.set(true);
        });
    }

    /// `handleConfirmDelete`.
    fn confirm_delete(self) {
        let Some(prompt) = self.deleting_prompt.get_untracked() else {
            return;
        };
        self.deleting.set(true);
        let result = self.backend.call(move |lib| prompt_delete(lib, prompt.id));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(()) => {
                        batch(|| {
                            self.delete_open.set(false);
                            self.deleting_prompt.set(None);
                        });
                        self.load();
                    }
                    Err(e) => {
                        log::error!("Failed to delete prompt: {e}");
                        ui::alert(format!("Failed to delete prompt: {}", translate_error(&e)));
                    }
                }
                self.deleting.set(false);
            })
        });
    }

    /// `handleSetDefault`.
    fn set_default(self, prompt: Prompt) {
        let backend = self.backend;
        self.owner.run(|| {
            backend.run(
                move |lib| prompt_set_default(lib, prompt.id),
                move |_| self.load(),
                |e| {
                    log::error!("Failed to set default prompt: {e}");
                    ui::alert(format!(
                        "Failed to set default prompt: {}",
                        translate_error(&e)
                    ));
                },
            )
        });
    }
}

/// The page.
pub fn page() -> AnyElement {
    let page = Page::new();
    page.load();
    let prompts = page.prompts;
    let open_create = move || page.create_open.set(true);

    view()
        .flex_1()
        .child(ui::page_header(
            Icon::MessageSquare,
            "Prompts",
            Some(Box::new(move || {
                let n = prompts.with(Vec::len);
                format!("— {n} {}", if n == 1 { "prompt" } else { "prompts" }).into()
            })),
            Some(
                ui::button_with(
                    Variant::Default,
                    BtnSize::Default,
                    Some(Icon::Plus),
                    "Add Prompt",
                )
                .on_press(open_create)
                .into_element(),
            ),
        ))
        .child(
            scroll()
                .flex_1()
                .child(view().px_8().py_6().child(info_banner()).child(
                    when(page.loading, || ui::loading_state()).otherwise(move || {
                        when(
                            move || prompts.with(Vec::is_empty),
                            move || {
                                ui::empty_state(Icon::MessageSquare, "No prompts yet.").child(
                                    ui::button_with(
                                        Variant::Outline,
                                        BtnSize::Default,
                                        None,
                                        "Add Prompt",
                                    )
                                    .on_press(open_create),
                                )
                            },
                        )
                        .otherwise(move || {
                            view().gap_4().child(each(
                                prompts,
                                |p: &Prompt| p.id,
                                move |prompt, _| prompt_card(page, prompt),
                            ))
                        })
                    }),
                )),
        )
        .child(create_dialog(page))
        .child(edit_dialog(page))
        .child(delete_dialog(page))
        .into_element()
}

/// The `Info` banner over the list.
fn info_banner() -> View {
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted.opacity(0.3))
        .p_3()
        .mb_6()
        .child(
            ui::icon(Icon::Info)
                .mt(px(2.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            ui::muted(
                "Prompts are grouped by mime type. Novels (.txt) use a filename and a content \
                 prompt; comics (.zip / .cbz / .rar / .cbr) use a filename and a cover-detection \
                 prompt. The active prompt within each (group, step) bucket runs at import time.",
            )
            .text_xs()
            .flex_1(),
        )
}

/// One prompt: name, `schema · step` badge, `Active` badge, the first
/// lines of its content, and Edit, Set as active and Delete.
fn prompt_card(page: Page, prompt: ReadSignal<Prompt>) -> View {
    let schemas = page.app.schemas;
    let is_default = move || prompt.with(|p| p.is_default);
    let name = move || prompt.with(|p| SharedString::from(p.name.clone()));
    view()
        .rounded_xl()
        .border_1()
        .bg(move || theme().card)
        .text_color(move || theme().card_foreground)
        .p_4()
        .hover(|s| s.shadow_sm())
        .border_color(move || {
            if is_default() {
                theme().primary.opacity(0.3)
            } else {
                theme().border
            }
        })
        .style_when(is_default, |s| s.bg(move || theme().primary.opacity(0.02)))
        .child(
            view()
                .flex_row()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .mb_2()
                                .child(
                                    text(name)
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground)
                                        .number_of_lines(1)
                                        .flex_shrink(1.0),
                                )
                                .child(ui::badge(BadgeVariant::Gray, move || {
                                    prompt.with(|p| {
                                        let label = schemas.with(|s| {
                                            let slug =
                                                coerce_schema_slug(s, p.schema_slug.as_deref());
                                            schema_label(s, Some(&slug))
                                        });
                                        SharedString::from(format!(
                                            "{label} · {}",
                                            step_badge_label(&p.step)
                                        ))
                                    })
                                }))
                                .child(when(is_default, || {
                                    ui::badge(BadgeVariant::Green, "Active")
                                })),
                        )
                        .child(
                            ui::muted(move || {
                                prompt.with(|p| SharedString::from(truncate_text(&p.content, 150)))
                            })
                            .text_xs()
                            .number_of_lines(3),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            row_icon_button(Icon::Pencil, move || format!("Edit {}", name()))
                                .on_press(move || page.start_edit(prompt.get_untracked())),
                        )
                        .child(when(
                            move || !is_default(),
                            move || {
                                view().tooltip(ui::hint("Set as active prompt")).child(
                                    row_icon_button(Icon::Star, move || {
                                        format!("Set {} as active prompt", name())
                                    })
                                    .on_press(move || page.set_default(prompt.get_untracked())),
                                )
                            },
                        ))
                        .child(
                            row_icon_button(Icon::Trash2, move || format!("Delete {}", name()))
                                .text_color(move || theme().destructive)
                                .on_press(move || page.delete_click(prompt.get_untracked())),
                        ),
                ),
        )
}

/// A ghost `h-8 w-8` icon button, named for screen readers.
fn row_icon_button(glyph: Icon, name: impl Fn() -> String + 'static) -> nsh_base::ButtonElement {
    ui::btn(Variant::Ghost, BtnSize::Icon)
        .size_8()
        .accessibility_label(move || Some(SharedString::from(name())))
        .child(ui::icon(glyph))
}

/// A `text-sm font-medium mb-2 block` label over a control.
fn label(content: &'static str) -> Text {
    ui::field_label(content).mb_2()
}

/// `textarea` with `min-h-[200px] resize-y`.
fn content_area(value: Signal<String>) -> nsh_core::element::Input {
    ui::text_area(value)
        .min_h(px(200.0))
        .label("Content")
        .placeholder("Prompt content...")
}

/// A `max-w-2xl` dialog: title, body and footer, with the close button.
fn form_dialog(
    open: Signal<bool>,
    title: &'static str,
    body: impl Fn() -> View + 'static,
    footer: impl Fn() -> View + 'static,
) -> impl IntoElement {
    let close = move || open.set(false);
    ui::modal(open, 672.0, close, move || {
        scroll()
            .child(
                view()
                    .p_6()
                    .gap_4()
                    .child(ui::modal_title(title))
                    .child(body().py_4())
                    .child(footer()),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

/// The "Create Prompt" dialog.
fn create_dialog(page: Page) -> impl IntoElement {
    let schemas = page.app.schemas;
    form_dialog(
        page.create_open,
        "Create Prompt",
        move || {
            view()
                .gap_4()
                .child(
                    view()
                        .flex_row()
                        .gap_4()
                        .child(
                            view().flex_1().child(label("Schema")).child(
                                radio_group()
                                    .accessibility_label("Schema")
                                    .gap_2()
                                    .child(each(
                                        // The built-in seeds until the
                                        // library's schemas arrive, as the
                                        // step list already does.
                                        move || schemas.with(|s| all_schemas(s).to_vec()),
                                        |d| d.schema.id.clone(),
                                        move |def, _| {
                                            let id = def.get_untracked().schema.id;
                                            let checked = {
                                                let id = id.clone();
                                                move || page.new_slug.with(|s| *s == id)
                                            };
                                            ui::radio_option(
                                                checked,
                                                def.get_untracked().schema.name,
                                            )
                                            .on_change(
                                                move |_: &bool| {
                                                    // Reset step to the first valid one for the
                                                    // new schema.
                                                    let first = schemas.with_untracked(|s| {
                                                        prompt_steps_for(s, Some(&id))
                                                            .into_iter()
                                                            .next()
                                                    });
                                                    if let Some(first) = first {
                                                        batch(|| {
                                                            page.new_slug.set(id.clone());
                                                            page.new_step.set(first.step);
                                                        });
                                                    }
                                                },
                                            )
                                        },
                                    )),
                            ),
                        )
                        .child(
                            view().flex_1().child(label("Step")).child(
                                radio_group()
                                    .accessibility_label("Step")
                                    .gap_2()
                                    .child(each(
                                        move || {
                                            let slug = page.new_slug.get();
                                            schemas.with(|s| prompt_steps_for(s, Some(&slug)))
                                        },
                                        |e| e.step.clone(),
                                        move |entry, _| {
                                            let step = entry.get_untracked().step;
                                            let mine = step.clone();
                                            ui::radio_option(
                                                move || page.new_step.with(|s| *s == mine),
                                                entry.get_untracked().label,
                                            )
                                            .on_change(
                                                move |_: &bool| page.new_step.set(step.clone()),
                                            )
                                        },
                                    )),
                            ),
                        ),
                )
                .child(
                    view().child(label("Name")).child(
                        ui::text_field(page.new_name)
                            .label("Name")
                            .placeholder("Prompt name"),
                    ),
                )
                .child(
                    view()
                        .child(label("Content"))
                        .child(content_area(page.new_content))
                        .child(
                            ui::muted(move || {
                                let slug = page.new_slug.get();
                                let step = page.new_step.get();
                                SharedString::from(page.help(Some(&slug), &step))
                            })
                            .text_xs()
                            .mt(px(6.0)),
                        ),
                )
        },
        move || {
            ui::modal_footer()
                .child(
                    ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                        .on_press(move || page.create_open.set(false)),
                )
                .child(
                    ui::button_with(Variant::Default, BtnSize::Default, None, move || {
                        SharedString::from(if page.saving.get() {
                            "Creating..."
                        } else {
                            "Create"
                        })
                    })
                    .disabled(move || {
                        page.saving.get()
                            || page.new_name.with(|n| n.trim().is_empty())
                            || page.new_content.with(|c| c.trim().is_empty())
                            || !page.is_valid_step(&page.new_slug.get(), &page.new_step.get())
                    })
                    .on_press(move || page.create()),
                )
        },
    )
}

/// The "Edit Prompt" dialog.
fn edit_dialog(page: Page) -> impl IntoElement {
    let schemas = page.app.schemas;
    form_dialog(
        page.edit_open,
        "Edit Prompt",
        move || {
            view()
                .gap_4()
                .child(
                    view().child(label("Type")).child(
                        ui::muted(move || {
                            let Some(p) = page.editing.get() else {
                                return SharedString::default();
                            };
                            schemas.with(|s| {
                                let slug = coerce_schema_slug(s, p.schema_slug.as_deref());
                                let step_label = prompt_steps_for(s, Some(&slug))
                                    .into_iter()
                                    .find(|e| e.step == p.step)
                                    .map_or_else(|| p.step.clone(), |e| e.label);
                                format!("{} · {step_label}", schema_label(s, Some(&slug))).into()
                            })
                        })
                        .text_sm(),
                    ),
                )
                .child(
                    view().child(label("Name")).child(
                        ui::text_field(page.edit_name)
                            .label("Name")
                            .placeholder("Prompt name"),
                    ),
                )
                .child(
                    view()
                        .child(label("Content"))
                        .child(content_area(page.edit_content))
                        .child(
                            ui::muted(move || {
                                page.editing
                                    .get()
                                    .map(|p| page.help(p.schema_slug.as_deref(), &p.step))
                                    .map_or_else(SharedString::default, SharedString::from)
                            })
                            .text_xs()
                            .mt(px(6.0)),
                        ),
                )
        },
        move || {
            ui::modal_footer()
                .child(
                    ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                        .on_press(move || page.edit_open.set(false)),
                )
                .child(
                    ui::button_with(Variant::Default, BtnSize::Default, None, move || {
                        SharedString::from(if page.saving.get() {
                            "Saving..."
                        } else {
                            "Save"
                        })
                    })
                    .disabled(move || {
                        page.saving.get()
                            || page.edit_name.with(|n| n.trim().is_empty())
                            || page.edit_content.with(|c| c.trim().is_empty())
                    })
                    .on_press(move || page.save_edit()),
                )
        },
    )
}

/// The "Delete Prompt" confirmation. The active prompt cannot go.
fn delete_dialog(page: Page) -> impl IntoElement {
    ui::action_dialog(
        page.delete_open,
        move || {
            let prompt = page.deleting_prompt.get_untracked();
            let name = prompt.as_ref().map(|p| p.name.clone()).unwrap_or_default();
            let is_default = prompt.as_ref().is_some_and(|p| p.is_default);
            let mut description =
                ui::modal_description(format!("Are you sure you want to delete \"{name}\"?"));
            if is_default {
                description = description.child(
                    text(" This is the active prompt and cannot be deleted.")
                        .text_color(move || theme().destructive)
                        .font_weight(FontWeight::MEDIUM),
                );
            }
            ActionDialog {
                title: "Delete Prompt".into(),
                description,
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if page.deleting.get() {
                        "Deleting..."
                    } else {
                        "Delete"
                    }
                    .into()
                }),
                action_disabled: Box::new(move || {
                    page.deleting.get()
                        || page
                            .deleting_prompt
                            .with(|p| p.as_ref().is_some_and(|p| p.is_default))
                }),
                destructive: true,
            }
        },
        move || page.confirm_delete(),
        move || page.delete_open.set(false),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_by_characters() {
        assert_eq!(truncate_text("abc", 3), "abc");
        assert_eq!(truncate_text("abcd", 3), "abc...");
        assert_eq!(truncate_text("书名作者", 2), "书名...");
    }

    #[test]
    fn help_text_and_step_labels_follow_v0_10_0() {
        assert!(prompt_help_text("novel", "content").starts_with("Categories, tags"));
        assert!(prompt_help_text("comic", "filename_folder").starts_with("Used for comic folder"));
        assert!(prompt_help_text("comic", "cover_pick").starts_with("Used to rank"));
        assert_eq!(step_badge_label("cover_pick"), "cover");
        assert_eq!(step_badge_label("filename_folder"), "folder filename");
        assert_eq!(step_badge_label("odd"), "odd");
    }
}
