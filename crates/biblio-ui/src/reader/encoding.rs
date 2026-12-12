//! The book's encoding: preview the head of the book in a candidate codec,
//! then confirm to re-read the text and the outline in it.

use super::{
    controls::{Change, Controls},
    kit::{action_labelled, error_banner, error_line, note, wrap_row},
    lane::Lane,
    session::ReaderSession,
};
use crate::ui::{self, BtnSize, Segment, Variant};
use biblio_core::text_reader::book::Encoding;
use nsh_base::theme;
use nsh_core::prelude::*;

const CHOICES: [(&str, &str, Option<Encoding>); 7] = [
    ("auto", "Automatic", None),
    ("utf8", "UTF-8", Some(Encoding::Utf8)),
    ("utf16le", "UTF-16 LE", Some(Encoding::Utf16Le)),
    ("utf16be", "UTF-16 BE", Some(Encoding::Utf16Be)),
    ("gbk", "GBK", Some(Encoding::Gbk)),
    ("gb18030", "GB18030", Some(Encoding::Gb18030)),
    ("big5", "Big5", Some(Encoding::Big5)),
];

pub(super) fn label(codec: Encoding) -> &'static str {
    CHOICES
        .iter()
        .find(|(_, _, c)| *c == Some(codec))
        .map_or("", |&(_, label, _)| label)
}

fn key_of(codec: Option<Encoding>) -> &'static str {
    CHOICES
        .iter()
        .find(|(_, _, c)| *c == codec)
        .map_or("auto", |&(key, _, _)| key)
}

pub(super) fn panel(controls: Controls, session: ReaderSession, open: Signal<bool>) -> AnyElement {
    let current = controls
        .state
        .get_untracked()
        .book
        .as_ref()
        .and_then(|b| b.encoding);
    let selected = signal(current);
    let lane = Lane::with_parallelism(2);
    let sample = signal(None::<Result<String, String>>);
    effect(move || {
        let choice = selected.get();
        let book = session.book.get();
        sample.set(None);
        lane.run(
            move |stop| {
                let codec = match choice {
                    Some(codec) => codec,
                    None => book
                        .with_encoding(None, stop)
                        .map_err(|e| e.to_string())?
                        .encoding(),
                };
                book.sample(codec, stop).map_err(|e| e.to_string())
            },
            move |result| sample.set(Some(result)),
        );
    });
    let actual = session.book.with(|b| b.encoding());
    let name = label(actual);
    view()
        .gap_4()
        .child(note(format!("Current encoding · {name}")))
        .child(ui::segmented(
            "Encoding",
            CHOICES
                .iter()
                .map(|&(key, label, _)| Segment::new(key, label))
                .collect(),
            move || key_of(selected.get()),
            move |key| {
                let codec = CHOICES
                    .iter()
                    .find(|(k, _, _)| *k == key)
                    .and_then(|&(_, _, c)| c);
                selected.set(codec);
            },
        ))
        .child(
            view()
                .min_h(px(160.0))
                .max_h(px(280.0))
                .p_3()
                .rounded_xl()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().card)
                .overflow_hidden()
                .child(dynamic(move || match sample.get() {
                    None => note("Decoding sample…").into_element(),
                    Some(Err(e)) => error_line(move || e.clone()).into_element(),
                    Some(Ok(s)) => text(s)
                        .label("Encoding sample")
                        .text_sm()
                        .text_color(move || theme().foreground)
                        .into_element(),
                })),
        )
        .child(
            wrap_row()
                .justify_end()
                .child(action_labelled(
                    Variant::Outline,
                    BtnSize::Default,
                    "Cancel",
                    "Cancel encoding",
                    None,
                    move || open.set(false),
                ))
                .child(when(
                    move || matches!(sample.get(), Some(Ok(_))),
                    move || {
                        action_labelled(
                            Variant::Default,
                            BtnSize::Default,
                            "Confirm",
                            "Confirm encoding",
                            None,
                            move || {
                                controls.commit(
                                    Change::Encoding(
                                        session.id,
                                        selected.get_untracked(),
                                        session.book.get(),
                                    ),
                                    None,
                                    move |_| open.set(false),
                                )
                            },
                        )
                    },
                )),
        )
        .child(error_banner(move || controls.error.get()))
        .into_element()
}
