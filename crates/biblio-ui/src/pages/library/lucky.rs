//! v0.10.0's `LuckyDialog.tsx` and `LuckyFileCards.tsx`: three random
//! picks from the current category and filters, as file cards, with a
//! "Shuffle again" that refreshes them in place.

use crate::file_list::{CARD_HEIGHT, CARD_WIDTH, Callback, FileCardProps, Reader, file_card};
use crate::model::FileEntry;
use crate::ui::{self, BtnSize, Icon, Variant, icon_sized};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// `LUCKY_CARD_COUNT`.
const LUCKY_CARD_COUNT: f32 = 3.0;
/// `LUCKY_CARD_GAP`.
const LUCKY_CARD_GAP: f32 = 24.0;
/// `LUCKY_DIALOG_HORIZONTAL_PADDING`.
const LUCKY_DIALOG_HORIZONTAL_PADDING: f32 = 24.0 * 2.0;
/// `LUCKY_DIALOG_WIDTH`.
const LUCKY_DIALOG_WIDTH: f32 = CARD_WIDTH * LUCKY_CARD_COUNT
    + LUCKY_CARD_GAP * (LUCKY_CARD_COUNT - 1.0)
    + LUCKY_DIALOG_HORIZONTAL_PADDING;

/// The Lucky state the page owns (`luckyOpen`, `luckyFiles`,
/// `luckyLoading`, `luckyRefreshing`, `luckyError`). `Copy`.
#[derive(Clone, Copy)]
pub(super) struct Lucky {
    pub open: Signal<bool>,
    pub files: Signal<Vec<FileEntry>>,
    pub loading: Signal<bool>,
    pub refreshing: Signal<bool>,
    pub error: Signal<Option<String>>,
}

impl Lucky {
    pub fn new() -> Self {
        Self {
            open: signal(false),
            files: signal(Vec::new()),
            loading: signal(false),
            refreshing: signal(false),
            error: signal(None),
        }
    }
}

/// `LuckyDialogProps` besides the state.
pub(super) struct LuckyDialogProps {
    pub lucky: Lucky,
    pub can_shuffle: Reader<bool>,
    pub on_shuffle: Rc<dyn Fn()>,
    pub on_file_click: Callback<FileEntry>,
    pub on_file_edit: Option<Callback<FileEntry>>,
    pub on_file_delete: Option<Callback<FileEntry>>,
    pub remote_enabled: Reader<bool>,
}

/// What the body shows.
#[derive(Clone, Copy, PartialEq)]
enum Body {
    /// `loading && !hasFiles`.
    Picking,
    /// `error && !hasFiles`.
    Failed,
    Files,
    Empty,
}

/// `LuckyDialog`.
pub(super) fn lucky_dialog(props: LuckyDialogProps) -> impl IntoElement {
    let lucky = props.lucky;
    let props = Rc::new(props);
    let close = move || lucky.open.set(false);
    ui::modal(
        move || lucky.open.get(),
        LUCKY_DIALOG_WIDTH,
        close,
        move || {
            let props = props.clone();
            let body = computed(move || {
                let has_files = lucky.files.with(|f| !f.is_empty());
                if lucky.loading.get() && !has_files {
                    Body::Picking
                } else if lucky.error.with(Option::is_some) && !has_files {
                    Body::Failed
                } else if has_files {
                    Body::Files
                } else {
                    Body::Empty
                }
            });
            let shuffle = props.on_shuffle.clone();
            let can_shuffle = props.can_shuffle.clone();
            view()
                .role(AccessibilityRole::Dialog)
                .child(
                    view()
                        .p_6()
                        .gap_4()
                        .child(view().gap_1p5().child(ui::modal_title("Lucky")).child(
                            ui::modal_description(
                                "Three random picks from the current category and active filters.",
                            ),
                        ))
                        .child(view().min_h_24().child(dynamic(move || {
                            let shown = body.get();
                            let props = props.clone();
                            untracked(move || match shown {
                                Body::Picking => picking().into_element(),
                                Body::Failed => error_box(lucky, false).into_element(),
                                Body::Files => view()
                                    .gap_2()
                                    .child(lucky_file_cards(&props))
                                    .child(when(
                                        move || lucky.error.with(Option::is_some),
                                        move || error_box(lucky, true),
                                    ))
                                    .into_element(),
                                Body::Empty => view()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(move || theme().border)
                                    .bg(move || theme().secondary.opacity(0.3))
                                    .p_4()
                                    .child(ui::muted("No files match the current scope.").text_sm())
                                    .into_element(),
                            })
                        })))
                        .child(
                            ui::modal_footer().child(
                                ui::btn(Variant::Outline, BtnSize::Default)
                                    .gap_1p5()
                                    .disabled(move || {
                                        !can_shuffle()
                                            || lucky.loading.get()
                                            || lucky.refreshing.get()
                                    })
                                    .on_press(move || shuffle())
                                    .child(
                                        when(
                                            move || lucky.refreshing.get(),
                                            || icon_sized(Icon::RefreshCw, 14.0).animate_spin(),
                                        )
                                        .otherwise(|| icon_sized(Icon::RefreshCw, 14.0)),
                                    )
                                    .child(ui::btn_label("Shuffle again", BtnSize::Default)),
                            ),
                        ),
                )
                // Last, so it draws over the header.
                .child(ui::modal_close(close))
                .into_element()
        },
    )
}

/// The spinner and "Picking...".
fn picking() -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .py_8()
        .child(ui::spinner().text_color(move || theme().muted_foreground))
        .child(ui::muted("Picking...").text_sm())
}

/// The destructive box: `p-3 text-sm` alone, `p-2 text-xs` under cards.
fn error_box(lucky: Lucky, compact: bool) -> View {
    let message =
        text(move || lucky.error.get().unwrap_or_default()).text_color(move || theme().destructive);
    let message = if compact {
        message.text_xs()
    } else {
        message.text_sm()
    };
    let shell = view()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().destructive.opacity(0.3))
        .bg(move || theme().destructive.opacity(0.05));
    if compact { shell.p_2() } else { shell.p_3() }.child(message)
}

/// `LuckyFileCards`: the picks as the list's cards, outside selection.
fn lucky_file_cards(props: &LuckyDialogProps) -> View {
    let lucky = props.lucky;
    let on_click = props.on_file_click.clone();
    let on_edit = props.on_file_edit.clone();
    let on_delete = props.on_file_delete.clone();
    let remote_enabled = props.remote_enabled.clone();
    view()
        .test_id("lucky-file-cards")
        .flex_row()
        .gap_6()
        .pb_1()
        .min_h(px(CARD_HEIGHT))
        .child(each(
            move || lucky.files.get(),
            |file: &FileEntry| file.id,
            move |file, _| {
                let id = file.with_untracked(|f| f.id);
                view().flex_shrink_0().child(file_card(FileCardProps {
                    id: Rc::new(move || Some(id)),
                    is_selected: Rc::new(|| false),
                    is_uploading: Rc::new(|| false),
                    blocked: Rc::new(|| false),
                    selection_mode: Rc::new(|| false),
                    on_card_click: on_click.clone(),
                    on_toggle_select: Rc::new(|_| {}),
                    on_edit: on_edit.clone(),
                    on_delete: on_delete.clone(),
                    remote_enabled: remote_enabled.clone(),
                }))
            },
        ))
}
