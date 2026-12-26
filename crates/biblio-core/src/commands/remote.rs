//! Remote storage operations for Baidu Netdisk.
//!
//! Config is persisted in `app_settings` as individual rows rather than a
//! dedicated table — keeps the settings surface uniform with the rest of
//! the app (LLM config, storage path, etc). Supports one-click OAuth2 loopback
//! callback (Implicit Grant or Authorization Code + `refresh_token`) as well
//! as the manual `oob` token fallback.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

use crate::library::PendingOAuth;
use crate::providers::baidu_netdisk::{
    BaiduError, BoundCallbackServer, CallbackOutcome, CancelSender, CancelToken,
    LEGACY_IP_REDIRECT_URI, PrehashedUpload, UploadResult, build_authorize_url,
    build_callback_authorize_url, build_oob_authorize_url, delete_files,
    exchange_authorization_code, get_account_info, get_quota, refresh_access_token, upload_file,
    upload_file_prehashed,
};
pub use crate::providers::baidu_netdisk::{
    DEFAULT_REDIRECT_URI, is_ip_callback_url, set_api_base_override,
};

const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(PartialEq, Debug, Clone, Serialize, Deserialize)]
pub struct RemoteConfig {
    pub enabled: bool,
    pub app_key: String,
    pub secret_key: String,
    pub redirect_uri: String,
    pub access_token: String,
    pub refresh_token: String,
    pub access_token_expires_at: i64,
    pub app_root: String,
    pub account_name: String,
    pub vip_type: Option<i32>,
    pub quota_total: Option<i64>,
    pub quota_used: Option<i64>,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            app_key: String::new(),
            secret_key: String::new(),
            redirect_uri: DEFAULT_REDIRECT_URI.to_string(),
            access_token: String::new(),
            refresh_token: String::new(),
            access_token_expires_at: 0,
            app_root: "/apps/biblio".to_string(),
            account_name: String::new(),
            vip_type: None,
            quota_total: None,
            quota_used: None,
        }
    }
}

#[derive(PartialEq, Debug, Clone, Serialize, Deserialize)]
pub struct OAuthStartResult {
    pub authorize_url: String,
    pub redirect_uri: String,
}

pub(crate) async fn read_setting(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM app_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    row.map(|r| r.0)
}

pub(crate) async fn write_setting(
    pool: &sqlx::SqlitePool,
    key: &str,
    value: &str,
) -> Result<(), String> {
    sqlx::query("INSERT OR REPLACE INTO app_settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(value)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn load_config(pool: &sqlx::SqlitePool) -> RemoteConfig {
    let enabled = read_setting(pool, "remote_enabled")
        .await
        .and_then(|v| v.parse::<bool>().ok())
        .unwrap_or(false);
    let app_key = read_setting(pool, "remote_app_key")
        .await
        .unwrap_or_default();
    let secret_key = read_setting(pool, "remote_secret_key")
        .await
        .unwrap_or_default();
    let redirect_uri = read_setting(pool, "remote_redirect_uri")
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != LEGACY_IP_REDIRECT_URI)
        .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string());
    let access_token = read_setting(pool, "remote_access_token")
        .await
        .unwrap_or_default();
    let refresh_token = read_setting(pool, "remote_refresh_token")
        .await
        .unwrap_or_default();
    let access_token_expires_at = read_setting(pool, "remote_access_token_expires_at")
        .await
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let app_root = read_setting(pool, "remote_app_root")
        .await
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/apps/biblio".to_string());
    let account_name = read_setting(pool, "remote_account_name")
        .await
        .unwrap_or_default();
    let vip_type = read_setting(pool, "remote_vip_type")
        .await
        .and_then(|v| v.parse::<i32>().ok());
    let quota_total = read_setting(pool, "remote_quota_total")
        .await
        .and_then(|v| v.parse::<i64>().ok());
    let quota_used = read_setting(pool, "remote_quota_used")
        .await
        .and_then(|v| v.parse::<i64>().ok());

    RemoteConfig {
        enabled,
        app_key,
        secret_key,
        redirect_uri,
        access_token,
        refresh_token,
        access_token_expires_at,
        app_root,
        account_name,
        vip_type,
        quota_total,
        quota_used,
    }
}

async fn save_config(pool: &sqlx::SqlitePool, cfg: &RemoteConfig) -> Result<(), String> {
    write_setting(pool, "remote_enabled", &cfg.enabled.to_string()).await?;
    write_setting(pool, "remote_app_key", &cfg.app_key).await?;
    write_setting(pool, "remote_secret_key", &cfg.secret_key).await?;
    write_setting(pool, "remote_redirect_uri", &cfg.redirect_uri).await?;
    write_setting(pool, "remote_access_token", &cfg.access_token).await?;
    write_setting(pool, "remote_refresh_token", &cfg.refresh_token).await?;
    write_setting(
        pool,
        "remote_access_token_expires_at",
        &cfg.access_token_expires_at.to_string(),
    )
    .await?;
    write_setting(pool, "remote_app_root", &cfg.app_root).await?;
    write_setting(pool, "remote_account_name", &cfg.account_name).await?;
    write_setting(
        pool,
        "remote_vip_type",
        &cfg.vip_type.map(|v| v.to_string()).unwrap_or_default(),
    )
    .await?;
    write_setting(
        pool,
        "remote_quota_total",
        &cfg.quota_total.map(|v| v.to_string()).unwrap_or_default(),
    )
    .await?;
    write_setting(
        pool,
        "remote_quota_used",
        &cfg.quota_used.map(|v| v.to_string()).unwrap_or_default(),
    )
    .await?;
    Ok(())
}

type AuthCoord<'a> = (&'a AsyncMutex<()>, &'a AsyncMutex<()>, &'a AtomicU64);

pub async fn ensure_access_token(pool: &sqlx::SqlitePool) -> Result<String, String> {
    ensure_access_token_inner(pool, None, None).await
}

pub(crate) async fn ensure_access_token_for_service(
    services: &crate::Services,
) -> Result<String, String> {
    ensure_access_token_inner(
        &services.pool,
        Some((
            &services.token_refresh_lock,
            &services.auth_config_lock,
            &services.auth_generation,
        )),
        None,
    )
    .await
}

async fn ensure_access_token_inner(
    pool: &sqlx::SqlitePool,
    auth_coord: Option<AuthCoord<'_>>,
    oauth_base: Option<&str>,
) -> Result<String, String> {
    #[cfg(not(test))]
    let _ = oauth_base;

    let cfg = load_config(pool).await;
    if !cfg.enabled || cfg.access_token.is_empty() {
        return Err("REMOTE_NOT_AUTHENTICATED".into());
    }

    let now = chrono::Utc::now().timestamp();
    if cfg.access_token_expires_at > now + 60 {
        return Ok(cfg.access_token);
    }

    if cfg.refresh_token.trim().is_empty()
        || cfg.secret_key.trim().is_empty()
        || cfg.app_key.trim().is_empty()
    {
        return Err("ACCESS_TOKEN_EXPIRED".into());
    }

    let _refresh_guard = match auth_coord {
        Some((refresh_lock, _, _)) => Some(refresh_lock.lock().await),
        None => None,
    };

    // Snapshot session state under `auth_config_lock` without holding it across I/O.
    let (gen_before, cfg, orig_session) = {
        let _cfg_guard = match auth_coord {
            Some((_, cfg_lock, _)) => Some(cfg_lock.lock().await),
            None => None,
        };
        let gen_before = auth_coord.map(|(_, _, g)| g.load(Ordering::SeqCst));
        let cfg = load_config(pool).await;
        if !cfg.enabled || cfg.access_token.is_empty() {
            return Err("REMOTE_NOT_AUTHENTICATED".into());
        }
        let now = chrono::Utc::now().timestamp();
        if cfg.access_token_expires_at > now + 60 {
            return Ok(cfg.access_token);
        }
        if cfg.refresh_token.trim().is_empty()
            || cfg.secret_key.trim().is_empty()
            || cfg.app_key.trim().is_empty()
        {
            return Err("ACCESS_TOKEN_EXPIRED".into());
        }
        let orig = (
            cfg.app_key.clone(),
            cfg.secret_key.clone(),
            cfg.access_token.clone(),
            cfg.refresh_token.clone(),
        );
        (gen_before, cfg, orig)
    };

    let refreshed = match oauth_base {
        #[cfg(test)]
        Some(base) => {
            crate::providers::baidu_netdisk::refresh_access_token_with_base(
                &cfg.app_key,
                &cfg.secret_key,
                &cfg.refresh_token,
                base,
            )
            .await
        }
        _ => refresh_access_token(&cfg.app_key, &cfg.secret_key, &cfg.refresh_token).await,
    }
    .map_err(|e| e.to_command_error())?;

    let new_token = refreshed
        .access_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "ACCESS_TOKEN_EXPIRED".to_string())?;
    let expires_in = refreshed.expires_in.filter(|&v| v > 0).unwrap_or(2_592_000);

    // Re-check session ownership under `auth_config_lock` before committing so an
    // intervening logout or re-login cannot be overwritten by a stale refresh.
    let _cfg_guard = match auth_coord {
        Some((_, cfg_lock, _)) => Some(cfg_lock.lock().await),
        None => None,
    };
    if let Some(before) = gen_before
        && let Some((_, _, g)) = auth_coord
        && g.load(Ordering::SeqCst) != before
    {
        let latest = load_config(pool).await;
        if !latest.enabled || latest.access_token.is_empty() {
            return Err("REMOTE_NOT_AUTHENTICATED".into());
        }
        return Err("Remote authentication session changed".into());
    }
    let mut current = load_config(pool).await;
    if !current.enabled || current.access_token.is_empty() {
        return Err("REMOTE_NOT_AUTHENTICATED".into());
    }
    if (
        &current.app_key,
        &current.secret_key,
        &current.access_token,
        &current.refresh_token,
    ) != (
        &orig_session.0,
        &orig_session.1,
        &orig_session.2,
        &orig_session.3,
    ) {
        return Err("Remote authentication session changed".into());
    }

    if let Some(new_rt) = refreshed.refresh_token.filter(|s| !s.trim().is_empty()) {
        current.refresh_token = new_rt;
    }
    current.access_token = new_token.clone();
    current.access_token_expires_at = chrono::Utc::now().timestamp() + expires_in;
    save_config(pool, &current).await?;
    Ok(new_token)
}

pub async fn remote_config_get(app: crate::Library) -> Result<RemoteConfig, String> {
    let pool = app.pool.clone();
    Ok(load_config(&pool).await)
}

pub async fn remote_get_authorize_url(app_key: String) -> Result<String, String> {
    build_authorize_url(&app_key).map_err(|e: BaiduError| e.to_command_error())
}

pub async fn remote_get_oob_authorize_url(
    app_key: String,
    use_code_flow: bool,
) -> Result<String, String> {
    build_oob_authorize_url(&app_key, use_code_flow).map_err(|e: BaiduError| e.to_command_error())
}

struct LoginParams {
    app_key: String,
    secret_key: Option<String>,
    access_token: String,
    refresh_token: Option<String>,
    expires_in_secs: i64,
    app_root: Option<String>,
}

async fn verify_and_save_login(
    app: &crate::Services,
    mut cancel: CancelToken,
    login: LoginParams,
) -> Result<RemoteConfig, String> {
    let app_key = login.app_key.trim().to_string();
    if app_key.is_empty() {
        return Err("AppKey is required".into());
    }
    let access_token = login.access_token.trim().to_string();
    if access_token.is_empty() {
        return Err("Access token is required".into());
    }

    // Cancellation can interrupt HTTP and lock contention. Once the write
    // starts, finish it and report its actual outcome to the caller.
    let (info, quota, _cfg_guard) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(BaiduError::cancelled().message),
        result = async {
            let info = get_account_info(&access_token)
                .await
                .map_err(|e| e.to_command_error())?;
            let quota = get_quota(&access_token).await.ok();
            Ok::<_, String>((info, quota, app.auth_config_lock.lock().await))
        } => result?,
    };
    app.auth_generation.fetch_add(1, Ordering::SeqCst);
    let pool = &app.pool;
    let mut cfg = load_config(pool).await;
    cfg.enabled = true;
    cfg.app_key = app_key;
    if let Some(sk) = login.secret_key {
        cfg.secret_key = sk.trim().to_string();
    }
    cfg.access_token = access_token;
    cfg.refresh_token = login.refresh_token.unwrap_or_default();
    cfg.access_token_expires_at = chrono::Utc::now().timestamp() + login.expires_in_secs.max(1);
    if let Some(root) = login
        .app_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.app_root = root.to_owned();
    }
    cfg.account_name = info.display_name().to_string();
    cfg.vip_type = Some(info.vip_type);
    if let Some(q) = quota {
        cfg.quota_total = Some(q.total);
        cfg.quota_used = Some(q.used);
    } else {
        cfg.quota_total = None;
        cfg.quota_used = None;
    }

    save_config(pool, &cfg).await?;
    Ok(cfg)
}

pub async fn remote_login(
    app: crate::Library,
    app_key: String,
    access_token: String,
    expires_in_secs: i64,
    app_root: Option<String>,
) -> Result<RemoteConfig, String> {
    verify_and_save_login(
        &app,
        CancelToken::never(),
        LoginParams {
            app_key,
            secret_key: None,
            access_token,
            refresh_token: None,
            expires_in_secs,
            app_root,
        },
    )
    .await
}

/// Exchange an authorization code (typically obtained via `redirect_uri=oob`)
/// for an access token and refresh token, then verify and persist the session.
pub async fn remote_login_with_code(
    app: crate::Library,
    app_key: String,
    secret_key: String,
    code: String,
    redirect_uri: Option<String>,
    app_root: Option<String>,
) -> Result<RemoteConfig, String> {
    let app_key = app_key.trim().to_string();
    if app_key.is_empty() {
        return Err("AppKey is required".into());
    }
    let secret_key = secret_key.trim().to_string();
    if secret_key.is_empty() {
        return Err("SecretKey is required to exchange an authorization code".into());
    }
    let code = code.trim().to_string();
    if code.is_empty() {
        return Err("Authorization code is required".into());
    }
    let effective_redirect = redirect_uri
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "oob".to_string());

    let resp = exchange_authorization_code(&app_key, &secret_key, &code, &effective_redirect)
        .await
        .map_err(|e| e.message)?;
    let access_token = resp
        .access_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Baidu OAuth token exchange returned no access_token".to_string())?;
    let refresh_token = resp
        .refresh_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let expires_in = resp.expires_in.filter(|&v| v > 0).unwrap_or(2_592_000);

    verify_and_save_login(
        &app,
        CancelToken::never(),
        LoginParams {
            app_key,
            secret_key: Some(secret_key),
            access_token,
            refresh_token,
            expires_in_secs: expires_in,
            app_root,
        },
    )
    .await
}

/// Start a one-click loopback OAuth2 flow (sign-in or re-authentication).
/// Binds the local callback HTTP server before returning `authorize_url` so
/// the browser redirect always finds a listening port, then emits
/// `remote-auth-status` once the browser completes or fails authorization.
pub async fn remote_oauth_start(
    app: crate::Library,
    app_key: String,
    secret_key: Option<String>,
    redirect_uri: Option<String>,
    app_root: Option<String>,
) -> Result<OAuthStartResult, String> {
    // Serialize replacement through listener release, bind and registration.
    let mut pending = app.oauth_cancel.lock().await;
    stop_oauth(&mut pending).await;
    let pool = &app.pool;
    let uri = match redirect_uri.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(uri) => uri.to_owned(),
        None => load_config(pool).await.redirect_uri,
    };
    let server = BoundCallbackServer::bind(&uri)
        .await
        .map_err(|e| e.to_command_error())?;
    let (effective_app_key, effective_secret, effective_root) = {
        let _cfg_guard = app.auth_config_lock.lock().await;
        let mut cfg = load_config(pool).await;
        if !app_key.trim().is_empty() {
            cfg.app_key = app_key.trim().to_owned();
        }
        let effective_app_key = cfg.app_key.trim().to_owned();
        if effective_app_key.is_empty() {
            return Err("AppKey is required".into());
        }
        if let Some(secret) = secret_key {
            cfg.secret_key = secret.trim().to_owned();
        }
        cfg.redirect_uri = uri;
        if let Some(root) = app_root.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            cfg.app_root = root.to_owned();
        }
        save_config(pool, &cfg).await?;
        (effective_app_key, cfg.secret_key, cfg.app_root)
    };
    let bound_redirect_uri = server.redirect_uri.clone();
    let use_code_flow = !effective_secret.is_empty();
    let state = crate::services::container::random_token();
    let authorize_url = build_callback_authorize_url(
        &effective_app_key,
        &bound_redirect_uri,
        use_code_flow,
        &state,
    )
    .map_err(|e| e.to_command_error())?;

    let (cancel_tx, cancel_rx) = CancelSender::new();
    let oauth_id = app.oauth_seq.fetch_add(1, Ordering::Relaxed);
    let (released_tx, released) = tokio::sync::oneshot::channel();
    *pending = Some(PendingOAuth {
        released,
        id: oauth_id,
        cancel: cancel_tx,
    });

    let services = (*app).clone();
    let bound_for_cb = bound_redirect_uri.clone();
    tokio::spawn(async move {
        let mut cancel = cancel_rx.clone();
        let services_cb = services.clone();
        let wait_res = server
            .wait(
                state,
                use_code_flow,
                OAUTH_TIMEOUT,
                cancel_rx,
                move |outcome| {
                    Box::pin(async move {
                        let (access_token, refresh_token, expires_in) = match outcome {
                            CallbackOutcome::Code(code) => {
                                let resp = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return Err(BaiduError::cancelled().message),
                                    result = exchange_authorization_code(
                                        &effective_app_key,
                                        &effective_secret,
                                        &code,
                                        &bound_for_cb,
                                    ) => result.map_err(|e| e.message)?,
                                };
                                (
                                    resp.access_token.unwrap_or_default(),
                                    resp.refresh_token.filter(|s| !s.trim().is_empty()),
                                    resp.expires_in.filter(|&v| v > 0).unwrap_or(2_592_000),
                                )
                            }
                            CallbackOutcome::Token {
                                access_token,
                                expires_in,
                            } => (access_token, None, expires_in),
                        };

                        let updated = verify_and_save_login(
                            &services_cb,
                            cancel,
                            LoginParams {
                                app_key: effective_app_key,
                                secret_key: Some(effective_secret),
                                access_token,
                                refresh_token,
                                expires_in_secs: expires_in,
                                app_root: Some(effective_root),
                            },
                        )
                        .await?;
                        let _ = services_cb.emit(
                            "remote-auth-status",
                            serde_json::json!({ "status": "connected", "config": updated }),
                        );
                        Ok(())
                    })
                },
            )
            .await;

        let _ = released_tx.send(wait_res.is_ok());
        let is_current = {
            let mut guard = services.oauth_cancel.lock().await;
            if guard.as_ref().is_some_and(|p| p.id == oauth_id) {
                *guard = None;
                true
            } else {
                false
            }
        };

        if !is_current {
            return;
        }

        match wait_res {
            Ok(()) => {}
            Err(e) if e.is_cancelled() => {
                let _ = services.emit(
                    "remote-auth-status",
                    serde_json::json!({ "status": "cancelled" }),
                );
            }
            Err(e) => {
                let _ = services.emit(
                    "remote-auth-status",
                    serde_json::json!({
                        "status": "error",
                        "error": e.to_command_error(),
                    }),
                );
            }
        }
    });

    Ok(OAuthStartResult {
        authorize_url,
        redirect_uri: bound_redirect_uri,
    })
}

async fn stop_oauth(slot: &mut Option<PendingOAuth>) -> bool {
    let Some(pending) = slot.as_mut() else {
        return false;
    };
    pending.cancel.cancel();
    // A completed save has already emitted connected, even if cancellation
    // arrived while SQLite was writing or the listener was shutting down.
    let connected = (&mut pending.released).await.unwrap_or(false);
    *slot = None;
    !connected
}

pub async fn remote_oauth_cancel(app: crate::Library) -> Result<(), String> {
    if stop_oauth(&mut *app.oauth_cancel.lock().await).await {
        let _ = app.emit(
            "remote-auth-status",
            serde_json::json!({ "status": "cancelled" }),
        );
    }
    Ok(())
}

/// Refresh stored account profile (`account_name`, `vip_type`), storage quota,
/// and (when `refresh_token` is present) expired access tokens.
pub async fn remote_refresh_account(app: crate::Library) -> Result<RemoteConfig, String> {
    let gen_before = app.auth_generation.load(Ordering::SeqCst);
    let token = ensure_access_token_for_service(&app).await?;
    let info = get_account_info(&token)
        .await
        .map_err(|e| e.to_command_error())?;
    let quota = get_quota(&token).await.ok();

    let _cfg_guard = app.auth_config_lock.lock().await;
    if app.auth_generation.load(Ordering::SeqCst) != gen_before {
        return Err("REMOTE_NOT_AUTHENTICATED".into());
    }
    let mut cfg = load_config(&app.pool).await;
    if !cfg.enabled || cfg.access_token.is_empty() {
        return Err("REMOTE_NOT_AUTHENTICATED".into());
    }
    cfg.account_name = info.display_name().to_string();
    cfg.vip_type = Some(info.vip_type);
    if let Some(q) = quota {
        cfg.quota_total = Some(q.total);
        cfg.quota_used = Some(q.used);
    }
    save_config(&app.pool, &cfg).await?;
    Ok(cfg)
}

pub async fn remote_logout(app: crate::Library) -> Result<(), String> {
    stop_oauth(&mut *app.oauth_cancel.lock().await).await;
    let _cfg_guard = app.auth_config_lock.lock().await;
    app.auth_generation.fetch_add(1, Ordering::SeqCst);

    let mut cfg = load_config(&app.pool).await;
    cfg.enabled = false;
    cfg.access_token = String::new();
    cfg.refresh_token = String::new();
    cfg.access_token_expires_at = 0;
    cfg.account_name = String::new();
    cfg.vip_type = None;
    cfg.quota_total = None;
    cfg.quota_used = None;
    save_config(&app.pool, &cfg).await
}

/// Upload helper usable from other command handlers (e.g. `file_create`
/// when `storage_kind == remote`). Handles token refresh transparently.
pub async fn upload_to_remote(
    pool: &sqlx::SqlitePool,
    local_path: &std::path::Path,
    remote_path: &str,
    on_progress: impl FnMut(crate::providers::baidu_netdisk::UploadPhase, i64, i64),
) -> Result<UploadResult, String> {
    let access_token = ensure_access_token(pool).await?;
    upload_file(&access_token, local_path, remote_path, on_progress)
        .await
        .map_err(|e: BaiduError| e.to_command_error())
}

pub(crate) async fn upload_prehashed_to_remote<F: Future<Output = ()> + Send>(
    services: &crate::Services,
    file: PrehashedUpload<'_>,
    cancel: CancelToken,
    on_upload_id: impl FnMut(String) -> F,
    on_progress: impl FnMut(crate::providers::baidu_netdisk::UploadPhase, i64, i64),
) -> Result<UploadResult, BaiduError> {
    let access_token = ensure_access_token_for_service(services)
        .await
        .map_err(|e| {
            if e == "ACCESS_TOKEN_EXPIRED" {
                BaiduError::new(crate::providers::baidu_netdisk::BaiduErrorKind::AuthExpired, e)
            } else {
                BaiduError::from(e)
            }
        })?;
    upload_file_prehashed(&access_token, file, cancel, on_upload_id, on_progress).await
}

pub async fn delete_on_remote(pool: &sqlx::SqlitePool, remote_path: &str) -> Result<(), String> {
    delete_many_on_remote(pool, &[remote_path.to_string()]).await
}

pub async fn delete_many_on_remote(
    pool: &sqlx::SqlitePool,
    remote_paths: &[String],
) -> Result<(), String> {
    if remote_paths.is_empty() {
        return Ok(());
    }
    let access_token = ensure_access_token(pool).await?;
    delete_files(&access_token, remote_paths)
        .await
        .map_err(|e: BaiduError| e.to_command_error())
}

/// Delete a file's remote object(s), handling both layouts: a single 'bbx1'
/// object at `single_remote_path`, or every part object of a 'bbx1-split' file
/// (looked up from `remote_parts`). All part paths are deleted in batches of
/// up to 100 in `filemanager?opera=delete`.
pub async fn delete_on_remote_for_file(
    pool: &sqlx::SqlitePool,
    file_id: i64,
    single_remote_path: &str,
) -> Result<(), String> {
    let parts: Vec<(String,)> = sqlx::query_as(
        "SELECT object_name FROM remote_parts WHERE file_id = ? ORDER BY part_index",
    )
    .bind(file_id)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let access_token = ensure_access_token(pool).await?;

    if parts.is_empty() {
        return delete_files(&access_token, &[single_remote_path.to_string()])
            .await
            .map_err(|e: BaiduError| e.to_command_error());
    }

    let roots = crate::commands::settings::load_path_roots(pool).await?;
    let app_root = roots.app_root.trim_end_matches('/');
    let paths: Vec<String> = parts
        .into_iter()
        .map(|(object_name,)| format!("{app_root}/{object_name}"))
        .collect();
    delete_files(&access_token, &paths)
        .await
        .map_err(|e: BaiduError| e.to_command_error())
}

/// Push a batch of file IDs into the upload worker queue and return immediately.
pub async fn file_upload_to_remote(app: crate::Library, file_ids: Vec<i64>) -> Result<(), String> {
    for file_id in file_ids {
        app.queues.upload.enqueue(file_id)?;
    }
    Ok(())
}

/// Cancel a queued or active remote upload.
pub async fn file_cancel_upload(app: crate::Library, file_id: i64) -> Result<bool, String> {
    Ok(app.queues.upload.cancel(&app, file_id).await)
}

/// Push a batch of file IDs into the download worker queue.
pub async fn file_download_from_remote(
    app: crate::Library,
    file_ids: Vec<i64>,
) -> Result<(), String> {
    for file_id in file_ids {
        app.queues.download.enqueue(file_id)?;
    }
    Ok(())
}

/// Cancel a queued or active remote download.
pub async fn file_cancel_download(app: crate::Library, file_id: i64) -> Result<bool, String> {
    Ok(app.queues.download.cancel(&app, file_id).await)
}

/// Push a batch of file IDs into the delete worker queue.
pub async fn file_delete_via_worker(app: crate::Library, file_ids: Vec<i64>) -> Result<(), String> {
    use crate::services::delete_worker::DeleteJob;

    let sender = &app.queues.delete;
    for file_id in file_ids {
        sender
            .send(DeleteJob { file_id })
            .map_err(|e| format!("Delete queue is closed: {e}"))?;
    }
    Ok(())
}

/// Return the device's container encryption key (base64), generating it on
/// first call.
pub async fn remote_recovery_key(app: crate::Library) -> Result<String, String> {
    use base64::Engine;
    let pool = app.pool.clone();
    let key = crate::services::container::get_or_create_key(&pool).await?;
    Ok(base64::engine::general_purpose::STANDARD.encode(key))
}

/// Count remote files still stored raw (uploaded before the container
/// feature). Drives the "encrypt N existing cloud files" UI affordance.
pub async fn remote_legacy_count(app: crate::Library) -> Result<i64, String> {
    let pool = app.pool.clone();
    let row: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM files WHERE storage_kind = 'remote' AND remote_container IS NULL",
    )
    .fetch_one(&pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.0)
}

/// Enqueue specific file IDs for re-encryption (download -> wrap -> re-upload ->
/// delete raw).
pub async fn file_reencrypt_remote(app: crate::Library, file_ids: Vec<i64>) -> Result<(), String> {
    use crate::services::reencrypt_worker::ReencryptJob;

    let sender = &app.queues.reencrypt;
    for file_id in file_ids {
        sender
            .send(ReencryptJob { file_id })
            .map_err(|e| format!("Re-encrypt queue is closed: {e}"))?;
    }
    Ok(())
}

/// Enqueue every raw legacy remote file for re-encryption and return how many
/// were queued.
pub async fn file_reencrypt_legacy(app: crate::Library) -> Result<i64, String> {
    use crate::services::reencrypt_worker::ReencryptJob;

    let pool = app.pool.clone();
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM files WHERE storage_kind = 'remote' AND remote_container IS NULL",
    )
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let sender = &app.queues.reencrypt;
    let count = rows.len() as i64;
    for (file_id,) in rows {
        sender
            .send(ReencryptJob { file_id })
            .map_err(|e| format!("Re-encrypt queue is closed: {e}"))?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Library;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    async fn spawn_paused_oauth_server() -> (
        String,
        oneshot::Receiver<()>,
        oneshot::Sender<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (hit_tx, hit_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while let Ok(n) = stream.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let _ = hit_tx.send(());
                let _ = release_rx.await;
                let body = r#"{"access_token":"stale-refreshed-tok","refresh_token":"stale-rt","expires_in":3600}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://{addr}"), hit_rx, release_tx)
    }

    #[tokio::test]
    async fn cancel_interrupts_in_flight_code_exchange_and_releases_listener() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let lib = Library::open(dir.path().to_owned(), move |name, payload| {
            if name == "remote-auth-status" {
                let _ = tx.send(payload);
            }
        })
        .await
        .unwrap();
        let flow = remote_oauth_start(
            lib.clone(),
            "key".into(),
            Some("secret".into()),
            Some("http://localhost:0/callback".into()),
            None,
        )
        .await
        .unwrap();
        let url = reqwest::Url::parse(&flow.authorize_url).unwrap();
        let (_, state) = url.query_pairs().find(|(key, _)| key == "state").unwrap();
        let (base, hit, _release) = spawn_paused_oauth_server().await;
        set_api_base_override(Some(base));
        let callback = format!("{}?code=test&state={state}", flow.redirect_uri);
        let browser = tokio::spawn(reqwest::get(callback));
        let started = tokio::time::timeout(Duration::from_secs(5), hit).await;
        set_api_base_override(None);
        started.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(2), remote_oauth_cancel(lib.clone()))
            .await
            .unwrap()
            .unwrap();
        browser.await.unwrap().unwrap();
        assert_eq!(events.try_recv().unwrap()["status"], "cancelled");
        assert!(events.try_recv().is_err());
        assert!(!load_config(&lib.pool).await.enabled);
        BoundCallbackServer::bind(&flow.redirect_uri).await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_oauth_starts_replace_listener_and_preserve_config() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        let first = remote_oauth_start(
            lib.clone(),
            "key".into(),
            None,
            Some("http://localhost:0/callback".into()),
            None,
        )
        .await
        .unwrap();
        let uri = first.redirect_uri;
        let (a, b) = tokio::join!(
            remote_oauth_start(lib.clone(), "new".into(), None, Some(uri.clone()), None),
            remote_oauth_start(
                lib.clone(),
                String::new(),
                None,
                Some(uri.clone()),
                Some("/apps/edited".into())
            ),
        );
        assert_eq!(a.unwrap().redirect_uri, uri);
        assert_eq!(b.unwrap().redirect_uri, uri);
        let cfg = load_config(&lib.pool).await;
        assert_eq!(cfg.app_key, "new");
        assert_eq!(cfg.app_root, "/apps/edited");
        assert_eq!(lib.oauth_cancel.lock().await.as_ref().unwrap().id, 3);
        remote_oauth_cancel(lib.clone()).await.unwrap();
        BoundCallbackServer::bind(&uri).await.unwrap();
    }

    #[tokio::test]
    async fn in_flight_token_refresh_does_not_undo_logout() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        save_config(
            &lib.pool,
            &RemoteConfig {
                enabled: true,
                app_key: "app-k".into(),
                secret_key: "sec-k".into(),
                access_token: "old-tok".into(),
                refresh_token: "old-rt".into(),
                access_token_expires_at: 100,
                ..RemoteConfig::default()
            },
        )
        .await
        .unwrap();

        let (base_url, hit_rx, release_tx) = spawn_paused_oauth_server().await;
        let services = (*lib).clone();
        let refresh_handle = tokio::spawn(async move {
            ensure_access_token_inner(
                &services.pool,
                Some((
                    &services.token_refresh_lock,
                    &services.auth_config_lock,
                    &services.auth_generation,
                )),
                Some(&base_url),
            )
            .await
        });

        hit_rx.await.unwrap();

        // Logout must complete immediately without blocking on the in-flight OAuth request.
        tokio::time::timeout(Duration::from_millis(500), remote_logout(lib.clone()))
            .await
            .expect("logout should not block on in-flight token refresh")
            .unwrap();

        let _ = release_tx.send(());
        let err = refresh_handle.await.unwrap().unwrap_err();
        assert_eq!(err, "REMOTE_NOT_AUTHENTICATED");

        let cfg = remote_config_get(lib).await.unwrap();
        assert!(!cfg.enabled);
        assert!(cfg.access_token.is_empty());
        assert!(cfg.refresh_token.is_empty());
    }

    #[tokio::test]
    async fn in_flight_token_refresh_does_not_overwrite_new_session() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        save_config(
            &lib.pool,
            &RemoteConfig {
                enabled: true,
                app_key: "app-k".into(),
                secret_key: "sec-k".into(),
                access_token: "old-tok".into(),
                refresh_token: "old-rt".into(),
                access_token_expires_at: 100,
                ..RemoteConfig::default()
            },
        )
        .await
        .unwrap();

        let (base_url, hit_rx, release_tx) = spawn_paused_oauth_server().await;
        let services = (*lib).clone();
        let refresh_handle = tokio::spawn(async move {
            ensure_access_token_inner(
                &services.pool,
                Some((
                    &services.token_refresh_lock,
                    &services.auth_config_lock,
                    &services.auth_generation,
                )),
                Some(&base_url),
            )
            .await
        });

        hit_rx.await.unwrap();

        // Simulate signing in with a fresh session while the old refresh was mid-flight.
        {
            let _guard = lib.auth_config_lock.lock().await;
            lib.auth_generation.fetch_add(1, Ordering::SeqCst);
            let mut new_cfg = load_config(&lib.pool).await;
            new_cfg.enabled = true;
            new_cfg.access_token = "new-session-tok".into();
            new_cfg.refresh_token = "new-session-rt".into();
            new_cfg.access_token_expires_at = chrono::Utc::now().timestamp() + 3600;
            save_config(&lib.pool, &new_cfg).await.unwrap();
        }

        let _ = release_tx.send(());
        let err = refresh_handle.await.unwrap().unwrap_err();
        assert_eq!(err, "Remote authentication session changed");

        let cfg = remote_config_get(lib).await.unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.access_token, "new-session-tok");
        assert_eq!(cfg.refresh_token, "new-session-rt");
    }

    #[tokio::test]
    async fn load_config_migrates_legacy_ip_redirect_uri_and_keeps_custom_host() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();

        write_setting(&lib.pool, "remote_redirect_uri", LEGACY_IP_REDIRECT_URI)
            .await
            .unwrap();
        let migrated = load_config(&lib.pool).await;
        assert_eq!(migrated.redirect_uri, DEFAULT_REDIRECT_URI);

        write_setting(
            &lib.pool,
            "remote_redirect_uri",
            "http://dev.local:18923/callback",
        )
        .await
        .unwrap();
        let custom = load_config(&lib.pool).await;
        assert_eq!(custom.redirect_uri, "http://dev.local:18923/callback");
    }

    #[tokio::test]
    async fn remote_oauth_start_rejects_ip_host_without_persisting_it() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();

        let err = remote_oauth_start(
            lib.clone(),
            "app-k".into(),
            Some("sec-k".into()),
            Some("http://127.0.0.1:18923/callback".into()),
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("IP hosts"), "{err}");

        let cfg = remote_config_get(lib).await.unwrap();
        assert_eq!(cfg.redirect_uri, DEFAULT_REDIRECT_URI);
        assert!(cfg.app_key.is_empty());
        assert!(cfg.secret_key.is_empty());
    }
}
