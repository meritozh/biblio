//! AI: v0.10.0's `AiSetting`.

use super::{heading, loading, secret_field, small_label};
use crate::{
    runtime::backend,
    ui::{self, BadgeVariant, BtnSize, Icon, Variant, icon_sized},
};
use biblio_core::commands::llm::{LlmConfig, llm_config_get, llm_config_set, llm_test_connection};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::time::Duration;

/// What the form shows when the saved config cannot be read (v0.10.0's
/// `defaultConfig`).
fn default_config() -> LlmConfig {
    LlmConfig {
        enabled: false,
        base_url: "http://localhost:1234/v1".into(),
        api_key: String::new(),
        model: "llama3.2".into(),
        analyze_content: true,
    }
}

/// The LLM endpoint the importer asks for metadata: on or off, its URL,
/// key and model, whether to send content samples; tested and saved here.
pub fn section() -> AnyElement {
    let backend = backend();
    let config = signal(default_config());
    let is_loading = signal(true);
    let testing = signal(false);
    // `(ok, message)` of the last test or failed save.
    let test_result = signal(None::<(bool, String)>);
    let saving = signal(false);
    let saved = signal(false);
    let request_id = stored(0_u64);
    let show_api_key = signal(false);

    backend.run(
        llm_config_get,
        move |loaded| {
            batch(|| {
                config.set(loaded);
                is_loading.set(false);
            })
        },
        move |e| {
            log::warn!("llm_config_get failed: {e}");
            batch(|| {
                config.set(default_config());
                is_loading.set(false);
            })
        },
    );

    let update = move |change: &dyn Fn(&mut LlmConfig)| {
        request_id.with(|id| *id += 1);
        batch(|| {
            saved.set(false);
            config.update(|c| change(c));
            test_result.set(None);
        })
    };
    let disabled = move || !config.with(|c| c.enabled);

    // Both actions persist the form. Keep one in flight even when edits
    // invalidate its feedback, so an older write cannot finish last.
    let begin = move |busy: Signal<bool>| {
        if testing.get_untracked() || saving.get_untracked() {
            return None;
        }
        let id = request_id.with(|cur| {
            *cur += 1;
            *cur
        });
        batch(|| {
            busy.set(true);
            saved.set(false);
            test_result.set(None);
        });
        Some(id)
    };

    let handle_test = move || {
        let Some(id) = begin(testing) else { return };
        // Test the config currently on screen, not the last-saved one.
        let current = config.get_untracked();
        let result = backend.call(move |lib| async move {
            llm_config_set(lib.clone(), current).await?;
            llm_test_connection(lib).await
        });
        spawn(async move {
            let outcome = match result.await {
                Ok(message) => (true, message),
                Err(e) => (false, e),
            };
            batch(|| {
                if request_id.with(|cur| *cur == id) {
                    test_result.set(Some(outcome));
                }
                testing.set(false);
            });
        });
    };

    let handle_save = move || {
        let Some(id) = begin(saving) else { return };
        let current = config.get_untracked();
        let result = backend.call(move |lib| llm_config_set(lib, current));
        spawn(async move {
            let outcome = result.await;
            if !request_id.with(|cur| *cur == id) {
                saving.set(false);
                return;
            }
            match outcome {
                Ok(()) => {
                    batch(|| {
                        saved.set(true);
                        saving.set(false);
                    });
                    set_timeout(Duration::from_secs(3), move || {
                        if request_id.with(|cur| *cur == id) {
                            saved.set(false);
                        }
                    });
                }
                Err(e) => batch(|| {
                    test_result.set(Some((false, e)));
                    saving.set(false);
                }),
            }
        });
    };

    let text_input = move |id: &'static str,
                           read: fn(&LlmConfig) -> String,
                           write: fn(&mut LlmConfig, String),
                           placeholder: &'static str| {
        ui::field_style(nsh_base::input())
            .label(id)
            .placeholder(placeholder)
            .value(move || config.with(read))
            .on_change(move |next: &str| {
                let next = next.to_owned();
                update(&move |c| write(c, next.clone()));
            })
            .disabled(disabled)
    };

    when(is_loading, || loading(100.0))
        .otherwise(move || {
            view()
                .gap_4()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(heading(
                            "AI Assistant",
                            "Configure a local or remote LLM to enhance file metadata extraction",
                        ))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    ui::mono_label(move || {
                                        if config.with(|c| c.enabled) {
                                            "Enabled"
                                        } else {
                                            "Disabled"
                                        }
                                    })
                                    .text_color(move || ui::token("on-surface-variant")),
                                )
                                .child(
                                    ui::toggle_switch(move || config.with(|c| c.enabled))
                                        .accessibility_label("AI Assistant")
                                        .on_change(move |on: &bool| {
                                            let on = *on;
                                            update(&move |c| c.enabled = on);
                                        }),
                                ),
                        ),
                )
                .child(
                    view()
                        .gap_3()
                        .child(
                            view()
                                .gap(px(6.0))
                                .child(small_label("Base URL"))
                                .child(text_input(
                                    "Base URL",
                                    |c| c.base_url.clone(),
                                    |c, v| c.base_url = v,
                                    "http://localhost:1234/v1",
                                ))
                                .child(
                                    ui::muted("OpenAI compatible endpoint, e.g. http://localhost:1234/v1")
                                        .text_xs(),
                                ),
                        )
                        .child(
                            view()
                                .gap(px(6.0))
                                .child(small_label("API Key"))
                                .child(secret_field(
                                    move || config.with(|c| c.api_key.clone()),
                                    move |key| update(&move |c| c.api_key = key.clone()),
                                    "API Key",
                                    show_api_key,
                                    "Optional for local LLMs",
                                    ("Show API key", "Hide API key"),
                                    disabled,
                                ))
                                .child(ui::muted("Optional, required for remote providers").text_xs()),
                        )
                        .child(
                            view()
                                .gap(px(6.0))
                                .child(small_label("Model Name"))
                                .child(text_input(
                                    "Model Name",
                                    |c| c.model.clone(),
                                    |c, v| c.model = v,
                                    "llama3.2",
                                )),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .pt_1()
                                .child(
                                    view()
                                        .flex_1()
                                        .child(small_label("Analyze file content"))
                                        .child(
                                            ui::muted(
                                                "Send text samples to LLM for better tags and genre detection",
                                            )
                                            .text_xs(),
                                        ),
                                )
                                .child(
                                    ui::toggle_switch(move || config.with(|c| c.analyze_content))
                                        .accessibility_label("Analyze file content")
                                        .disabled(disabled)
                                        .on_change(move |on: &bool| {
                                            let on = *on;
                                            update(&move |c| c.analyze_content = on);
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .pt_2()
                                .child(
                                    ui::btn(Variant::Outline, BtnSize::Sm)
                                        .accessibility_label("Test Connection")
                                        .disabled(move || disabled() || testing.get() || saving.get())
                                        .on_press(handle_test)
                                        .child(dynamic(move || {
                                            if testing.get() {
                                                ui::spinner().into_element()
                                            } else {
                                                ui::btn_label("Test Connection", BtnSize::Sm)
                                                    .into_element()
                                            }
                                        })),
                                )
                                .child(dynamic(move || {
                                    match test_result.get() {
                                        None => view().into_element(),
                                        Some((true, _)) => connected_badge("Connected").into_element(),
                                        Some((false, message)) => view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .text_color(move || theme().destructive)
                                            .child(icon_sized(Icon::AlertCircle, 12.0))
                                            .child(text(message).text_xs().flex_1())
                                            .into_element(),
                                    }
                                })),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .pt_2()
                                .child(
                                    ui::btn(Variant::Default, BtnSize::Sm)
                                        .accessibility_label("Save")
                                        .disabled(move || saving.get() || testing.get())
                                        .on_press(handle_save)
                                        .child(dynamic(move || {
                                            if saving.get() {
                                                ui::spinner().into_element()
                                            } else {
                                                ui::btn_label("Save", BtnSize::Sm).into_element()
                                            }
                                        })),
                                )
                                .child(when(saved, || connected_badge("Saved"))),
                        ),
                )
        })
        .into_element()
}

/// A green badge with a check: "Connected", "Saved".
pub(super) fn connected_badge(label: &'static str) -> View {
    ui::badge_box(BadgeVariant::Green)
        .child(icon_sized(Icon::Check, 12.0))
        .child(text(label).text_xs().font_weight(FontWeight::MEDIUM))
}
