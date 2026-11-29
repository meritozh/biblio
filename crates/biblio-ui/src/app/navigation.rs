use biblio_core::commands::category::category_list;
use nsh_core::prelude::*;

use crate::ui::*;

use super::{App, Page};

pub(super) fn wordmark() -> View {
    row()
        .gap_2()
        .px_2()
        .child(index_mark(true))
        .child(subheading("Biblio").text_size(px(19.)))
}

fn nav_group(name: &str) -> Text {
    caption(name.to_owned())
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(10.))
        .pb(px(6.))
}

pub(super) fn navigation(app: App, menu: Signal<bool>, narrow: Memo<bool>) -> View {
    let categories = app.resource(move || {
        app.revision.get();
        category_list(app.db())
    });
    let categories = computed(move || {
        categories.with(|result| {
            result
                .as_deref()
                .and_then(|result| result.as_ref().ok())
                .map(|list| {
                    list.iter()
                        .map(|category| (category.id, category.name.clone()))
                        .collect::<Vec<_>>()
                })
        })
    });
    let library = view()
        .gap(px(2.))
        .child(nav_group("Library"))
        .child(nav_item(
            app,
            menu,
            "All files",
            Icon::Library,
            Page::Library,
            None,
        ))
        .child(dynamic(move || {
            let Some(categories) = categories.get() else {
                return caption("Loading…").into_element();
            };
            let mut list = view().gap(px(2.));
            for (id, name) in categories {
                list = list.child(nav_item(
                    app,
                    menu,
                    &name,
                    Icon::Book,
                    Page::Library,
                    Some(id),
                ));
            }
            list.into_element()
        }));
    let group = |name: &str, items: &[(Page, &str, Icon)]| {
        let mut list = view().gap(px(2.)).child(nav_group(name));
        for &(target, caption_text, glyph) in items {
            list = list.child(nav_item(app, menu, caption_text, glyph, target, None));
        }
        list
    };
    let manage = group(
        "Manage",
        &[
            (Page::Categories, "Categories", Icon::Categories),
            (Page::Tags, "Tags", Icon::Tags),
            (Page::Authors, "Authors", Icon::Authors),
            (Page::Cleanup, "Cleanup", Icon::Cleanup),
        ],
    );
    let advanced = group(
        "Advanced",
        &[
            (Page::Schemas, "Schemas", Icon::Schemas),
            (Page::Prompts, "Prompts", Icon::Prompts),
        ],
    );
    let footer = view()
        .px_3()
        .py_3()
        .border_t_1()
        .border_color(rule)
        .child(nav_item(
            app,
            menu,
            "Settings",
            Icon::Settings,
            Page::Settings,
            None,
        ));
    view()
        .test_id("navigation")
        .w(move || {
            if narrow.get() {
                window().width
            } else {
                px(232.)
            }
        })
        .flex_shrink_0()
        .h_full()
        .bg(rail)
        .border_r_1()
        .border_color(rule)
        .child(when(
            move || !narrow.get(),
            move || {
                // The wordmark sits at the foot of the title bar's band,
                // past the window controls.
                row()
                    .flex_shrink_0()
                    .items_end()
                    .window_drag(true)
                    .h(move || {
                        if band() > px(0.) {
                            band() + px(12.)
                        } else {
                            px(56.)
                        }
                    })
                    .pl(move || {
                        if band() > px(0.) {
                            controls() - px(4.)
                        } else {
                            px(20.)
                        }
                    })
                    .pb(px(10.))
                    .child(wordmark())
            },
        ))
        .child(
            scroll().flex_1().min_h_0().child(
                view()
                    .px_3()
                    .pt(move || px(if narrow.get() { 12. } else { 8. }))
                    .pb_4()
                    .gap_6()
                    .child(library)
                    .child(manage)
                    .child(view().h(px(1.)).mx(px(10.)).bg(rule))
                    .child(advanced),
            ),
        )
        .child(footer)
}

pub(super) fn nav_button(
    name: &str,
    glyph: Icon,
    selected: impl Fn() -> bool + Copy + 'static,
    action: impl Fn() + 'static,
) -> nsh_base::ButtonElement {
    nsh_base::button()
        .accessibility_label(name.to_owned())
        .selected(selected)
        .on_press(action)
        .rounded(px(RADIUS))
        .px(px(10.))
        .min_h(px(32.))
        .min_w_0()
        .justify_center()
        .bg(move || if selected() { tint() } else { clear() })
        .transition_colors()
        .duration(tween(INSTANT))
        .hover(move |s| if selected() { s } else { s.bg(wash) })
        .active(|s| s.bg(rule))
        .focus(|s| s.outline(px(2.)).outline_color(accent))
        .child(
            row()
                .gap_3()
                .min_w_0()
                .child(icon(
                    glyph,
                    move || {
                        if selected() { accent() } else { secondary() }
                    },
                ))
                .child(label(name).number_of_lines(1).style_with(move |s| {
                    if selected() {
                        s.font_weight(FontWeight::MEDIUM).text_color(accent)
                    } else {
                        s.font_weight(FontWeight::NORMAL)
                    }
                })),
        )
}

fn nav_item(
    app: App,
    menu: Signal<bool>,
    name: &str,
    glyph: Icon,
    target: Page,
    category: Option<i64>,
) -> impl IntoElement {
    let selected = move || match (target, app.page.get()) {
        (Page::Library, Page::Library | Page::File(_)) => app.category.get() == category,
        (_, page) => target == page,
    };
    nav_button(name, glyph, selected, move || {
        if target == Page::Library {
            app.open_shelf(category);
        } else {
            app.navigate(target);
        }
        menu.set(false);
    })
}
