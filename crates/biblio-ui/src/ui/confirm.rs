//! The window's in-app confirmation for a consequential action.
use super::*;
use std::{cell::RefCell, future::Future, pin::Pin, rc::Rc};

pub struct Confirm {
    pub title: String,
    pub detail: String,
    pub verb: String,
    /// The action's words while it runs, e.g. "Deleting…".
    pub busy: String,
}

type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
type Action = Box<dyn FnOnce() -> LocalBoxFuture<'static, Result<(), String>>>;

struct Pending {
    confirm: Confirm,
    action: RefCell<Option<Action>>,
}

#[derive(Default)]
struct Slot(Option<Rc<Pending>>);

#[derive(PartialEq)]
enum State {
    Ready,
    Busy,
    Failed(String),
}

/// Mounted once at the window root: draws the pending confirm, if any.
pub fn confirm_host() -> AnyElement {
    let slot = global::<Slot>();
    dynamic(move || {
        let pending = slot.with(|slot| slot.0.clone())?;
        Some(dialog(slot, pending))
    })
}

/// Shows the confirmation and runs `action` once on the Danger button.
/// Success closes the dialog. Failure keeps it open with the error.
pub fn request(
    confirm: Confirm,
    action: impl FnOnce() -> LocalBoxFuture<'static, Result<(), String>> + 'static,
) {
    let slot = global::<Slot>();
    if slot.with_untracked(|slot| slot.0.is_some()) {
        return;
    }
    slot.set(Slot(Some(Rc::new(Pending {
        confirm,
        action: RefCell::new(Some(Box::new(action))),
    }))));
}

fn dialog(slot: Signal<Slot>, pending: Rc<Pending>) -> AnyElement {
    let owner = Owner::current();
    let state = signal(State::Ready);
    let busy = move || state.with(|state| *state == State::Busy);
    let close = move || {
        if !busy() {
            slot.set(Slot(None));
        }
    };
    let cancel = element_ref();
    let newly_opened = stored(true);
    let title = pending.confirm.title.clone();
    let detail = pending.confirm.detail.clone();
    let appear = motion().entering(
        MotionPreset::FadeIn
            .spec()
            .values(MotionChannel::TranslateY, [4., 0.])
            .timing(|mut timing| {
                timing.duration_ms = SLOW;
                timing
            }),
    );

    let action = dynamic(move || {
        let caption = if busy() {
            pending.confirm.busy.clone()
        } else {
            pending.confirm.verb.clone()
        };
        let pending = pending.clone();
        control(caption, Variant::Danger, ButtonSize::Md, None, move || {
            let Some(action) = pending.action.borrow_mut().take() else {
                return;
            };
            state.set(State::Busy);
            // The caption change replaces the button while the dialog
            // still owns the running action.
            owner.run(|| {
                spawn(async move {
                    match action().await {
                        Ok(()) => slot.set(Slot(None)),
                        Err(error) => state.set(State::Failed(error)),
                    }
                });
            });
        })
        // The action is one-shot, including on failure.
        .disabled(move || state.with(|state| *state != State::Ready))
        .disabled_style(|s| s.opacity(0.35))
    });
    let footer = row()
        .justify_end()
        .on_layout(move |_: &Bounds<Points>| {
            if newly_opened.with(std::mem::take) {
                cancel.focus();
            }
        })
        .child(
            button("Cancel", close)
                .element_ref(&cancel)
                .disabled(busy)
                .disabled_style(|s| s.opacity(0.35)),
        )
        .child(action);

    nsh_base::dialog()
        .animation(ModalAnimation::None)
        .close_on_escape(false)
        .close_on_backdrop_press(false)
        .on_cancel(close)
        .child(
            view()
                .w(move || window().width)
                .h(move || window().height)
                .items_center()
                .justify_center()
                .p_6()
                .bg(scrim)
                .child(
                    view()
                        .style_with(popup)
                        .bind_motion(&appear)
                        .accessible(true)
                        .role(AccessibilityRole::Group)
                        .label(title.clone())
                        .w_full()
                        .min_w_0()
                        .max_w(px(400.))
                        .p_6()
                        .gap_4()
                        .child(subheading(title))
                        .child(label(detail))
                        .child(dynamic(move || {
                            state.with(|state| match state {
                                State::Failed(error) => {
                                    Some(label(error.clone()).role(AccessibilityRole::Alert))
                                }
                                _ => None,
                            })
                        }))
                        .child(footer),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::{super::testing::mount, *};
    use nsh_testing::Headless;
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::oneshot;

    const OPENER: &str = "role:button[Request deletion]";
    const TITLE: &str = "Delete notes.txt?";
    const CANCEL: &str = "role:button[Cancel]";
    const DELETE: &str = "role:button[Delete]";
    const BUSY: &str = "role:button[Deleting…]";
    const GONE: Duration = Duration::from_secs(2);

    struct Workspace {
        app: Headless,
        actions: Arc<AtomicUsize>,
        complete: oneshot::Sender<Result<(), String>>,
    }

    fn workspace() -> Workspace {
        let actions = Arc::new(AtomicUsize::new(0));
        let (complete, result) = oneshot::channel();
        let result = Arc::new(Mutex::new(Some(result)));
        let app = mount({
            let actions = actions.clone();
            move || {
                let actions = actions.clone();
                let result = result.clone();
                view()
                    .child(button("Request deletion", move || {
                        let actions = actions.clone();
                        let result = result.clone();
                        request(
                            Confirm {
                                title: TITLE.into(),
                                detail: "Remove notes.txt from this library.".into(),
                                verb: "Delete".into(),
                                busy: "Deleting…".into(),
                            },
                            move || {
                                actions.fetch_add(1, Ordering::SeqCst);
                                let result = result.lock().unwrap().take().unwrap();
                                Box::pin(async move { result.await.unwrap() })
                            },
                        );
                        request(
                            Confirm {
                                title: "Delete draft.txt?".into(),
                                detail: "Remove draft.txt from this library.".into(),
                                verb: "Delete".into(),
                                busy: "Deleting…".into(),
                            },
                            || panic!("a second request must not replace the open confirm"),
                        );
                    }))
                    .child(confirm_host())
                    .into_element()
            }
        });
        Workspace {
            app,
            actions,
            complete,
        }
    }

    fn open(app: &mut Headless) -> Result<(), String> {
        app.wait_for(OPENER)?;
        app.press(OPENER)?;
        app.wait_for(TITLE)
    }

    #[test]
    fn return_cancels_because_cancel_has_focus() -> Result<(), String> {
        let Workspace {
            mut app, actions, ..
        } = workspace();
        for key in ["enter", "space"] {
            open(&mut app)?;
            app.press_key(key)?;
            app.wait_for_gone(TITLE, GONE)?;
        }
        assert_eq!(actions.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[test]
    fn escape_closes_without_acting() -> Result<(), String> {
        let Workspace {
            mut app, actions, ..
        } = workspace();
        open(&mut app)?;
        app.press_key("escape")?;
        app.wait_for_gone(TITLE, GONE)?;
        assert_eq!(actions.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[test]
    fn action_shows_busy_then_closes() -> Result<(), String> {
        let Workspace {
            mut app,
            actions,
            complete,
        } = workspace();
        open(&mut app)?;
        app.wait_for("Remove notes.txt from this library.")?;
        app.press(DELETE)?;
        app.wait_for(BUSY)?;
        assert!(!app.screen().enabled(CANCEL)?);
        assert!(!app.screen().enabled(BUSY)?);
        app.press_key("escape")?;
        assert!(app.screen().matches(BUSY)?);
        complete.send(Ok(())).unwrap();
        app.wait_for_gone(TITLE, GONE)?;
        assert_eq!(actions.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn failed_action_keeps_the_dialog_with_its_error() -> Result<(), String> {
        let Workspace {
            mut app,
            actions,
            complete,
        } = workspace();
        open(&mut app)?;
        app.press(DELETE)?;
        app.wait_for(BUSY)?;
        complete
            .send(Err("The storage folder is offline.".into()))
            .unwrap();
        app.wait_for("The storage folder is offline.")?;
        assert!(app.screen().matches(TITLE)?);
        assert!(app.screen().enabled(CANCEL)?);
        assert!(!app.screen().enabled(DELETE)?);
        app.press(CANCEL)?;
        app.wait_for_gone(TITLE, GONE)?;
        assert_eq!(actions.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
