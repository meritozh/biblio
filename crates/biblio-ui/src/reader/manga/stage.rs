//! Manga reading viewport: Single / Double (RTL & LTR spreads with equalized
//! heights and automatic wide-page detection) and Vertical continuous webtoon
//! scroll, with click zones, wheel page turning, and pinch/button zoom.

use super::session::{MangaSession, PageLoadState};
use crate::{
    reader::kit::{note, outline},
    ui::{self, BtnSize, Icon, Variant, btn, icon, spinner},
};
use biblio_core::manga_reader::layout::{
    FitMode, PageMode, ReadingDirection, Spread, StageBackground,
};
use nsh_base::theme;
use nsh_core::prelude::*;

const FALLBACK_PAGE_RATIO: f32 = 1.414;

/// Main manga viewing canvas.
pub(super) fn viewport(session: MangaSession) -> AnyElement {
    let stage_ref = element_ref();
    let vp_size = signal((960.0_f32, 680.0_f32));

    spawn(async move {
        next_frame().await;
        stage_ref.focus();
    });

    let stage_bg = move || match session.state.get().prefs.background {
        StageBackground::Theme => theme().background,
        StageBackground::Black => ui::token("manga-stage-black"),
        StageBackground::Paper => ui::token("manga-stage-paper"),
    };

    let page_mode = computed(move || session.state.get().effective_page_mode());

    view()
        .test_id("manga-stage")
        .element_ref(&stage_ref)
        .focusable(true)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(stage_bg)
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            let h = bounds.size.height.0;
            if w > 0.0 && h > 0.0 {
                vp_size.set((w, h));
            }
        })
        .child(dynamic(move || match page_mode.get() {
            PageMode::Vertical => untracked(|| vertical_view(session, vp_size)),
            PageMode::Single | PageMode::Double => {
                untracked(|| paged_view(session, vp_size, stage_ref))
            }
        }))
        .child(when(
            move || !session.hud_visible.get(),
            move || {
                view()
                    .absolute()
                    .top_4()
                    .right_4()
                    .z_index(20)
                    .child(
                        btn(Variant::Outline, BtnSize::Sm)
                            .accessibility_label("Show controls")
                            .on_press(move || session.hud_visible.set(true))
                            .child(icon(Icon::Eye))
                            .child(ui::btn_label("Show controls", BtnSize::Sm)),
                    )
            },
        ))
        .into_element()
}

fn paged_view(
    session: MangaSession,
    vp_size: Signal<(f32, f32)>,
    stage_ref: ElementRef,
) -> AnyElement {
    let scroll_ref = element_ref();
    let content = dynamic(move || {
        let spread = session.current_spread();
        let st = session.state.get();
        let dir = st.effective_direction();
        let fit = st.prefs.fit_mode;
        let gap = st.prefs.page_gap as f32;
        let (vw, vh) = vp_size.get();
        let dims = session.dimensions.get();

        let page_aspect = |idx: usize| -> (f32, f32) {
            match dims.get(idx).copied().flatten() {
                Some((w, h)) if w > 0 && h > 0 => (w as f32, h as f32),
                _ => (1000.0, 1000.0 * FALLBACK_PAGE_RATIO),
            }
        };

        let box_view = match spread {
            Spread::Single(idx) => {
                let (nw, nh) = page_aspect(idx);
                let (w, h) = fit_single(nw, nh, vw, vh, fit);
                view()
                    .items_center()
                    .justify_center()
                    .child(page_slot(session, idx, w, h))
            }
            Spread::Pair { .. } => {
                let slots = spread.visual_slots(dir);
                let left_idx = slots.left.expect("pair has left slot");
                let right_idx = slots.right.expect("pair has right slot");
                let (lw, lh) = page_aspect(left_idx);
                let (rw, rh) = page_aspect(right_idx);
                let (left_size, right_size) = fit_pair(lw, lh, rw, rh, vw, vh, gap, fit);
                view()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(gap))
                    .child(page_slot(session, left_idx, left_size.0, left_size.1))
                    .child(page_slot(session, right_idx, right_size.0, right_size.1))
            }
        };

        box_view.into_element()
    });

    scroll()
        .element_ref(&scroll_ref)
        .flex_1()
        .min_h(px(0.0))
        .zoomable(true)
        .zoom_range(1.0, 4.0)
        .zoom(move || session.zoom.get())
        .scrollable(move || {
            session.zoom.get() > 1.01
                || session.state.get().prefs.fit_mode != FitMode::Contain
        })
        .center_content(true)
        .on_scroll(move |e: &ScrollEvent| {
            if (e.zoom_scale - session.zoom.get_untracked()).abs() > 0.02 {
                session.zoom.set(e.zoom_scale.clamp(1.0, 4.0));
            }
        })
        .on_wheel(move |e: &WheelEvent| {
            if e.modifiers.ctrl || e.modifiers.cmd {
                let pts = e.delta.points(px(24.0));
                if pts.y.0.abs() > 0.01 {
                    let delta = -pts.y.0 * 0.005;
                    session.zoom.update(|z| *z = (*z + delta).clamp(1.0, 4.0));
                }
                return;
            }
            let st = session.state.get_untracked();
            if session.zoom.get_untracked() > 1.01 || st.prefs.fit_mode != FitMode::Contain {
                return;
            }
            let pts = e.delta.points(px(60.0));
            let primary = if pts.y.0.abs() >= pts.x.0.abs() {
                pts.y.0
            } else {
                pts.x.0
            };
            if primary.abs() > 0.5 && session.should_turn_on_wheel(primary) {
                if primary > 0.0 {
                    session.next_step();
                } else {
                    session.prev_step();
                }
            }
        })
        .on_press(move |e: &PressEvent| {
            stage_ref.focus();
            if e.clicks >= 2 {
                session.toggle_zoom();
                return;
            }
            if session.zoom.get_untracked() > 1.01 {
                return;
            }
            let (vw, _) = vp_size.get_untracked();
            if vw <= 1.0 {
                return;
            }
            let rel = e.position.x.0 / vw;
            let dir = session.state.get_untracked().effective_direction();
            if rel < 0.33 {
                match dir {
                    ReadingDirection::Rtl => session.next_step(),
                    ReadingDirection::Ltr => session.prev_step(),
                }
            } else if rel > 0.67 {
                match dir {
                    ReadingDirection::Rtl => session.prev_step(),
                    ReadingDirection::Ltr => session.next_step(),
                }
            } else {
                session.hud_visible.update(|v| *v = !*v);
            }
        })
        .child(content)
        .into_element()
}

fn vertical_view(session: MangaSession, vp_size: Signal<(f32, f32)>) -> AnyElement {
    let list_ref = element_ref();
    let count = session.page_count();

    let seen_seq = stored(0_u64);
    let jump_gen = stored(0_u64);
    let suppress_sample = stored(true);
    effect(move || {
        let (target, seq) = session.vertical_jump.get();
        if seen_seq.with(|s| std::mem::replace(s, seq) != seq) || seq == 0 {
            let my_gen = jump_gen.with(|g| {
                *g += 1;
                *g
            });
            suppress_sample.replace(true);
            if list_ref.node().is_some() {
                list_ref.scroll_to_index(target as u32, Percentage(0.), px(0.), false);
            }
            spawn(async move {
                if list_ref.node().is_none() {
                    next_frame().await;
                    if list_ref.node().is_some() {
                        list_ref.scroll_to_index(target as u32, Percentage(0.), px(0.), false);
                    }
                }
                next_frame().await;
                if jump_gen.get() == my_gen {
                    suppress_sample.replace(false);
                }
            });
        }
    });

    let sampling = stored(false);
    let dirty = stored(false);
    let sample_visible = move || {
        if suppress_sample.get() || list_ref.node().is_none() {
            return;
        }
        dirty.replace(true);
        if sampling.replace(true) {
            return;
        }
        spawn(async move {
            while dirty.replace(false) {
                let Some(pos) = list_ref.measure_scroll_position().await else {
                    break;
                };
                session.set_visible_page(pos.index as usize);
            }
            dirty.replace(false);
            sampling.replace(false);
        });
    };

    watch_scroll(
        move || list_ref.node(),
        move |_| sample_visible(),
    );

    virtual_list(
        move || count,
        move |at| {
            let idx = at.index();
            let cell = dynamic(move || {
                let (vw, vh) = vp_size.get();
                let st = session.state.get();
                let fit = st.prefs.fit_mode;
                let zoom = session.zoom.get();
                let dims = session.dimensions.get();
                let (nw, nh) = match dims.get(idx).copied().flatten() {
                    Some((w, h)) if w > 0 && h > 0 => (w as f32, h as f32),
                    _ => (1000.0, 1000.0 * FALLBACK_PAGE_RATIO),
                };
                let (w, h) = fit_vertical(nw, nh, vw, vh, fit, zoom);
                view()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .child(page_slot(session, idx, w, h))
                    .into_element()
            });
            view().w_full().child(cell)
        },
    )
    .element_ref(&list_ref)
    .flex_1()
    .min_h(px(0.0))
    .estimated_item_size(px(900.0))
    .row_gap(move || px(session.state.get().prefs.page_gap as f32))
    .on_viewable_items_change(move |v: &ViewableItems| {
        if let Some((start, _)) = v.viewable {
            session.prefetch_around(start);
            sample_visible();
        }
    })
    .into_element()
}

fn page_slot(session: MangaSession, page_index: usize, w: f32, h: f32) -> AnyElement {
    let w = w.max(64.0);
    let h = h.max(64.0);
    dynamic(move || match session.page_image(page_index) {
        None | Some(PageLoadState::Loading) => view()
            .test_id(&format!("manga-page-loading-{}", page_index + 1))
            .w(px(w))
            .h(px(h))
            .items_center()
            .justify_center()
            .gap_2()
            .child(spinner().text_color(move || theme().muted_foreground))
            .child(note(format!("Page {}", page_index + 1)))
            .into_element(),
        Some(PageLoadState::Failed(err)) => view()
            .w(px(w))
            .h(px(h))
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(note(format!("Failed to load page {}: {err}", page_index + 1)))
            .child(outline("Retry", move || session.retry_page(page_index)))
            .into_element(),
        Some(PageLoadState::Ready(cached)) => image(cached.src)
            .test_id(&format!("manga-page-{}", page_index + 1))
            .label(format!("Page {}", page_index + 1))
            .w(px(w))
            .h(px(h))
            .object_fit(ResizeMode::Contain)
            .fade_duration(0.0)
            .into_element(),
    })
    .into_element()
}

fn fit_single(nw: f32, nh: f32, vw: f32, vh: f32, fit: FitMode) -> (f32, f32) {
    let ratio = (nw / nh.max(1.0)).max(0.05);
    match fit {
        FitMode::Contain => {
            let scale = (vw / nw).min(vh / nh);
            (nw * scale, nh * scale)
        }
        FitMode::Width => (vw, vw / ratio),
        FitMode::Height => (vh * ratio, vh),
        FitMode::Original => (nw, nh),
    }
}

fn fit_pair(
    lw: f32,
    lh: f32,
    rw: f32,
    rh: f32,
    vw: f32,
    vh: f32,
    gap: f32,
    fit: FitMode,
) -> ((f32, f32), (f32, f32)) {
    let r_left = (lw / lh.max(1.0)).max(0.05);
    let r_right = (rw / rh.max(1.0)).max(0.05);
    let avail_w = (vw - gap).max(64.0);
    let target_h = match fit {
        FitMode::Contain => {
            let max_h_by_width = avail_w / (r_left + r_right);
            max_h_by_width.min(vh)
        }
        FitMode::Width => avail_w / (r_left + r_right),
        FitMode::Height => vh,
        FitMode::Original => lh.max(rh),
    };

    ((target_h * r_left, target_h), (target_h * r_right, target_h))
}

fn fit_vertical(nw: f32, nh: f32, vw: f32, vh: f32, fit: FitMode, zoom: f32) -> (f32, f32) {
    let ratio = (nw / nh.max(1.0)).max(0.05);
    let max_col = vw.min(960.0);
    let (base_w, base_h) = match fit {
        FitMode::Contain | FitMode::Width => (max_col, max_col / ratio),
        FitMode::Height => (vh * ratio, vh),
        FitMode::Original => (nw.min(vw), nw.min(vw) / ratio),
    };
    (base_w * zoom, base_h * zoom)
}
