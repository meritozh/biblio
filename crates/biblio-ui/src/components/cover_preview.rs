//! v0.10.0's `CoverPreview`: the small 2:3 cover slot of the metadata
//! form and the duplicate panel (`h-24 w-16 rounded-md border`), as a
//! saved cover, a cover the pipeline staged, inline bytes, or a dashed
//! placeholder.

use crate::runtime::backend;
use biblio_core::commands::{cover::cover_get, processing::prepared_cover_get};
use nsh_base::theme;
use nsh_core::{element::ImageSrc, prelude::*};

fn data_url(mime_type: &str, data: &str) -> String {
    format!("data:{mime_type};base64,{data}")
}

/// The cover image in the preview's box.
fn preview_image(src: impl IntoReactive<ImageSrc>) -> impl IntoElement {
    image(src)
        .h_24()
        .w_16()
        .object_fit(ResizeMode::Cover)
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .label("Cover preview")
}

/// `CoverPlaceholder`: the dashed box, `label` in it ("…" by default).
pub fn cover_placeholder(label: Option<&'static str>) -> View {
    view()
        .h_24()
        .w_16()
        .rounded_md()
        .border_1()
        .border_dashed()
        .border_color(move || theme().border)
        .items_center()
        .justify_center()
        .child(
            text(label.unwrap_or("…"))
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
}

/// Shows the image once `src` holds a URL, the placeholder until then.
fn loaded(src: Signal<Option<String>>) -> AnyElement {
    view()
        .child(
            when(
                move || src.with(Option::is_some),
                move || preview_image(move || ImageSrc::from(src.get().unwrap_or_default())),
            )
            .otherwise(|| cover_placeholder(None)),
        )
        .into_element()
}

/// `ExistingCoverPreview`: fetches the saved cover of `file_id`; the
/// placeholder while it loads or when there is none.
pub fn existing_cover_preview(file_id: i64) -> AnyElement {
    let src = signal(None::<String>);
    backend().run(
        move |lib| cover_get(lib, file_id),
        move |cover| src.set(Some(data_url(&cover.mime_type, &cover.data))),
        |_| {},
    );
    loaded(src)
}

/// `StagedCoverPreview`: fetches a cover the import pipeline staged but
/// has not committed.
pub fn staged_cover_preview(staged_path: String) -> AnyElement {
    let src = signal(None::<String>);
    backend().run(
        move |lib| prepared_cover_get(lib, staged_path),
        move |cover| src.set(Some(data_url(&cover.mime_type, &cover.data))),
        |_| {},
    );
    loaded(src)
}

/// `InlineCoverPreview`: base64 bytes the user just picked; JPEG when the
/// type is unknown.
pub fn inline_cover_preview(cover_data: &str, cover_mime_type: Option<&str>) -> AnyElement {
    preview_image(ImageSrc::from(data_url(
        cover_mime_type.unwrap_or("image/jpeg"),
        cover_data,
    )))
    .into_element()
}
