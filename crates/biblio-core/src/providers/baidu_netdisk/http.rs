use std::sync::RwLock;
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::watch;

use super::types::{BaiduError, BaiduErrorKind};

pub(super) const DEFAULT_PAN_API_BASE: &str = "https://pan.baidu.com";
pub(super) const DEFAULT_PCS_API_BASE: &str = "https://d.pcs.baidu.com";
pub(super) const DEFAULT_OAUTH_API_BASE: &str = "https://openapi.baidu.com";

pub(super) const MAX_ATTEMPTS: usize = 5;
pub(super) const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);
pub(super) const RETRY_MAX_DELAY: Duration = Duration::from_secs(8);
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

static API_BASE_OVERRIDE: RwLock<Option<String>> = RwLock::new(None);

/// Test-only hook to redirect Baidu Pan / PCS / OAuth requests to a local mock
/// HTTP server.
#[doc(hidden)]
pub fn set_api_base_override(base: Option<String>) {
    let normalized = base.map(|b| b.trim_end_matches('/').to_string());
    *API_BASE_OVERRIDE.write().unwrap() = normalized;
}

pub(super) fn pan_api_base() -> String {
    API_BASE_OVERRIDE
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| DEFAULT_PAN_API_BASE.to_string())
}

pub(super) fn pcs_api_base() -> String {
    API_BASE_OVERRIDE
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| DEFAULT_PCS_API_BASE.to_string())
}

pub(super) fn oauth_api_base() -> String {
    API_BASE_OVERRIDE
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| DEFAULT_OAUTH_API_BASE.to_string())
}

/// Cooperative cancellation controller for long-running transfers and OAuth flows.
#[derive(Debug, Clone)]
pub struct CancelSender(watch::Sender<bool>);

/// Read-only cancellation handle checked by transfer workers and retry loops.
#[derive(Debug, Clone)]
pub struct CancelToken(Option<watch::Receiver<bool>>);

impl CancelSender {
    pub fn new() -> (Self, CancelToken) {
        let (tx, rx) = watch::channel(false);
        (Self(tx), CancelToken(Some(rx)))
    }

    pub fn cancel(&self) {
        let _ = self.0.send(true);
    }
}

impl CancelToken {
    /// A token that never cancels.
    pub fn never() -> Self {
        Self(None)
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.as_ref().is_some_and(|rx| *rx.borrow())
    }

    /// Resolves once cancellation is triggered. If constructed with
    /// [`CancelToken::never`], or if the sender is dropped without cancelling,
    /// pends forever so `tokio::select!` ignores the cancel arm.
    pub async fn cancelled(&mut self) {
        let Some(rx) = self.0.as_mut() else {
            std::future::pending::<()>().await;
            return;
        };
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
                return;
            }
        }
    }
}

#[derive(Deserialize)]
struct BaiduErrorBody {
    #[serde(default)]
    errno: Option<i32>,
    #[serde(default)]
    error_code: Option<i32>,
    #[serde(default)]
    errmsg: Option<String>,
    #[serde(default)]
    error_msg: Option<String>,
}

/// A failed Baidu HTTP request, carrying status, optional parsed Baidu errno,
/// and a redacted error message (never embedding `access_token`-bearing URLs).
#[derive(Debug, Clone)]
pub(super) struct RequestError {
    pub status: Option<reqwest::StatusCode>,
    pub errno: Option<i32>,
    pub message: String,
}

impl RequestError {
    pub(super) fn from_transport(e: reqwest::Error) -> Self {
        Self {
            status: e.status(),
            errno: None,
            message: format!("HTTP error: {}", e.without_url()),
        }
    }

    pub(super) async fn from_response(resp: reqwest::Response) -> Self {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let trimmed = body.trim();
        let mut errno = None;
        let mut detail = None;
        if !trimmed.is_empty()
            && let Ok(parsed) = serde_json::from_str::<BaiduErrorBody>(trimmed)
        {
            errno = parsed.errno.or(parsed.error_code);
            detail = parsed.errmsg.or(parsed.error_msg);
        }

        let message = if trimmed.is_empty() {
            format!("HTTP {status}")
        } else if let Some(code) = errno {
            let (_, hint) = BaiduError::explain_errno(code);
            let extra = detail
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            format!("HTTP {status} — {hint}{extra} [errno {code}]")
        } else {
            let snippet: String = trimmed.chars().take(300).collect();
            format!("HTTP {status} — {snippet}")
        };

        Self {
            status: Some(status),
            errno,
            message,
        }
    }

    pub(super) fn is_transient(&self) -> bool {
        match self.status {
            None => true,
            Some(s) => {
                s.is_server_error()
                    || s == reqwest::StatusCode::TOO_MANY_REQUESTS
                    || s.as_u16() == 509
            }
        }
    }

    pub(super) fn is_forbidden(&self) -> bool {
        self.status == Some(reqwest::StatusCode::FORBIDDEN)
    }
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<RequestError> for BaiduError {
    fn from(e: RequestError) -> Self {
        let kind = if e.status == Some(reqwest::StatusCode::UNAUTHORIZED) {
            BaiduErrorKind::AuthExpired
        } else if let Some(errno) = e.errno {
            BaiduError::explain_errno(errno).0
        } else if e.status == Some(reqwest::StatusCode::TOO_MANY_REQUESTS)
            || e.status.is_some_and(|s| s.as_u16() == 509)
        {
            BaiduErrorKind::RateLimited
        } else if e.status.is_none() {
            BaiduErrorKind::Network
        } else {
            BaiduErrorKind::Other
        };
        BaiduError {
            kind,
            errno: e.errno,
            message: e.message,
        }
    }
}

pub(super) async fn send_and_parse<T: serde::de::DeserializeOwned>(
    req: reqwest::RequestBuilder,
) -> Result<T, RequestError> {
    let resp = req.send().await.map_err(RequestError::from_transport)?;
    if !resp.status().is_success() {
        return Err(RequestError::from_response(resp).await);
    }
    resp.json::<T>().await.map_err(RequestError::from_transport)
}

pub(super) async fn with_retry<T, F>(label: &str, op: F) -> Result<T, BaiduError>
where
    T: serde::de::DeserializeOwned,
    F: FnMut() -> reqwest::RequestBuilder,
{
    with_retry_cancellable(label, CancelToken::never(), op).await
}

pub(super) async fn with_retry_cancellable<T, F>(
    label: &str,
    cancel: CancelToken,
    mut op: F,
) -> Result<T, BaiduError>
where
    T: serde::de::DeserializeOwned,
    F: FnMut() -> reqwest::RequestBuilder,
{
    retry_loop_cancellable(
        label,
        RETRY_BASE_DELAY,
        cancel,
        RequestError::is_transient,
        BaiduError::from,
        BaiduError::cancelled,
        || send_and_parse::<T>(op()),
    )
    .await
}

pub(super) async fn retry_loop<T, E, BE, F, Fut, R, M>(
    label: &str,
    base_delay: Duration,
    retryable: R,
    to_err: M,
    op: F,
) -> Result<T, BE>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    R: Fn(&E) -> bool,
    M: Fn(E) -> BE,
    BE: std::fmt::Display,
{
    retry_loop_cancellable(
        label,
        base_delay,
        CancelToken::never(),
        retryable,
        to_err,
        || unreachable!("CancelToken::never() never cancels"),
        op,
    )
    .await
}

pub(super) async fn retry_loop_cancellable<T, E, BE, F, Fut, R, M, C>(
    label: &str,
    base_delay: Duration,
    mut cancel: CancelToken,
    retryable: R,
    to_err: M,
    on_cancel: C,
    mut op: F,
) -> Result<T, BE>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    R: Fn(&E) -> bool,
    M: Fn(E) -> BE,
    C: Fn() -> BE,
    BE: std::fmt::Display,
{
    let mut delay = base_delay;
    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.is_cancelled() {
            return Err(on_cancel());
        }
        let outcome = tokio::select! {
            _ = cancel.cancelled() => return Err(on_cancel()),
            res = op() => res,
        };
        match outcome {
            Ok(v) => return Ok(v),
            Err(e) => {
                let transient = retryable(&e);
                let err = to_err(e);
                if attempt == MAX_ATTEMPTS || !transient {
                    if attempt > 1 {
                        eprintln!("Baidu {label} failed after {attempt} attempts: {err}");
                    }
                    return Err(err);
                }
                eprintln!(
                    "Baidu {label} transient failure (attempt {attempt}/{MAX_ATTEMPTS}), \
                     retrying in {}ms: {err}",
                    delay.as_millis(),
                );
                if !delay.is_zero() {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(on_cancel()),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                delay = (delay * 2).min(RETRY_MAX_DELAY);
            }
        }
    }
    unreachable!("loop returns on the final attempt")
}
