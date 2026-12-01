//! A modeless dialog, restore tabs, and transfer panels for the workspace.
use super::*;
use std::rc::Rc;

#[derive(Clone, PartialEq)]
pub struct Summary {
    pub label: String,
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    pub running: bool,
}

/// A dialog with no backdrop, centered in the workspace. Escape and presses
/// outside do nothing. Close clears `open`; Minimize sets `minimized`.
/// The caller places a `restore_tab` in the corner stack while minimized.
pub fn floating_dialog(
    open: Signal<bool>,
    minimized: Signal<bool>,
    heading: impl Fn() -> String + 'static,
    width: f32,
    content: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    let heading = Rc::new(heading);
    when(open, move || {
        let frame = motion();
        let opacity = frame.value(MotionChannel::Opacity);
        let offset = frame.value(MotionChannel::TranslateY);
        let visible = signal(!minimized.get_untracked());
        opacity.set(0.);
        offset.set(-4.);
        effect(move || {
            if minimized.get() {
                if reduce_motion() || !visible.get_untracked() {
                    visible.set(false);
                    opacity.set(0.);
                    return;
                }
                let end = opacity.timing(0., FAST, Easing::EaseIn);
                spawn(async move {
                    if end.await && minimized.get_untracked() {
                        visible.set(false);
                    }
                });
            } else {
                visible.set(true);
                let duration = tween(SLOW);
                opacity.timing(1., duration, Easing::EaseOut);
                offset.timing(0., duration, Easing::EaseOut);
            }
        });

        let heading = heading.clone();
        let heading = computed(move || heading());
        view()
            .absolute()
            .inset_0()
            .z_index(20)
            .pointer_events(PointerEvents::BoxNone)
            .items_center()
            .justify_center()
            .p_6()
            .child(
                view()
                    .style_with(popup)
                    .style_with(move |s| if visible.get() { s } else { s.hidden() })
                    .bind_motion(&frame)
                    .pointer_events(move || {
                        if minimized.get() {
                            PointerEvents::None
                        } else {
                            PointerEvents::Auto
                        }
                    })
                    .accessible(true)
                    .role(AccessibilityRole::Group)
                    .label(move || heading.get())
                    .w_full()
                    .min_w_0()
                    .max_w(px(width))
                    .max_h(relative(1.))
                    .overflow_hidden()
                    .p_0()
                    .gap_0()
                    .child(
                        row()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rule)
                            .child(
                                text(move || heading.get())
                                    .font_family(DISPLAY_FACE)
                                    .text_size(px(17.))
                                    .text_color(ink)
                                    .number_of_lines(1)
                                    .flex_1(),
                            )
                            .child(icon_button("Minimize", Icon::Minimize, None, move || {
                                minimized.set(true);
                            }))
                            .child(icon_button("Close", Icon::Close, None, move || {
                                open.set(false);
                            })),
                    )
                    .child(
                        scroll()
                            .min_h_0()
                            .flex_shrink(1.)
                            .child(view().p_4().child(untracked(&content))),
                    ),
            )
    })
    .into_element()
}

impl Summary {
    fn count(&self) -> String {
        format!("{}/{} done", self.done, self.total)
    }

    fn failed(&self) -> String {
        format!("{} failed", self.failed)
    }
}

fn spinner() -> View {
    icon(Icon::Loading, accent).app_class(Some("motion-safe:animate-spin".into()))
}

/// The 32-point tab that stands for a minimized dialog or panel. A press
/// calls `restore`.
pub fn restore_tab(
    summary: impl Fn() -> Summary + 'static,
    restore: impl Fn() + 'static,
) -> AnyElement {
    let summary = computed(summary);
    let appear = motion().entering(MotionPreset::FadeIn.spec().timing(|mut timing| {
        timing.duration_ms = BASE;
        timing
    }));
    nsh_base::button()
        .style_with(popup)
        .bind_motion(&appear)
        .accessibility_label(move || {
            summary.with(|s| {
                let mut name = format!("Restore {}. {}", s.label, s.count());
                if s.failed > 0 {
                    name.push_str(&format!(". {}", s.failed()));
                }
                if s.running {
                    name.push_str(". Work in progress");
                }
                Some(name.into())
            })
        })
        .on_press(restore)
        .h(px(32.))
        .min_w_0()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_0()
        .hover(|s| s.bg(wash))
        .active(|s| s.bg(rule).scale(press_scale(0.97)))
        .focus(|s| s.outline(px(2.)).outline_color(accent))
        .child(
            row()
                .tooltip(hint("Restore"))
                .child(when(move || summary.with(|s| s.running), spinner))
                .child(
                    text(move || summary.with(|s| s.label.clone()))
                        .text_size(px(12.))
                        .text_color(ink),
                )
                .child(counts(summary))
                .child(icon(Icon::ArrowUp, secondary)),
        )
        .into_element()
}

fn counts(summary: Memo<Summary>) -> View {
    row()
        .child(
            text(move || summary.with(Summary::count))
                .text_size(px(12.))
                .text_color(secondary),
        )
        .child(when(
            move || summary.with(|s| s.failed > 0),
            move || {
                text(move || summary.with(Summary::failed))
                    .text_size(px(12.))
                    .text_color(danger)
            },
        ))
}

#[derive(Clone, PartialEq)]
pub enum RowStatus {
    Queued,
    Running {
        phase: Option<String>,
        /// A fraction from zero to one, when the total is known.
        progress: Option<f32>,
    },
    Done,
    Failed(String),
    Skipped,
}

impl RowStatus {
    fn unfinished(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }
}

#[derive(Clone, PartialEq)]
pub struct PanelRow {
    pub key: i64,
    pub name: String,
    pub status: RowStatus,
}

/// One operation's panel: rows, Clear completed, Minimize, Dismiss.
/// Minimized, it draws its restore tab.
pub fn progress_panel(
    title: &'static str,
    rows: Signal<Vec<PanelRow>>,
    minimized: Signal<bool>,
    shown: Signal<bool>,
) -> AnyElement {
    when(shown, move || {
        let summary = computed(move || {
            rows.with(|rows| {
                let mut summary = Summary {
                    label: title.to_owned(),
                    done: 0,
                    total: rows.len(),
                    failed: 0,
                    running: false,
                };
                for row in rows {
                    match row.status {
                        RowStatus::Done => summary.done += 1,
                        RowStatus::Failed(_) => summary.failed += 1,
                        RowStatus::Skipped => {}
                        RowStatus::Queued | RowStatus::Running { .. } => summary.running = true,
                    }
                }
                summary
            })
        });
        when(minimized, move || {
            restore_tab(move || summary.get(), move || minimized.set(false))
        })
        .otherwise(move || {
            let appear = motion().entering(
                MotionPreset::FadeIn
                    .spec()
                    .values(MotionChannel::TranslateY, [8., 0.])
                    .timing(|mut timing| {
                        timing.duration_ms = BASE;
                        timing
                    }),
            );
            view()
                .style_with(popup)
                .bind_motion(&appear)
                .accessible(true)
                .role(AccessibilityRole::Group)
                .label(title)
                .w(px(300.))
                .gap_0()
                .p_0()
                .child(
                    row()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(rule)
                        .child(label(title).font_weight(FontWeight::SEMIBOLD).flex_1())
                        .child(icon_button("Minimize", Icon::Minimize, None, move || {
                            minimized.set(true);
                        }))
                        .child(
                            icon_button("Dismiss", Icon::Close, None, move || shown.set(false))
                                .disabled(move || summary.with(|s| s.running))
                                .disabled_style(|s| s.opacity(0.35)),
                        ),
                )
                .child(when(
                    move || rows.with(|rows| !rows.is_empty()),
                    move || panel_list(rows),
                ))
                .child(
                    row()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(rule)
                        .child(counts(summary))
                        .child(when(
                            move || rows.with(|rows| rows.iter().any(|r| !r.status.unfinished())),
                            move || {
                                ghost("Clear completed", move || {
                                    rows.update(|rows| rows.retain(|r| r.status.unfinished()));
                                })
                            },
                        )),
                )
        })
    })
    .into_element()
}

fn panel_list(rows: Signal<Vec<PanelRow>>) -> VirtualList {
    const ROW_HEIGHT: f32 = 36.;
    const VISIBLE_ROWS: usize = 8;
    virtual_list(
        move || rows.with(Vec::len),
        move |at| {
            let entry = computed(move || rows.with(|rows| rows.get(at.index()).cloned()));
            when(
                move || entry.with(Option::is_some),
                move || panel_row(entry),
            )
            .into_element()
        },
    )
    .keys(move || rows.with(|rows| rows.iter().map(|r| r.key).collect::<Vec<_>>()))
    .estimated_item_size(px(ROW_HEIGHT))
    .h(move || px(ROW_HEIGHT * rows.with(|rows| rows.len().min(VISIBLE_ROWS)) as f32))
}

fn panel_row(entry: Memo<Option<PanelRow>>) -> View {
    let status = computed(move || entry.with(|entry| entry.as_ref().map(|r| r.status.clone())));
    let error = computed(move || match status.get() {
        Some(RowStatus::Failed(error)) => Some(error),
        _ => None,
    });
    let progress = computed(move || match status.get() {
        Some(RowStatus::Running { progress, .. }) => progress,
        _ => None,
    });
    row()
        .h(px(36.))
        .px_3()
        .child(when(
            move || status.with(|s| matches!(s, Some(RowStatus::Running { .. }))),
            spinner,
        ))
        .child(when(
            move || status.with(|s| matches!(s, Some(RowStatus::Done))),
            || icon(Icon::Check, ink),
        ))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    text(move || {
                        entry.with(|entry| {
                            entry.as_ref().map(|r| r.name.clone()).unwrap_or_default()
                        })
                    })
                    .text_size(px(12.))
                    .text_color(ink)
                    .number_of_lines(1),
                )
                .child(when(
                    move || error.with(Option::is_some),
                    move || {
                        text(move || error.get().unwrap_or_default())
                            .text_size(px(12.))
                            .text_color(danger)
                            .number_of_lines(1)
                    },
                ))
                .child(when(
                    move || progress.with(Option::is_some),
                    move || {
                        nsh_base::progress()
                            .accessibility_label("Transfer progress")
                            .value(move || progress.get().unwrap_or_default() * 100.)
                            .track_style(|s| s.h(px(3.)).bg(rule).rounded(px(RADIUS_SM)))
                            .indicator_style(|s| s.h_full().bg(accent).rounded(px(RADIUS_SM)))
                    },
                )),
        )
        .child(
            text(move || match status.get() {
                Some(RowStatus::Queued) => "Queued".to_owned(),
                Some(RowStatus::Running { phase, .. }) => {
                    phase.unwrap_or_else(|| "Running…".into())
                }
                Some(RowStatus::Done) => "Done".to_owned(),
                Some(RowStatus::Failed(_)) => "Failed".to_owned(),
                Some(RowStatus::Skipped) => "Skipped".to_owned(),
                None => String::new(),
            })
            .text_size(px(12.))
            .text_color(move || match status.get() {
                Some(RowStatus::Done) => ink(),
                Some(RowStatus::Failed(_)) => danger(),
                _ => secondary(),
            }),
        )
}

/// Places `children` at the workspace's bottom-right, 16 points in, stacked
/// upward 8 apart in the order given (first child at the bottom).
pub fn corner_stack(children: Vec<AnyElement>) -> AnyElement {
    view()
        .absolute()
        .right(px(16.))
        .bottom(px(16.))
        .z_index(20)
        .pointer_events(PointerEvents::BoxNone)
        .flex_col_reverse()
        .items_end()
        .gap_2()
        .children(children)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::{super::testing::mount, *};
    use nsh_testing::Headless;
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    const GONE: Duration = Duration::from_secs(1);
    const DIALOG: &str = "role:group[Import files]";
    const PANEL: &str = "role:group[Upload files]";

    fn dialog_workspace() -> Headless {
        mount(|| {
            let open = signal(true);
            let minimized = signal(false);
            let presses = signal(0);
            view()
                .w_full()
                .h_full()
                .child(button("Use workspace", move || presses.update(|n| *n += 1)))
                .child(text(move || {
                    format!("Workspace presses: {}", presses.get())
                }))
                .child(floating_dialog(
                    open,
                    minimized,
                    || "Import files".into(),
                    480.,
                    || input("File title", signal(String::new())).into_element(),
                ))
                .child(corner_stack(vec![
                    when(
                        move || open.get() && minimized.get(),
                        move || {
                            restore_tab(
                                || Summary {
                                    label: "Import files".into(),
                                    done: 2,
                                    total: 3,
                                    failed: 0,
                                    running: true,
                                },
                                move || minimized.set(false),
                            )
                        },
                    )
                    .into_element(),
                ]))
                .into_element()
        })
    }

    #[test]
    fn floating_dialog_leaves_the_page_usable() -> Result<(), String> {
        let mut app = dialog_workspace();
        app.wait_for(DIALOG)?;
        app.press("role:button[Use workspace]")?;
        app.wait_for("Workspace presses: 1")?;
        app.press_key("tab")?;
        app.press_key("enter")?;
        app.wait_for("Workspace presses: 2")?;
        assert!(app.screen().matches(DIALOG)?);
        app.press("role:button[Close]")?;
        app.wait_for_gone(DIALOG, GONE)
    }

    #[test]
    fn escape_does_not_close_the_floating_dialog() -> Result<(), String> {
        let mut app = dialog_workspace();
        app.wait_for(DIALOG)?;
        app.type_text("label:File title", "Draft")?;
        app.press_key("escape")?;
        assert!(app.screen().matches(DIALOG)?);
        assert_eq!(app.screen().input_text("label:File title")?, Some("Draft"));
        Ok(())
    }

    #[test]
    fn minimize_and_restore_keep_the_content() -> Result<(), String> {
        let mut app = dialog_workspace();
        app.wait_for(DIALOG)?;
        app.type_text("label:File title", "Edited title")?;
        app.press("role:button[Minimize]")?;
        app.wait_for_gone("label:File title", GONE)?;
        app.press("role:button[/^Restore Import files/]")?;
        app.wait_for("label:File title")?;
        assert_eq!(
            app.screen().input_text("label:File title")?,
            Some("Edited title")
        );
        app.wait_for_gone("role:button[/^Restore Import files/]", GONE)
    }

    #[test]
    fn restore_tab_shows_done_total_and_failed() -> Result<(), String> {
        let mut app = mount(|| {
            let running = signal(true);
            corner_stack(vec![restore_tab(
                move || Summary {
                    label: "Import".into(),
                    done: if running.get() { 2 } else { 6 },
                    total: 7,
                    failed: if running.get() { 0 } else { 1 },
                    running: running.get(),
                },
                move || running.set(false),
            )])
        });
        app.wait_for("2/7 done")?;
        assert!(!app.shows("0 failed"));
        app.press("role:button[Restore Import. 2/7 done. Work in progress]")?;
        app.wait_for("6/7 done")?;
        app.wait_for("1 failed")?;
        app.wait_for("role:button[Restore Import. 6/7 done. 1 failed]")
    }

    fn panel_workspace() -> Headless {
        mount(|| {
            let rows = signal(vec![
                PanelRow {
                    key: 1,
                    name: "Queued.txt".into(),
                    status: RowStatus::Queued,
                },
                PanelRow {
                    key: 2,
                    name: "Running.txt".into(),
                    status: RowStatus::Running {
                        phase: Some("Encrypting…".into()),
                        progress: Some(0.5),
                    },
                },
                PanelRow {
                    key: 3,
                    name: "Done.txt".into(),
                    status: RowStatus::Done,
                },
                PanelRow {
                    key: 4,
                    name: "Failed.txt".into(),
                    status: RowStatus::Failed("Network unavailable".into()),
                },
                PanelRow {
                    key: 5,
                    name: "Skipped.txt".into(),
                    status: RowStatus::Skipped,
                },
            ]);
            let minimized = signal(false);
            let shown = signal(true);
            view()
                .w_full()
                .h_full()
                .child(button("Finish transfers", move || {
                    rows.update(|rows| {
                        for row in rows.iter_mut().filter(|row| row.key <= 2) {
                            row.status = RowStatus::Done;
                        }
                    });
                }))
                .child(corner_stack(vec![progress_panel(
                    "Upload files",
                    rows,
                    minimized,
                    shown,
                )]))
                .into_element()
        })
    }

    #[test]
    fn panel_lists_rows_with_status_and_phase() -> Result<(), String> {
        let mut app = panel_workspace();
        app.wait_for(PANEL)?;
        for label in [
            "Queued.txt",
            "Queued",
            "Running.txt",
            "Encrypting…",
            "Done.txt",
            "Done",
            "Failed.txt",
            "Failed",
            "Network unavailable",
            "Skipped.txt",
            "Skipped",
            "1/5 done",
            "1 failed",
        ] {
            app.wait_for(label)?;
        }
        app.wait_for("role:progressbar[Transfer progress]")
    }

    #[test]
    fn clear_completed_keeps_unfinished_rows() -> Result<(), String> {
        let mut app = panel_workspace();
        app.wait_for("role:button[Clear completed]")?;
        app.press("role:button[Clear completed]")?;
        app.wait_for("0/2 done")?;
        for label in ["Queued.txt", "Running.txt"] {
            app.wait_for(label)?;
        }
        for label in [
            "Done.txt",
            "Failed.txt",
            "Skipped.txt",
            "1 failed",
            "Clear completed",
        ] {
            app.wait_for_gone(label, GONE)?;
        }
        Ok(())
    }

    #[test]
    fn dismiss_waits_for_unfinished_rows() -> Result<(), String> {
        let mut app = panel_workspace();
        app.wait_for("role:button[Dismiss]")?;
        assert!(!app.screen().enabled("role:button[Dismiss]")?);
        assert!(app.press("role:button[Dismiss]").is_err());
        assert!(app.screen().matches(PANEL)?);
        app.press("role:button[Finish transfers]")?;
        app.wait_for("3/5 done")?;
        app.press("role:button[Dismiss]")?;
        app.wait_for_gone(PANEL, GONE)
    }

    #[test]
    fn minimized_panel_shows_counts() -> Result<(), String> {
        let mut app = panel_workspace();
        app.wait_for("role:button[Minimize]")?;
        app.press("role:button[Minimize]")?;
        app.wait_for_gone(PANEL, GONE)?;
        app.wait_for("1/5 done")?;
        app.wait_for("1 failed")?;
        app.press("role:button[/^Restore Upload files/]")?;
        app.wait_for(PANEL)?;
        app.wait_for("Failed.txt")
    }

    #[test]
    fn corner_stack_keeps_its_order() -> Result<(), String> {
        let positions = Arc::new(Mutex::new(Vec::new()));
        let output = positions.clone();
        let mut app = mount(move || {
            let children = ["First", "Second", "Third"].map(|name| {
                let output = output.clone();
                view()
                    .role(AccessibilityRole::Button)
                    .label(name)
                    .w(px(100.))
                    .h(px(32.))
                    .on_press(move |event: &PressEvent| {
                        output.lock().unwrap().push(event.page_position);
                    })
                    .into_element()
            });
            corner_stack(Vec::from(children))
        });
        for name in ["First", "Second", "Third"] {
            app.wait_for(&format!("role:button[{name}]"))?;
            app.press(&format!("role:button[{name}]"))?;
        }
        assert_eq!(
            *positions.lock().unwrap(),
            vec![
                point(px(1134.), px(768.)),
                point(px(1134.), px(728.)),
                point(px(1134.), px(688.)),
            ]
        );
        Ok(())
    }
}
