//! Storage: v0.10.0's `RemoteStorageSetting` (Baidu Netdisk sign-in,
//! sign-out, and the encryption tools while connected).

use super::{ai::connected_badge, error_box, loading, secret_field, small_label};
use crate::{
    errors::translate_error,
    runtime::{backend, listen},
    transfers::format_bytes,
    ui::{self, BtnSize, Icon, Variant, icon_sized, token},
};
use biblio_core::commands::remote::{
    DEFAULT_REDIRECT_URI, OAuthStartResult, RemoteConfig, file_reencrypt_legacy,
    is_ip_callback_url, remote_config_get, remote_get_oob_authorize_url, remote_legacy_count,
    remote_login, remote_login_with_code, remote_logout, remote_oauth_cancel, remote_oauth_start,
    remote_recovery_key, remote_refresh_account,
};
use nsh_base::{button, link, theme};
use nsh_core::prelude::*;
use std::time::Duration;

const DEFAULT_APP_ROOT: &str = "/apps/biblio";

/// v0.10.0's `parseTokenInput` (`src/lib/baidu_oauth.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedToken {
    access_token: String,
    expires_in_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ManualAuthInput {
    Token(ParsedToken),
    Code { code: String, redirect_uri: String },
}

const DEFAULT_EXPIRES_IN: i64 = 2_592_000;

/// The first value of `name` that follows a `#` or `&` and that
/// `value_len` accepts (a length above zero), as the regexes
/// `[#&]access_token=([^&#]+)` and `[#&]expires_in=(\d+)` find it.
fn find_param<'a>(input: &'a str, name: &str, value_len: fn(&str) -> usize) -> Option<&'a str> {
    let key = format!("{name}=");
    let mut from = 0;
    while let Some(at) = input[from..].find(&key).map(|i| i + from) {
        if at > 0 && matches!(input.as_bytes()[at - 1], b'#' | b'&') {
            let rest = &input[at + key.len()..];
            let len = value_len(rest);
            if len > 0 {
                return Some(&rest[..len]);
            }
        }
        from = at + 1;
    }
    None
}

fn parse_fragment_token(trimmed: &str) -> Option<ParsedToken> {
    let token = find_param(trimmed, "access_token", |rest| {
        rest.find(['&', '#']).unwrap_or(rest.len())
    })?;
    let expires_in_secs = find_param(trimmed, "expires_in", |rest| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    })
    .and_then(|d| d.parse().ok())
    .unwrap_or(DEFAULT_EXPIRES_IN);
    Some(ParsedToken {
        access_token: token.to_owned(),
        expires_in_secs,
    })
}

/// The access token in a pasted redirect URL (its `access_token` and
/// `expires_in` parameters), or the pasted text as the token itself.
fn parse_token_input(input: &str) -> Option<ParsedToken> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    parse_fragment_token(trimmed).or_else(|| {
        Some(ParsedToken {
            access_token: trimmed.to_owned(),
            expires_in_secs: DEFAULT_EXPIRES_IN,
        })
    })
}

fn find_query_param<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let (_, after_q) = input.split_once('?')?;
    let query = after_q.split('#').next().unwrap_or(after_q);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == name
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
}

fn percent_decode_simple(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_baidu_oob_success_url(base: &str) -> bool {
    let without_scheme = if base.len() >= 8 && base[..8].eq_ignore_ascii_case("https://") {
        &base[8..]
    } else if base.len() >= 7 && base[..7].eq_ignore_ascii_case("http://") {
        &base[7..]
    } else {
        return false;
    };
    without_scheme
        .trim_end_matches('/')
        .eq_ignore_ascii_case("openapi.baidu.com/oauth/2.0/login_success")
}

fn parse_manual_auth_input(input: &str, has_secret_key: bool) -> Option<ManualAuthInput> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(parsed) = parse_fragment_token(trimmed) {
        return Some(ManualAuthInput::Token(parsed));
    }
    if let Some(raw_code) = find_query_param(trimmed, "code") {
        let code = percent_decode_simple(raw_code).trim().to_owned();
        if !code.is_empty() {
            let prefix = trimmed.split('?').next().unwrap_or("");
            let has_http = (prefix.len() >= 7 && prefix[..7].eq_ignore_ascii_case("http://"))
                || (prefix.len() >= 8 && prefix[..8].eq_ignore_ascii_case("https://"));
            let redirect_uri = if !has_http || is_baidu_oob_success_url(prefix) {
                "oob".to_owned()
            } else {
                prefix.to_owned()
            };
            return Some(ManualAuthInput::Code { code, redirect_uri });
        }
    }
    if has_secret_key {
        Some(ManualAuthInput::Code {
            code: trimmed.to_owned(),
            redirect_uri: "oob".to_owned(),
        })
    } else {
        parse_token_input(trimmed).map(ManualAuthInput::Token)
    }
}

/// How long the token lasts, as v0.10.0 wrote it.
fn expires_human(expires_in_secs: i64) -> String {
    if expires_in_secs <= 0 {
        "expired".into()
    } else if expires_in_secs > 86_400 {
        format!(
            "{}d {}h",
            expires_in_secs / 86_400,
            (expires_in_secs % 86_400) / 3_600
        )
    } else {
        format!(
            "{}h {}m",
            expires_in_secs / 3_600,
            (expires_in_secs % 3_600) / 60
        )
    }
}

fn now_secs() -> i64 {
    (nsh_core::time::unix_ms() / 1000.0).floor() as i64
}

/// Remote Storage (Baidu Pan): the sign-in form, or the connection and the
/// encryption tools.
pub fn section() -> AnyElement {
    let backend = backend();
    let config = signal_with(None::<RemoteConfig>, SignalEquals::Never);
    let is_loading = signal(true);
    let busy = signal(false);
    let oauth_pending = signal(false);
    let refreshing = signal(false);
    let error = signal(None::<String>);
    let success = signal(None::<&'static str>);
    let app_key = signal(String::new());
    let secret_key = signal(String::new());
    let show_secret = signal(false);
    let redirect_uri = signal(DEFAULT_REDIRECT_URI.to_owned());
    let token_input = signal(String::new());
    let app_root = signal(DEFAULT_APP_ROOT.to_owned());
    let show_token = signal(false);
    let current_epoch_secs = signal(now_secs());
    set_interval(Duration::from_secs(60), move || {
        current_epoch_secs.set(now_secs())
    });

    backend.run(
        remote_config_get,
        move |cfg: RemoteConfig| {
            let should_refresh = cfg.enabled;
            batch(|| {
                app_key.set(cfg.app_key.clone());
                secret_key.set(cfg.secret_key.clone());
                redirect_uri.set(if cfg.redirect_uri.is_empty() {
                    DEFAULT_REDIRECT_URI.to_owned()
                } else {
                    cfg.redirect_uri.clone()
                });
                app_root.set(if cfg.app_root.is_empty() {
                    DEFAULT_APP_ROOT.to_owned()
                } else {
                    cfg.app_root.clone()
                });
                config.set(Some(cfg));
                is_loading.set(false);
            });
            if should_refresh {
                backend.run(
                    remote_refresh_account,
                    move |fresh| {
                        batch(|| {
                            config.set(Some(fresh));
                            current_epoch_secs.set(now_secs());
                        })
                    },
                    move |e| log::debug!("silent remote_refresh_account failed: {e}"),
                );
            }
        },
        move |e| {
            log::warn!("remote_config_get failed: {e}");
            is_loading.set(false);
        },
    );

    let flash = move |message: &'static str| {
        success.set(Some(message));
        set_timeout(Duration::from_secs(3), move || success.set(None));
    };

    let owner = Owner::current();
    listen("remote-auth-status", move |payload| {
        owner.run(|| {
            let status = payload.get("status").and_then(|s| s.as_str()).unwrap_or("");
            match status {
                "connected" => {
                    let parsed = payload
                        .get("config")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<RemoteConfig>(v).ok());
                    batch(|| {
                        if let Some(cfg) = parsed {
                            app_key.set(cfg.app_key.clone());
                            secret_key.set(cfg.secret_key.clone());
                            redirect_uri.set(if cfg.redirect_uri.is_empty() {
                                DEFAULT_REDIRECT_URI.to_owned()
                            } else {
                                cfg.redirect_uri.clone()
                            });
                            app_root.set(if cfg.app_root.is_empty() {
                                DEFAULT_APP_ROOT.to_owned()
                            } else {
                                cfg.app_root.clone()
                            });
                            config.set(Some(cfg));
                        }
                        current_epoch_secs.set(now_secs());
                        oauth_pending.set(false);
                        busy.set(false);
                        error.set(None);
                    });
                    flash("Connected — Baidu Pan authorized.");
                }
                "cancelled" => {
                    batch(|| {
                        oauth_pending.set(false);
                        busy.set(false);
                    });
                }
                "error" => {
                    let msg = payload
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("Authorization failed.");
                    let translated = translate_error(msg);
                    batch(|| {
                        oauth_pending.set(false);
                        busy.set(false);
                        error.set(Some(translated));
                    });
                }
                _ => {}
            }
        })
    });

    let open_auth_url = move || {
        let key = app_key.get_untracked().trim().to_owned();
        if key.is_empty() {
            error.set(Some("Enter your AppKey first.".into()));
            return;
        }
        let use_code_flow = !secret_key.get_untracked().trim().is_empty();
        backend.run(
            move |_| remote_get_oob_authorize_url(key, use_code_flow),
            |url: String| {
                let opened = open_url(url);
                spawn(async move {
                    if !opened.await {
                        log::warn!("the authorization page did not open");
                    }
                });
            },
            move |e| error.set(Some(translate_error(&e))),
        );
    };

    let start_oauth = move || {
        let key = app_key.get_untracked().trim().to_owned();
        if key.is_empty() {
            error.set(Some("Enter your AppKey first.".into()));
            return;
        }
        let secret = secret_key.get_untracked().trim().to_owned();
        let redirect =
            Some(redirect_uri.get_untracked().trim().to_owned()).filter(|r| !r.is_empty());
        let root = Some(app_root.get_untracked().trim().to_owned()).filter(|r| !r.is_empty());
        batch(|| {
            busy.set(true);
            error.set(None);
            success.set(None);
        });
        backend.run(
            move |lib| remote_oauth_start(lib, key, Some(secret), redirect, root),
            move |res: OAuthStartResult| {
                batch(|| {
                    busy.set(false);
                    oauth_pending.set(true);
                });
                let opened = open_url(res.authorize_url);
                spawn(async move {
                    if !opened.await {
                        log::warn!("the authorization page did not open");
                    }
                });
            },
            move |e| {
                batch(|| {
                    busy.set(false);
                    oauth_pending.set(false);
                    error.set(Some(translate_error(&e)));
                })
            },
        );
    };

    let reauth = move || {
        batch(|| {
            busy.set(true);
            error.set(None);
            success.set(None);
        });
        backend.run(
            move |lib| remote_oauth_start(lib, String::new(), None, None, None),
            move |res: OAuthStartResult| {
                batch(|| {
                    busy.set(false);
                    oauth_pending.set(true);
                });
                let opened = open_url(res.authorize_url);
                spawn(async move {
                    if !opened.await {
                        log::warn!("the authorization page did not open");
                    }
                });
            },
            move |e| {
                batch(|| {
                    busy.set(false);
                    oauth_pending.set(false);
                    error.set(Some(translate_error(&e)));
                })
            },
        );
    };

    let cancel_oauth = move || {
        batch(|| {
            oauth_pending.set(false);
            busy.set(false);
        });
        backend.run(
            remote_oauth_cancel,
            |()| {},
            move |e| error.set(Some(translate_error(&e))),
        );
    };

    let refresh_account = move || {
        batch(|| {
            refreshing.set(true);
            error.set(None);
        });
        backend.run(
            remote_refresh_account,
            move |fresh| {
                batch(|| {
                    config.set(Some(fresh));
                    current_epoch_secs.set(now_secs());
                    refreshing.set(false);
                });
            },
            move |e| {
                batch(|| {
                    refreshing.set(false);
                    error.set(Some(translate_error(&e)));
                });
            },
        );
    };

    let login = move || {
        batch(|| {
            busy.set(true);
            error.set(None);
            success.set(None);
        });
        let secret = secret_key.get_untracked().trim().to_owned();
        let has_secret = !secret.is_empty();
        let Some(parsed) = parse_manual_auth_input(&token_input.get_untracked(), has_secret) else {
            let msg = if has_secret {
                "Please paste the authorization code or redirect URL."
            } else {
                "Please paste the access token or redirect URL."
            };
            batch(|| {
                error.set(Some(msg.into()));
                busy.set(false);
            });
            return;
        };
        let key = app_key.get_untracked().trim().to_owned();
        if key.is_empty() {
            batch(|| {
                error.set(Some("AppKey is required.".into()));
                busy.set(false);
            });
            return;
        }
        let root = Some(app_root.get_untracked().trim().to_owned()).filter(|r| !r.is_empty());
        match parsed {
            ManualAuthInput::Token(parsed) => {
                backend.run(
                    move |lib| {
                        remote_login(lib, key, parsed.access_token, parsed.expires_in_secs, root)
                    },
                    move |updated| {
                        batch(|| {
                            config.set(Some(updated));
                            current_epoch_secs.set(now_secs());
                            token_input.set(String::new());
                            busy.set(false);
                        });
                        flash("Connected — access token stored.");
                    },
                    move |e| {
                        batch(|| {
                            error.set(Some(translate_error(&e)));
                            busy.set(false);
                        })
                    },
                );
            }
            ManualAuthInput::Code { code, redirect_uri } => {
                if secret.is_empty() {
                    batch(|| {
                        error.set(Some(
                            "SecretKey is required to exchange an authorization code.".into(),
                        ));
                        busy.set(false);
                    });
                    return;
                }
                backend.run(
                    move |lib| {
                        remote_login_with_code(
                            lib,
                            key,
                            secret,
                            code,
                            Some(redirect_uri),
                            root,
                        )
                    },
                    move |updated| {
                        batch(|| {
                            config.set(Some(updated));
                            current_epoch_secs.set(now_secs());
                            token_input.set(String::new());
                            busy.set(false);
                        });
                        flash("Connected — Baidu Pan authorized.");
                    },
                    move |e| {
                        batch(|| {
                            error.set(Some(translate_error(&e)));
                            busy.set(false);
                        })
                    },
                );
            }
        }
    };

    let logout = move || {
        batch(|| {
            busy.set(true);
            oauth_pending.set(false);
            error.set(None);
        });
        backend.run(
            |lib| async move {
                remote_logout(lib.clone()).await?;
                remote_config_get(lib).await
            },
            move |fresh| {
                batch(|| {
                    config.set(Some(fresh));
                    busy.set(false);
                });
                flash("Signed out of Baidu Pan.");
            },
            move |e| {
                batch(|| {
                    error.set(Some(translate_error(&e)));
                    busy.set(false);
                })
            },
        );
    };

    let is_connected = move || config.with(|c| c.as_ref().is_some_and(|c| c.enabled));

    when(is_loading, || loading(100.0))
        .otherwise(move || {
            view()
                .gap_4()
                .child(
                    view()
                        .child(
                            text("Remote Storage (Baidu Pan)")
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            ui::muted(
                                "Upload comic archives to Baidu Netdisk. Biblio keeps metadata + cover locally and encrypts each archive on this device before upload — Baidu only ever stores opaque, unreadable bytes under a random filename.",
                            )
                            .text_xs(),
                        ),
                )
                .child(
                    when(is_connected, move || {
                        view()
                            .gap_4()
                            .child(connection(ConnectionView {
                                config,
                                now: current_epoch_secs,
                                busy,
                                oauth_pending,
                                refreshing,
                                refresh_account,
                                reauth,
                                cancel_oauth,
                                logout,
                            }))
                            .child(encryption_tools())
                    })
                    .otherwise(move || {
                        sign_in_form(SignInFormView {
                            app_key,
                            secret_key,
                            show_secret,
                            redirect_uri,
                            token_input,
                            app_root,
                            show_token,
                            busy,
                            oauth_pending,
                            start_oauth,
                            cancel_oauth,
                            open_auth_url,
                            login,
                        })
                    }),
                )
                .child(when(
                    move || error.with(Option::is_some),
                    move || {
                        error_box(
                            move || error.get().unwrap_or_default(),
                            Some(Box::new(move || error.set(None))),
                        )
                    },
                ))
                .child(when(
                    move || success.with(Option::is_some),
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_color(move || token("success"))
                            .child(icon_sized(Icon::Check, 12.0))
                            .child(text(move || success.get().unwrap_or_default()).text_xs())
                    },
                ))
        })
        .into_element()
}

struct ConnectionView<R, A, C, L> {
    config: Signal<Option<RemoteConfig>>,
    now: Signal<i64>,
    busy: Signal<bool>,
    oauth_pending: Signal<bool>,
    refreshing: Signal<bool>,
    refresh_account: R,
    reauth: A,
    cancel_oauth: C,
    logout: L,
}

fn vip_badge(vip_type: i32) -> View {
    let label = match vip_type {
        2 => "SVIP",
        1 => "VIP",
        _ => "Free",
    };
    view()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .border_1()
        .border_color(move || match vip_type {
            2 => theme().primary.opacity(0.35),
            1 => token("warning").opacity(0.35),
            _ => theme().border,
        })
        .bg(move || match vip_type {
            2 => theme().primary.opacity(0.15),
            1 => token("warning").opacity(0.15),
            _ => theme().secondary,
        })
        .child(
            text(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || match vip_type {
                    2 => theme().primary,
                    1 => token("warning"),
                    _ => theme().muted_foreground,
                }),
        )
}

/// The connected box: the badge, tier/account/quota summary, expiry warnings,
/// Re-authenticate / Sign out, and AppKey, upload root, slice size and token lifetime.
fn connection<R, A, C, L>(cx: ConnectionView<R, A, C, L>) -> View
where
    R: Fn() + Copy + 'static,
    A: Fn() + Copy + 'static,
    C: Fn() + Copy + 'static,
    L: Fn() + Copy + 'static,
{
    let ConnectionView {
        config,
        now,
        busy,
        oauth_pending,
        refreshing,
        refresh_account,
        reauth,
        cancel_oauth,
        logout,
    } = cx;
    let field = move |read: fn(&RemoteConfig) -> String| {
        move || config.with(|c| c.as_ref().map(read).unwrap_or_default())
    };
    let expires_in = move || {
        let now = now.get();
        config.with(|c| {
            c.as_ref()
                .filter(|_| now > 0)
                .map_or(0, |c| c.access_token_expires_at - now)
        })
    };
    let has_time = move || now.get() > 0;
    let quota = move || {
        config.with(|c| {
            c.as_ref().and_then(|c| {
                let total = c.quota_total?;
                let used = c.quota_used?;
                if total <= 0 {
                    return None;
                }
                let used_clamped = used.clamp(0, total);
                let free = total - used_clamped;
                let ratio = (used_clamped as f64 / total as f64).clamp(0.0, 1.0) as f32;
                Some((used_clamped, total, free, ratio))
            })
        })
    };
    view()
        .gap_3()
        .p_3()
        .rounded_xl()
        .border_1()
        .border_color(move || token("success").opacity(0.3))
        .bg(move || token("success-muted"))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(connected_badge("Connected"))
                        .child(dynamic(move || {
                            let vip = config.with(|c| c.as_ref().and_then(|c| c.vip_type));
                            untracked(move || match vip {
                                Some(v) => vip_badge(v).into_element(),
                                None => view().into_element(),
                            })
                        })),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(when(
                            move || has_time() && expires_in() > 0 && expires_in() < 604_800,
                            || {
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .text_color(move || token("warning"))
                                    .child(icon_sized(Icon::AlertCircle, 12.0))
                                    .child(text("Expires soon").text_xs())
                            },
                        ))
                        .child(when(
                            move || has_time() && expires_in() <= 0,
                            || {
                                text("Token expired — please re-authenticate")
                                    .text_xs()
                                    .text_color(move || theme().destructive)
                            },
                        ))
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .accessibility_label("Refresh account info")
                                .disabled(move || {
                                    refreshing.get() || busy.get() || oauth_pending.get()
                                })
                                .on_press(refresh_account)
                                .child(icon_sized(Icon::RefreshCw, 12.0)),
                        )
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .disabled(move || busy.get() || oauth_pending.get())
                                .on_press(reauth)
                                .child(ui::btn_label("Re-authenticate", BtnSize::Sm)),
                        )
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .disabled(move || busy.get() || oauth_pending.get())
                                .on_press(logout)
                                .child(icon_sized(Icon::LogOut, 12.0))
                                .child(ui::btn_label("Sign out", BtnSize::Sm)),
                        ),
                ),
        )
        .child(when(oauth_pending, move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(ui::spinner())
                .child(
                    text("Waiting for browser authorization…")
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                )
                .child(ui::button_with(Variant::Outline, BtnSize::Sm, None, "Cancel").on_press(
                    move || {
                        cancel_oauth();
                    },
                ))
        }))
        .child(
            view()
                .gap(px(2.0))
                .text_color(move || theme().muted_foreground)
                .child(when(
                    move || {
                        config.with(|c| {
                            c.as_ref()
                                .is_some_and(|c| !c.account_name.trim().is_empty())
                        })
                    },
                    move || labelled_mono("Account: ", field(|c| c.account_name.clone())),
                ))
                .child(when(
                    move || quota().is_some(),
                    move || {
                        view()
                            .gap_1()
                            .py_1()
                            .child(labelled_mono("Storage: ", move || {
                                if let Some((used, total, free, _)) = quota() {
                                    format!(
                                        "{} / {} ({} free)",
                                        format_bytes(used as f64),
                                        format_bytes(total as f64),
                                        format_bytes(free as f64)
                                    )
                                } else {
                                    String::new()
                                }
                            }))
                            .child(
                                view()
                                    .h(px(4.0))
                                    .w_full()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(move || theme().secondary)
                                    .child(
                                        view()
                                            .h_full()
                                            .w(move || {
                                                percentage(quota().map_or(0.0, |(_, _, _, r)| r))
                                            })
                                            .bg(move || {
                                                let r = quota().map_or(0.0, |(_, _, _, r)| r);
                                                if r >= 0.9 {
                                                    theme().destructive
                                                } else if r >= 0.8 {
                                                    token("warning")
                                                } else {
                                                    theme().primary
                                                }
                                            }),
                                    ),
                            )
                    },
                ))
                .child(labelled_mono(
                    "AppKey: ",
                    field(|c| format!("{}...", c.app_key.chars().take(8).collect::<String>())),
                ))
                .child(labelled_mono(
                    "Upload root: ",
                    field(|c| c.app_root.clone()),
                ))
                .child(labelled_mono("Slice size: ", move || {
                    config.with(|c| match c.as_ref().and_then(|c| c.vip_type) {
                        Some(2) => "32 MB (SVIP)".to_owned(),
                        Some(1) => "16 MB (VIP)".to_owned(),
                        _ => "4 MB (Free)".to_owned(),
                    })
                }))
                .child(
                    text(move || {
                        let human = if has_time() {
                            expires_human(expires_in())
                        } else {
                            "checking...".into()
                        };
                        let auto = config.with(|c| {
                            c.as_ref()
                                .is_some_and(|c| !c.refresh_token.trim().is_empty())
                        });
                        if auto {
                            format!("Access token: {human} · Auto-refresh")
                        } else {
                            format!("Access token: {human}")
                        }
                    })
                    .text_xs(),
                ),
        )
}

/// `label <span class="font-mono">value</span>` in `text-xs`.
fn labelled_mono(label: &'static str, value: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .flex_wrap()
        .child(text(label).text_xs())
        .child(mono(value).text_xs())
}

/// Text in the theme's monospaced font.
fn mono(content: impl IntoReactive<SharedString>) -> Text {
    ui::mono(content)
}

/// Inline `<code>`: mono on the secondary background.
fn code(content: &'static str) -> View {
    view()
        .px_1p5()
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().secondary)
        .child(mono(content).text_xs())
}

struct SignInFormView<S, C, O, L> {
    app_key: Signal<String>,
    secret_key: Signal<String>,
    show_secret: Signal<bool>,
    redirect_uri: Signal<String>,
    token_input: Signal<String>,
    app_root: Signal<String>,
    show_token: Signal<bool>,
    busy: Signal<bool>,
    oauth_pending: Signal<bool>,
    start_oauth: S,
    cancel_oauth: C,
    open_auth_url: O,
    login: L,
}

fn sign_in_form<S, C, O, L>(cx: SignInFormView<S, C, O, L>) -> View
where
    S: Fn() + Copy + 'static,
    C: Fn() + Copy + 'static,
    O: Fn() + Copy + 'static,
    L: Fn() + Copy + 'static,
{
    let SignInFormView {
        app_key,
        secret_key,
        show_secret,
        redirect_uri,
        token_input,
        app_root,
        show_token,
        busy,
        oauth_pending,
        start_oauth,
        cancel_oauth,
        open_auth_url,
        login,
    } = cx;
    let key_missing = move || app_key.with(|k| k.trim().is_empty());
    let token_missing = move || token_input.with(|t| t.trim().is_empty());
    let manual_open = signal(false);
    let hint = |content: &'static str| ui::muted(content).text_xs();
    view()
        .gap_3()
        .child(collapsible_help())
        .child(
            view().gap(px(6.0)).child(small_label("AppKey")).child(
                ui::text_field(app_key)
                    .label("AppKey")
                    .placeholder("Your Baidu AppKey from pan.baidu.com/union/console"),
            ),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(small_label("SecretKey (optional)"))
                .child(secret_field(
                    move || secret_key.get(),
                    move |next| secret_key.set(next),
                    "SecretKey (optional)",
                    show_secret,
                    "Optional — enables automatic token refresh",
                    ("Show secret", "Hide secret"),
                    || false,
                )),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(small_label("Callback URL"))
                .child(
                    ui::text_field(redirect_uri)
                        .label("Callback URL")
                        .placeholder(DEFAULT_REDIRECT_URI)
                        .font_family(move || {
                            theme().font_mono.clone().unwrap_or_else(|| "Menlo".into())
                        }),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .child(hint("Must match a callback URL registered in Baidu Pan Security Settings. IP hosts (like "))
                        .child(code("127.0.0.1"))
                        .child(hint(") are not supported — use "))
                        .child(code("localhost"))
                        .child(hint(" or a domain pointing to loopback (e.g. "))
                        .child(code("localtest.me"))
                        .child(hint(" or "))
                        .child(code("/etc/hosts"))
                        .child(hint(").")),
                )
                .child(when(
                    move || redirect_uri.with(|r| is_ip_callback_url(r)),
                    || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .text_color(move || theme().destructive)
                            .child(icon_sized(Icon::AlertCircle, 12.0))
                            .child(
                                text("Baidu Pan does not support IP hosts in Callback URL — use localhost or a loopback domain")
                                    .text_xs(),
                            )
                    },
                )),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(small_label("Upload directory"))
                .child(
                    ui::text_field(app_root)
                        .label("Upload directory")
                        .placeholder("/apps/biblio")
                        .font_family(move || {
                            theme().font_mono.clone().unwrap_or_else(|| "Menlo".into())
                        }),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .child(hint("Absolute path under your Baidu Pan. Must live inside an "))
                        .child(code("/apps/..."))
                        .child(hint(" directory; biblio creates it implicitly on first upload.")),
                )
                .child(when(
                    move || app_root.with(|r| !r.is_empty() && !r.starts_with("/apps/")),
                    || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .text_color(move || theme().destructive)
                            .child(icon_sized(Icon::AlertCircle, 12.0))
                            .child(
                                text("Baidu OpenAPI requires paths under /apps/ — uploads may fail")
                                    .text_xs(),
                            )
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    ui::btn(Variant::Default, BtnSize::Sm)
                        .accessibility_label("Sign in with Baidu")
                        .disabled(move || busy.get() || oauth_pending.get() || key_missing())
                        .on_press(start_oauth)
                        .child(when(move || busy.get() || oauth_pending.get(), ui::spinner))
                        .child(ui::btn_label("Sign in with Baidu", BtnSize::Sm)),
                )
                .child(when(oauth_pending, move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text("Waiting for browser authorization…")
                                .text_xs()
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            ui::button_with(Variant::Outline, BtnSize::Sm, None, "Cancel")
                                .on_press(move || cancel_oauth()),
                        )
                })),
        )
        .child(
            view()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .child(
                    button()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .w_full()
                        .p_2p5()
                        .transition_colors()
                        .duration(120.0)
                        .ease_out()
                        .hover(|s| s.bg(move || theme().secondary))
                        .on_press(move || manual_open.update(|o| *o = !*o))
                        .child(
                            icon_sized(Icon::ChevronRight, 12.0)
                                .transition_transform()
                                .duration(120.0)
                                .ease_out()
                                .rotate(move || {
                                    Radians(if manual_open.get() {
                                        std::f32::consts::FRAC_PI_2
                                    } else {
                                        0.0
                                    })
                                }),
                        )
                        .child(
                            text("Manual fallback (oob)")
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM),
                        ),
                )
                .child(when(manual_open, move || {
                    view()
                        .px_3()
                        .pb_3()
                        .gap_3()
                        .child(
                            view().flex_row().child(
                                ui::button_with(
                                    Variant::Outline,
                                    BtnSize::Sm,
                                    None,
                                    "Open Authorization Page",
                                )
                                .disabled(key_missing)
                                .on_press(move || open_auth_url()),
                            ),
                        )
                        .child(dynamic(move || {
                            let has_secret = secret_key.with(|s| !s.trim().is_empty());
                            untracked(move || {
                                let (
                                    field_label,
                                    placeholder,
                                    show_hide,
                                    help_copy,
                                ) = if has_secret {
                                    (
                                        "Authorization Code",
                                        "Paste the authorization code or redirect URL here",
                                        ("Show code", "Hide code"),
                                        "Uses Authorization Code mode with redirect_uri=oob (no callback URL registration needed) and enables automatic token refresh.",
                                    )
                                } else {
                                    (
                                        "Access Token",
                                        "Paste the access_token or full redirect URL here",
                                        ("Show token", "Hide token"),
                                        "Uses Implicit Grant with redirect_uri=oob (no callback URL registration needed). Copy the access token from the redirect page and paste it here.",
                                    )
                                };
                                view()
                                    .gap(px(6.0))
                                    .child(small_label(field_label))
                                    .child(secret_field(
                                        move || token_input.get(),
                                        move |next| token_input.set(next),
                                        field_label,
                                        show_token,
                                        placeholder,
                                        show_hide,
                                        || false,
                                    ))
                                    .child(hint(help_copy))
                                    .into_element()
                            })
                        }))
                        .child(
                            view().flex_row().child(
                                ui::btn(Variant::Default, BtnSize::Sm)
                                    .accessibility_label("Connect")
                                    .disabled(move || {
                                        busy.get()
                                            || oauth_pending.get()
                                            || token_missing()
                                            || key_missing()
                                    })
                                    .on_press(move || login())
                                    .child(when(busy, ui::spinner))
                                    .child(ui::btn_label("Connect", BtnSize::Sm)),
                            ),
                        )
                })),
        )
}

/// "How to set up Baidu Pan OAuth", folded by default.
fn collapsible_help() -> View {
    let open = signal(false);
    let step = |n: usize, parts: View| {
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .child(text(format!("{n}. ")).text_xs())
            .child(parts)
    };
    let words = |content: &'static str| text(content).text_xs();
    view()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .child(
            button()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .p_2p5()
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .hover(|s| s.bg(move || theme().secondary))
                .on_press(move || open.update(|o| *o = !*o))
                .child(
                    icon_sized(Icon::ChevronRight, 12.0)
                        .transition_transform()
                        .duration(120.0)
                        .ease_out()
                        .rotate(move || {
                            Radians(if open.get() {
                                std::f32::consts::FRAC_PI_2
                            } else {
                                0.0
                            })
                        }),
                )
                .child(
                    text("How to set up Baidu Pan OAuth")
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(when(open, move || {
            view()
                .px_2()
                .pb_2()
                .gap_1()
                .text_color(move || theme().muted_foreground)
                .child(step(
                    1,
                    view()
                        .flex_row()
                        .items_center()
                        .child(words("Create an app at "))
                        .child(
                            link()
                                .href("https://pan.baidu.com/union/console")
                                .text_color(move || theme().primary)
                                .underline()
                                .child(text("pan.baidu.com/union/console").text_xs()),
                        ),
                ))
                .child(step(
                    2,
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .child(words("In your app's Security Settings, register "))
                        .child(code(DEFAULT_REDIRECT_URI))
                        .child(words(" as an authorized redirect URI (IP hosts like "))
                        .child(code("127.0.0.1"))
                        .child(words(" are not supported — use "))
                        .child(code("localhost"))
                        .child(words(" or a loopback domain, or use Manual fallback ("))
                        .child(code("oob"))
                        .child(words(") below without registering a callback URL)")),
                ))
                .child(step(
                    3,
                    view().child(words(
                        "Copy the AppKey (and optionally SecretKey for automatic refresh) from your app's settings",
                    )),
                ))
                .child(step(
                    4,
                    view().child(words(
                        "Click \"Sign in with Baidu\" and approve in your browser",
                    )),
                ))
        }))
}

/// Re-encrypt progress: files that reached a terminal state, of `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    done: i64,
    total: Option<i64>,
    failed: i64,
}

/// The recovery key backup and the "encrypt existing cloud files" backfill,
/// shown while connected.
fn encryption_tools() -> View {
    let backend = backend();
    let legacy_count = signal(None::<i64>);
    let progress = signal(None::<Progress>);
    let running = move || progress.with(Option::is_some);
    let recovery_key = signal(None::<String>);
    let show_key = signal(false);
    let copied = signal(false);
    let err = signal(None::<String>);

    let refresh_count = move || {
        backend.run(
            remote_legacy_count,
            move |count| legacy_count.set(Some(count)),
            move |_| legacy_count.set(None),
        );
    };
    refresh_count();

    let update_progress = move |p: Progress| {
        if p.total.is_some_and(|total| p.done >= total) {
            progress.set(None);
            refresh_count();
        } else {
            progress.set(Some(p));
        }
    };

    // The worker emits an event per file; count terminal states against the
    // total queued, and stop when every queued file has reached one. Core
    // events arrive in the root's task: run under this view so the count
    // refresh goes with it.
    let owner = Owner::current();
    listen("remote-reencrypt-progress", move |payload| {
        owner.run(|| {
            let status = payload.get("status").and_then(|s| s.as_str()).unwrap_or("");
            if !matches!(status, "success" | "error" | "skipped") {
                return;
            }
            let Some(mut p) = progress.get_untracked() else {
                return;
            };
            p.done += 1;
            if status == "error" {
                p.failed += 1;
            }
            update_progress(p);
        })
    });

    let encrypt_all = move || {
        if progress.get_untracked().is_some() {
            return;
        }
        // Worker events can arrive before the enqueue result supplies the total.
        progress.set(Some(Progress {
            done: 0,
            total: None,
            failed: 0,
        }));
        err.set(None);
        backend.run(
            file_reencrypt_legacy,
            move |total| {
                if let Some(mut p) = progress.get_untracked() {
                    p.total = Some(total);
                    update_progress(p);
                }
            },
            move |e| {
                progress.set(None);
                err.set(Some(e));
            },
        );
    };

    let toggle_key = move || {
        err.set(None);
        if recovery_key.with_untracked(Option::is_some) {
            show_key.update(|s| *s = !*s);
            return;
        }
        backend.run(
            remote_recovery_key,
            move |key| {
                batch(|| {
                    recovery_key.set(Some(key));
                    show_key.update(|s| *s = !*s);
                })
            },
            move |e| err.set(Some(e)),
        );
    };

    let copy_key = move || {
        err.set(None);
        let put = move |key: String| {
            recovery_key.set(Some(key.clone()));
            drop(set_clipboard_text(key));
            copied.set(true);
            set_timeout(Duration::from_secs(2), move || copied.set(false));
        };
        match recovery_key.get_untracked() {
            Some(key) => put(key),
            None => backend.run(remote_recovery_key, put, move |e| err.set(Some(e))),
        }
    };

    let count_line = move || {
        if let Some(p) = progress.get()
            && let Some(total) = p.total
        {
            let failed = if p.failed > 0 {
                format!(" ({} failed)", p.failed)
            } else {
                String::new()
            };
            return format!("Encrypting {} / {}{failed}…", p.done, total);
        }
        let n = legacy_count.get().unwrap_or(0);
        format!(
            "{n} file{} uploaded before encryption {} still stored raw on Baidu.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "is" } else { "are" }
        )
    };

    view()
        .gap_3()
        .p_3()
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(icon_sized(Icon::Lock, 14.0).text_color(move || theme().primary))
                .child(text("Encryption").text_xs().font_weight(FontWeight::SEMIBOLD)),
        )
        .child(
            view()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Sm)
                                .on_press(toggle_key)
                                .child(icon_sized(Icon::KeyRound, 12.0))
                                .child(ui::btn_label(
                                    move || {
                                        if show_key.get() {
                                            "Hide recovery key"
                                        } else {
                                            "Show recovery key"
                                        }
                                    },
                                    BtnSize::Sm,
                                )),
                        )
                        .child(when(
                            move || recovery_key.with(Option::is_some),
                            move || {
                                ui::btn(Variant::Ghost, BtnSize::Sm)
                                    .on_press(copy_key)
                                    .child(dynamic(move || {
                                        icon_sized(
                                            if copied.get() { Icon::Check } else { Icon::Copy },
                                            12.0,
                                        )
                                        .into_element()
                                    }))
                                    .child(ui::btn_label(
                                        move || if copied.get() { "Copied" } else { "Copy" },
                                        BtnSize::Sm,
                                    ))
                            },
                        )),
                )
                .child(when(
                    move || show_key.get() && recovery_key.with(Option::is_some),
                    move || {
                        view()
                            .rounded_lg()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().secondary)
                            .px_2p5()
                            .py_1p5()
                            .child(
                                mono(move || recovery_key.get().unwrap_or_default())
                                    .text_size(px(11.0))
                                    .selectable(true),
                            )
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .items_start()
                        .gap_1()
                        .text_color(move || token("warning"))
                        .child(icon_sized(Icon::AlertCircle, 12.0).mt(px(2.0)))
                        .child(
                            text(
                                "Copy this key and back it up somewhere safe and offline. Without it, encrypted cloud files cannot be recovered if this device's database is lost.",
                            )
                            .text_xs()
                            .flex_1(),
                        ),
                ),
        )
        .child(
            view()
                .border_t_1()
                .border_color(move || theme().border)
                .pt_3()
                .child(dynamic(move || {
                    // Shape only: nothing, all encrypted, or the backfill.
                    let shape = match legacy_count.get() {
                        None => 0,
                        Some(0) if !running() => 1,
                        Some(_) => 2,
                    };
                    untracked(move || match shape {
                        0 => view().into_element(),
                        1 => view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_color(move || token("success"))
                            .child(icon_sized(Icon::ShieldCheck, 14.0))
                            .child(text("All cloud files are encrypted.").text_xs())
                            .into_element(),
                        _ => view()
                            .gap_2()
                            .child(ui::muted(count_line).text_xs())
                            .child(
                                view().flex_row().child(
                                    ui::btn(Variant::Default, BtnSize::Sm)
                                        .disabled(running)
                                        .on_press(encrypt_all)
                                        .child(dynamic(move || {
                                            if running() {
                                                ui::spinner().into_element()
                                            } else {
                                                icon_sized(Icon::Lock, 12.0).into_element()
                                            }
                                        }))
                                        .child(ui::btn_label(
                                            move || {
                                                if running() {
                                                    "Encrypting…"
                                                } else {
                                                    "Encrypt existing files"
                                                }
                                            },
                                            BtnSize::Sm,
                                        )),
                                ),
                            )
                            .into_element(),
                    })
                })),
        )
        .child(when(
            move || err.with(Option::is_some),
            move || error_box(move || err.get().unwrap_or_default(), None),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_bare_token() {
        assert_eq!(parse_token_input("   "), None);
        assert_eq!(
            parse_token_input("  abc.def "),
            Some(ParsedToken {
                access_token: "abc.def".into(),
                expires_in_secs: DEFAULT_EXPIRES_IN,
            })
        );
    }

    #[test]
    fn parses_a_redirect_url() {
        let url = "http://openapi.baidu.com/oauth/2.0/login_success#expires_in=2592000&access_token=121.abc&session_secret=&scope=basic";
        assert_eq!(
            parse_token_input(url),
            Some(ParsedToken {
                access_token: "121.abc".into(),
                expires_in_secs: 2_592_000,
            })
        );
        assert_eq!(
            parse_token_input("x#access_token=t1&expires_in=60abc"),
            Some(ParsedToken {
                access_token: "t1".into(),
                expires_in_secs: 60,
            })
        );
        // `?access_token=` is not a fragment parameter: the whole text is the token.
        assert_eq!(
            parse_token_input("x?access_token=t1").map(|p| p.access_token),
            Some("x?access_token=t1".into())
        );
        // An empty value does not match, as the regex's `[^&#]+` does not.
        assert_eq!(
            parse_token_input("x#access_token=&y").map(|p| p.access_token),
            Some("x#access_token=&y".into())
        );
        assert_eq!(
            parse_token_input("x#access_token=&access_token=t2").map(|p| p.access_token),
            Some("t2".into())
        );
    }

    #[test]
    fn writes_the_token_lifetime() {
        assert_eq!(expires_human(0), "expired");
        assert_eq!(expires_human(-5), "expired");
        assert_eq!(expires_human(90_061), "1d 1h");
        assert_eq!(expires_human(3_661), "1h 1m");
        assert_eq!(expires_human(86_400), "24h 0m");
    }

    #[test]
    fn parses_manual_auth_inputs() {
        assert_eq!(parse_manual_auth_input("   ", false), None);
        assert_eq!(parse_manual_auth_input("   ", true), None);

        assert_eq!(
            parse_manual_auth_input("  tok.bare ", false),
            Some(ManualAuthInput::Token(ParsedToken {
                access_token: "tok.bare".into(),
                expires_in_secs: DEFAULT_EXPIRES_IN,
            }))
        );

        assert_eq!(
            parse_manual_auth_input("  code-bare-1 ", true),
            Some(ManualAuthInput::Code {
                code: "code-bare-1".into(),
                redirect_uri: "oob".into(),
            })
        );

        assert_eq!(
            parse_manual_auth_input(
                "https://openapi.baidu.com/oauth/2.0/login_success?code=oob-code-1",
                true,
            ),
            Some(ManualAuthInput::Code {
                code: "oob-code-1".into(),
                redirect_uri: "oob".into(),
            })
        );

        assert_eq!(
            parse_manual_auth_input(
                "http://localhost:18923/callback?code=cb-code%2B1&state=s1",
                true,
            ),
            Some(ManualAuthInput::Code {
                code: "cb-code+1".into(),
                redirect_uri: "http://localhost:18923/callback".into(),
            })
        );

        assert_eq!(
            parse_manual_auth_input(
                "https://openapi.baidu.com/oauth/2.0/login_success#expires_in=3600&access_token=tok-frag",
                true,
            ),
            Some(ManualAuthInput::Token(ParsedToken {
                access_token: "tok-frag".into(),
                expires_in_secs: 3600,
            }))
        );
    }
}
