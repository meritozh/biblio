use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

use super::auth::DEFAULT_REDIRECT_URI;
use super::http::CancelToken;
use super::types::{BaiduError, BaiduErrorKind};

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024;
const SOCKET_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Parsed payload received from the OAuth2 loopback callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackOutcome {
    Token {
        access_token: String,
        expires_in: i64,
    },
    Code(String),
}

/// Bound local HTTP server waiting for Baidu's OAuth2 redirect.
pub struct BoundCallbackServer {
    pub redirect_uri: String,
    callback_path: String,
    token_post_path: String,
    listeners: Vec<TcpListener>,
}

#[derive(Debug)]
struct ParsedRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: &'static str,
    content_type: &'static str,
    body: String,
}

impl HttpResponse {
    fn html(status: &'static str, body: String) -> Self {
        Self {
            status,
            content_type: "text/html; charset=utf-8",
            body,
        }
    }

    fn json(status: &'static str, body: String) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body,
        }
    }

    fn no_content() -> Self {
        Self {
            status: "204 No Content",
            content_type: "text/plain; charset=utf-8",
            body: String::new(),
        }
    }
}

#[derive(Deserialize)]
struct BridgeTokenPayload {
    access_token: Option<String>,
    expires_in: Option<i64>,
    state: Option<String>,
    error: Option<String>,
}

impl BoundCallbackServer {
    /// Validate `configured_redirect_uri` (must be `http://<loopback-host>:<port>/...`
    /// such as `http://localhost:18923/callback`, rejecting IP hosts because Baidu
    /// Pan does not allow IP hosts in OAuth callback URLs) and bind the local TCP
    /// listener(s) before the browser opens the authorize URL.
    pub async fn bind(configured_redirect_uri: &str) -> Result<Self, BaiduError> {
        let raw = configured_redirect_uri.trim();
        let target = if raw.is_empty() {
            DEFAULT_REDIRECT_URI
        } else {
            raw
        };
        let (host, port, callback_path) = parse_loopback_redirect_uri(target)?;

        if !is_builtin_loopback_host(&host) {
            let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|e| {
                    BaiduError::new(
                        BaiduErrorKind::InvalidParam,
                        format!(
                            "Callback URL host '{host}' could not be resolved ({e}). Use localhost or a hostname mapped to 127.0.0.1."
                        ),
                    )
                })?
                .collect();
            if addrs.is_empty() || addrs.iter().any(|addr| !addr.ip().is_loopback()) {
                return Err(BaiduError::new(
                    BaiduErrorKind::InvalidParam,
                    format!(
                        "Callback URL host '{host}' must resolve only to loopback (127.0.0.1 or ::1)."
                    ),
                ));
            }
        }

        let primary = TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
            BaiduError::new(
                BaiduErrorKind::Other,
                format!("Failed to bind OAuth callback server on 127.0.0.1:{port}: {e}"),
            )
        })?;
        let actual_port = primary.local_addr()?.port();
        let mut listeners = vec![primary];

        // On macOS/Linux, browsers often resolve `localhost` (or loopback
        // domains) to `[::1]` before `127.0.0.1`. Bind IPv6 loopback best-effort
        // alongside IPv4 so either stack succeeds.
        if let Ok(v6) = TcpListener::bind(("::1", actual_port)).await {
            listeners.push(v6);
        }

        let redirect_uri = format!("http://{host}:{actual_port}{callback_path}");
        let trimmed = callback_path.trim_end_matches('/');
        let token_post_path = if trimmed.is_empty() {
            "/token".to_string()
        } else {
            format!("{trimmed}/token")
        };

        Ok(Self {
            redirect_uri,
            callback_path,
            token_post_path,
            listeners,
        })
    }

    /// Wait for the browser callback, verify CSRF `state`, run `on_exchange` to
    /// validate/persist the credentials, and send the browser response.
    pub async fn wait<F>(
        mut self,
        expected_state: String,
        use_code_flow: bool,
        timeout: Duration,
        cancel: CancelToken,
        on_exchange: F,
    ) -> Result<(), BaiduError>
    where
        F: FnOnce(CallbackOutcome) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>,
    {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }

        let (req_tx, req_rx) = mpsc::channel::<(ParsedRequest, oneshot::Sender<HttpResponse>)>(16);

        let mut accept_tasks = tokio::task::JoinSet::new();
        for listener in self.listeners.drain(..) {
            let tx = req_tx.clone();
            accept_tasks.spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, tx).await;
                    });
                }
            });
        }
        drop(req_tx);

        let result = self
            .serve(
                req_rx,
                expected_state,
                use_code_flow,
                timeout,
                cancel,
                on_exchange,
            )
            .await;
        // Replacement flows may immediately bind this same port.
        accept_tasks.shutdown().await;
        result
    }

    async fn serve<F>(
        self,
        mut req_rx: mpsc::Receiver<(ParsedRequest, oneshot::Sender<HttpResponse>)>,
        expected_state: String,
        use_code_flow: bool,
        timeout: Duration,
        mut cancel: CancelToken,
        on_exchange: F,
    ) -> Result<(), BaiduError>
    where
        F: FnOnce(CallbackOutcome) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>,
    {
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);

        let mut on_exchange = Some(on_exchange);

        loop {
            let incoming = tokio::select! {
                _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
                _ = &mut deadline => {
                    return Err(BaiduError::new(
                        BaiduErrorKind::Other,
                        "Timed out waiting for Baidu browser authorization",
                    ));
                }
                msg = req_rx.recv() => msg,
            };

            let Some((req, resp_tx)) = incoming else {
                return Err(BaiduError::new(
                    BaiduErrorKind::Other,
                    "OAuth callback listener closed unexpectedly",
                ));
            };

            if req.path == "/favicon.ico" {
                let _ = resp_tx.send(HttpResponse::no_content());
                continue;
            }

            if req.method == "GET" && req.path == self.callback_path {
                if let Some(err_code) = req.query.get("error").filter(|s| !s.is_empty()) {
                    let desc = req
                        .query
                        .get("error_description")
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| err_code.clone());
                    let _ = resp_tx.send(HttpResponse::html(
                        "400 Bad Request",
                        status_html(
                            "Authorization failed",
                            &format!("Baidu returned an error: {desc}"),
                            false,
                        ),
                    ));
                    return Err(BaiduError::new(
                        BaiduErrorKind::AuthExpired,
                        format!("Baidu authorization failed: {desc}"),
                    ));
                }

                if use_code_flow {
                    let state_ok = req
                        .query
                        .get("state")
                        .is_some_and(|s| s == &expected_state);
                    if !state_ok {
                        let _ = resp_tx.send(HttpResponse::html(
                            "403 Forbidden",
                            status_html(
                                "State mismatch",
                                "Invalid OAuth state parameter. Please start sign-in from Biblio again.",
                                false,
                            ),
                        ));
                        continue;
                    }
                    let Some(code) = req.query.get("code").filter(|s| !s.is_empty()).cloned() else {
                        let _ = resp_tx.send(HttpResponse::html(
                            "400 Bad Request",
                            status_html(
                                "Missing authorization code",
                                "Baidu did not return an authorization code.",
                                false,
                            ),
                        ));
                        return Err(BaiduError::new(
                            BaiduErrorKind::Other,
                            "Baidu callback did not include an authorization code",
                        ));
                    };

                    let handler = on_exchange.take().expect("handler invoked once");
                    return match handler(CallbackOutcome::Code(code)).await {
                        Ok(()) => {
                            let _ = resp_tx.send(HttpResponse::html(
                                "200 OK",
                                status_html(
                                    "Connected to Biblio",
                                    "Authorization succeeded. You can close this tab and return to Biblio.",
                                    true,
                                ),
                            ));
                            Ok(())
                        }
                        Err(err) => {
                            let _ = resp_tx.send(HttpResponse::html(
                                "400 Bad Request",
                                status_html("Sign-in failed", &err, false),
                            ));
                            Err(BaiduError::from(err))
                        }
                    };
                } else {
                    // Implicit Grant: Baidu appends `#access_token=...` in the URL
                    // fragment, which browsers do not send to servers on GET. Serve
                    // a small bridge page that extracts the hash and POSTs it here.
                    let _ = resp_tx.send(HttpResponse::html(
                        "200 OK",
                        implicit_bridge_html(&self.token_post_path),
                    ));
                    continue;
                }
            }

            if req.method == "POST" && req.path == self.token_post_path && !use_code_flow {
                let Ok(payload) = serde_json::from_slice::<BridgeTokenPayload>(&req.body) else {
                    let _ = resp_tx.send(HttpResponse::json(
                        "400 Bad Request",
                        r#"{"ok":false,"error":"Malformed callback payload"}"#.to_string(),
                    ));
                    continue;
                };

                if payload.state.as_deref() != Some(expected_state.as_str()) {
                    let _ = resp_tx.send(HttpResponse::json(
                        "403 Forbidden",
                        r#"{"ok":false,"error":"Invalid OAuth state. Please restart sign-in from Biblio."}"#
                            .to_string(),
                    ));
                    continue;
                }

                if let Some(err_msg) = payload.error.filter(|s| !s.trim().is_empty()) {
                    let json = serde_json::json!({ "ok": false, "error": err_msg }).to_string();
                    let _ = resp_tx.send(HttpResponse::json("200 OK", json));
                    return Err(BaiduError::new(
                        BaiduErrorKind::AuthExpired,
                        format!("Baidu authorization failed: {err_msg}"),
                    ));
                }

                let Some(access_token) = payload
                    .access_token
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                else {
                    let _ = resp_tx.send(HttpResponse::json(
                        "400 Bad Request",
                        r#"{"ok":false,"error":"No access_token received"}"#.to_string(),
                    ));
                    continue;
                };

                let expires_in = payload.expires_in.filter(|&v| v > 0).unwrap_or(2_592_000);
                let handler = on_exchange.take().expect("handler invoked once");
                return match handler(CallbackOutcome::Token {
                    access_token,
                    expires_in,
                })
                .await
                {
                    Ok(()) => {
                        let _ = resp_tx.send(HttpResponse::json(
                            "200 OK",
                            r#"{"ok":true}"#.to_string(),
                        ));
                        Ok(())
                    }
                    Err(err) => {
                        let json = serde_json::json!({ "ok": false, "error": err }).to_string();
                        let _ = resp_tx.send(HttpResponse::json("200 OK", json));
                        Err(BaiduError::from(err))
                    }
                };
            }

            let _ = resp_tx.send(HttpResponse::html(
                "404 Not Found",
                status_html("Not found", "Unknown OAuth callback route.", false),
            ));
        }
    }
}


async fn handle_connection(
    mut stream: TcpStream,
    tx: mpsc::Sender<(ParsedRequest, oneshot::Sender<HttpResponse>)>,
) {
    let Ok(Ok(req)) = tokio::time::timeout(SOCKET_READ_TIMEOUT, read_http_request(&mut stream)).await
    else {
        return;
    };
    let (resp_tx, resp_rx) = oneshot::channel();
    if tx.send((req, resp_tx)).await.is_err() {
        return;
    }
    let Ok(resp) = resp_rx.await else {
        return;
    };
    let wire = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp.status,
        resp.content_type,
        resp.body.len(),
        resp.body
    );
    let _ = stream.write_all(wire.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn read_http_request(stream: &mut TcpStream) -> Result<ParsedRequest, ()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return Err(());
        }
    }

    let (method, raw_path, raw_query, content_length) = {
        let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| ())?;
        let mut lines = head.lines();
        let request_line = lines.next().ok_or(())?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next().ok_or(())?.to_ascii_uppercase();
        let target = parts.next().ok_or(())?;

        let mut content_length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                content_length = value.trim().parse::<usize>().map_err(|_| ())?;
                if content_length > MAX_HTTP_BODY_BYTES {
                    return Err(());
                }
            }
        }
        let (rp, rq) = target.split_once('?').unwrap_or((target, ""));
        (method, rp.to_string(), rq.to_string(), content_length)
    };

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() - body_start > MAX_HTTP_BODY_BYTES {
            return Err(());
        }
    }

    let body = buf[body_start..(body_start + content_length).min(buf.len())].to_vec();
    let mut query = HashMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = urlencoding::decode(k).map(|s| s.into_owned()).unwrap_or_else(|_| k.to_string());
        let dv = urlencoding::decode(v).map(|s| s.into_owned()).unwrap_or_else(|_| v.to_string());
        query.insert(dk, dv);
    }

    Ok(ParsedRequest {
        method,
        path: raw_path,
        query,
        body,
    })
}

fn is_ip_host(host: &str) -> bool {
    if host.starts_with('[') || host.ends_with(']') || host.contains(':') {
        return true;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let trimmed = host.trim_end_matches('.');
    !trimmed.is_empty()
        && trimmed.split('.').all(|label| {
            !label.is_empty()
                && (label.bytes().all(|b| b.is_ascii_digit())
                    || label
                        .strip_prefix("0x")
                        .or_else(|| label.strip_prefix("0X"))
                        .is_some_and(|hex| {
                            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        }))
        })
}

/// Return true if `raw` looks like a callback URL whose host is a literal IP
/// address (e.g. `127.0.0.1` or `[::1]`), which Baidu Pan rejects.
pub fn is_ip_callback_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let rest = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        trimmed
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if authority.starts_with('[') || authority.matches(':').count() > 1 {
        authority
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host_lower = host.to_ascii_lowercase();
    !host_lower.is_empty() && is_ip_host(&host_lower)
}

fn is_valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn is_builtin_loopback_host(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

fn parse_loopback_redirect_uri(raw: &str) -> Result<(String, u16, String), BaiduError> {
    if raw.eq_ignore_ascii_case("oob") {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "To use redirect_uri=oob (no callback URL), expand the Manual fallback (oob) section below.",
        ));
    }

    let rest = raw.strip_prefix("http://").ok_or_else(|| {
        BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Callback URL must start with http:// (e.g. http://localhost:18923/callback)",
        )
    })?;

    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/callback"),
    };
    let path = path_raw
        .split(['?', '#'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("/")
        .to_string();

    if authority.starts_with('[') || authority.matches(':').count() > 1 {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Baidu Pan does not support IP hosts in Callback URL (e.g. 127.0.0.1). Use http://localhost:18923/callback or a domain pointing to 127.0.0.1.",
        ));
    }

    let (host_part, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let host_lower = host_part.to_ascii_lowercase();

    if !host_lower.is_empty() && is_ip_host(&host_lower) {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Baidu Pan does not support IP hosts in Callback URL (e.g. 127.0.0.1). Use http://localhost:18923/callback or a domain pointing to 127.0.0.1.",
        ));
    }

    let port_str = port_opt.ok_or_else(|| {
        BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Callback URL must include a port (e.g. http://localhost:18923/callback)",
        )
    })?;

    let port: u16 = port_str.parse().map_err(|_| {
        BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Callback URL has an invalid port number",
        )
    })?;

    if !is_valid_hostname(&host_lower) {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "Callback URL has an invalid host",
        ));
    }

    Ok((host_lower, port, path))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn status_html(title: &str, message: &str, ok: bool) -> String {
    let title = escape_html(title);
    let message = escape_html(message);
    let accent = if ok { "#6EC48B" } else { "#FF897D" };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>{title} — Biblio</title>
<style>
  :root {{ color-scheme: light dark; }}
  body {{
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    display: flex; align-items: center; justify-content: center;
    min-height: 100vh; margin: 0; background: #0D0F12; color: #F1EFEA;
  }}
  @media (prefers-color-scheme: light) {{
    body {{ background: #F9F9F9; color: #1E1E1E; }}
    .card {{ background: #FFFFFF !important; border-color: #DFDFDF !important; }}
    .msg {{ color: #4A4A4A !important; }}
  }}
  .card {{
    max-width: 420px; padding: 28px 32px; border-radius: 14px;
    background: #15181E; border: 1px solid #272C37; text-align: center;
  }}
  .dot {{
    width: 10px; height: 10px; border-radius: 999px; display: inline-block;
    background: {accent}; margin-right: 8px;
  }}
  h1 {{ font-size: 18px; margin: 0 0 10px; font-weight: 600; }}
  .msg {{ font-size: 14px; line-height: 1.5; color: #A3AAB7; margin: 0; }}
</style>
</head>
<body>
  <div class="card">
    <h1><span class="dot"></span>{title}</h1>
    <p class="msg">{message}</p>
  </div>
</body>
</html>"#
    )
}

fn implicit_bridge_html(token_post_path: &str) -> String {
    let post_json = serde_json::to_string(token_post_path).expect("valid string");
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Connecting Biblio…</title>
<style>
  :root {{ color-scheme: light dark; }}
  body {{
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    display: flex; align-items: center; justify-content: center;
    min-height: 100vh; margin: 0; background: #0D0F12; color: #F1EFEA;
  }}
  @media (prefers-color-scheme: light) {{
    body {{ background: #F9F9F9; color: #1E1E1E; }}
    .card {{ background: #FFFFFF !important; border-color: #DFDFDF !important; }}
    .msg {{ color: #4A4A4A !important; }}
  }}
  .card {{
    max-width: 420px; padding: 28px 32px; border-radius: 14px;
    background: #15181E; border: 1px solid #272C37; text-align: center;
  }}
  h1 {{ font-size: 18px; margin: 0 0 10px; font-weight: 600; }}
  .msg {{ font-size: 14px; line-height: 1.5; color: #A3AAB7; margin: 0; }}
</style>
</head>
<body>
  <div class="card">
    <h1 id="title">Completing Baidu Pan sign-in…</h1>
    <p class="msg" id="msg">Sending authorization to Biblio.</p>
  </div>
  <script>
    (async function () {{
      var titleEl = document.getElementById("title");
      var msgEl = document.getElementById("msg");
      var hashParams = new URLSearchParams(window.location.hash.replace(/^#/, ""));
      var queryParams = new URLSearchParams(window.location.search);
      if (window.location.hash) {{
        try {{ history.replaceState(null, "", window.location.pathname + window.location.search); }} catch (_) {{}}
      }}
      var err = hashParams.get("error") || queryParams.get("error");
      var errDesc = hashParams.get("error_description") || queryParams.get("error_description") || err;
      var accessToken = hashParams.get("access_token");
      var expiresIn = parseInt(hashParams.get("expires_in") || "2592000", 10);
      var state = hashParams.get("state") || queryParams.get("state") || "";
      if (!err && !accessToken) {{
        titleEl.textContent = "Authorization incomplete";
        msgEl.textContent = "No access token was found in the redirect URL. Please try again from Biblio.";
        return;
      }}
      try {{
        var res = await fetch({post_json}, {{
          method: "POST",
          headers: {{ "Content-Type": "application/json" }},
          body: JSON.stringify({{
            access_token: accessToken,
            expires_in: Number.isFinite(expiresIn) ? expiresIn : 2592000,
            state: state,
            error: err ? errDesc : null
          }})
        }});
        var data = await res.json();
        if (data && data.ok) {{
          titleEl.textContent = "Connected to Biblio";
          msgEl.textContent = "Authorization succeeded. You can close this tab and return to Biblio.";
        }} else {{
          titleEl.textContent = "Sign-in failed";
          msgEl.textContent = (data && data.error) ? data.error : "Biblio rejected the token.";
        }}
      }} catch (e) {{
        titleEl.textContent = "Connection lost";
        msgEl.textContent = "Could not deliver the token to Biblio (" + e + ").";
      }}
    }})();
  </script>
</body>
</html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::baidu_netdisk::http::CancelSender;
    use std::sync::{Arc, Mutex};

    #[test]
    fn validates_loopback_redirect_uris() {
        assert_eq!(
            parse_loopback_redirect_uri("http://localhost:18923/callback").unwrap(),
            ("localhost".into(), 18923, "/callback".into())
        );
        assert_eq!(
            parse_loopback_redirect_uri("http://biblio.localhost:0/cb").unwrap(),
            ("biblio.localhost".into(), 0, "/cb".into())
        );
        assert_eq!(
            parse_loopback_redirect_uri("http://dev.local:8080/callback").unwrap(),
            ("dev.local".into(), 8080, "/callback".into())
        );

        assert!(parse_loopback_redirect_uri("http://127.0.0.1:18923/callback").is_err());
        assert!(parse_loopback_redirect_uri("http://[::1]:18923/callback").is_err());
        assert!(parse_loopback_redirect_uri("http://192.168.1.2:8080/callback").is_err());
        assert!(parse_loopback_redirect_uri("http://127.1:18923/callback").is_err());
        assert!(parse_loopback_redirect_uri("oob").is_err());
        assert!(parse_loopback_redirect_uri("https://localhost:18923/callback").is_err());
        assert!(parse_loopback_redirect_uri("http://localhost/callback").is_err());
    }

    #[test]
    fn detects_ip_callback_urls() {
        assert!(is_ip_callback_url("http://127.0.0.1:18923/callback"));
        assert!(is_ip_callback_url("https://192.168.1.2/cb"));
        assert!(is_ip_callback_url("http://[::1]:18923/callback"));
        assert!(is_ip_callback_url("http://127.1:18923/callback"));
        assert!(is_ip_callback_url("http://2130706433:18923/callback"));
        assert!(is_ip_callback_url("http://0x7f000001:18923/callback"));
        assert!(!is_ip_callback_url("http://localhost:18923/callback"));
        assert!(!is_ip_callback_url("http://biblio.localhost:18923/callback"));
        assert!(!is_ip_callback_url("http://dev.local:18923/callback"));
        assert!(!is_ip_callback_url("oob"));
        assert!(!is_ip_callback_url(""));
    }

    #[tokio::test]
    async fn binds_loopback_hostnames_and_rejects_ip_or_unresolvable_hosts() {
        let srv_localhost = BoundCallbackServer::bind("http://localhost:0/callback")
            .await
            .unwrap();
        assert!(srv_localhost.redirect_uri.starts_with("http://localhost:"));

        let srv_sub = BoundCallbackServer::bind("http://biblio.localhost:0/callback")
            .await
            .unwrap();
        assert!(srv_sub.redirect_uri.starts_with("http://biblio.localhost:"));

        let err_ip = BoundCallbackServer::bind("http://127.0.0.1:0/callback")
            .await
            .err()
            .expect("127.0.0.1 must be rejected");
        assert!(err_ip.message.contains("IP hosts"), "{}", err_ip.message);

        let err_unresolvable =
            BoundCallbackServer::bind("http://nonexistent.invalid:18923/callback")
                .await
                .err()
                .expect("unresolvable domain must be rejected");
        assert_eq!(err_unresolvable.kind, BaiduErrorKind::InvalidParam);
    }

    #[tokio::test]
    async fn handles_implicit_bridge_flow_with_state_check_and_favicon() {
        let server = BoundCallbackServer::bind("http://localhost:0/callback")
            .await
            .unwrap();
        let redirect_uri = server.redirect_uri.clone();
        let captured = Arc::new(Mutex::new(None::<CallbackOutcome>));
        let cap_srv = captured.clone();

        let srv_handle = tokio::spawn(async move {
            server
                .wait(
                    "state-ok".into(),
                    false,
                    Duration::from_secs(5),
                    CancelToken::never(),
                    move |outcome| {
                        Box::pin(async move {
                            *cap_srv.lock().unwrap() = Some(outcome);
                            Ok(())
                        })
                    },
                )
                .await
        });

        let client = reqwest::Client::new();
        // Favicon should be ignored cleanly.
        let base = redirect_uri.trim_end_matches("/callback");
        let fav = client.get(format!("{base}/favicon.ico")).send().await.unwrap();
        assert_eq!(fav.status(), reqwest::StatusCode::NO_CONTENT);

        // GET /callback returns HTML+JS bridge.
        let html_resp = client.get(&redirect_uri).send().await.unwrap();
        assert_eq!(html_resp.status(), reqwest::StatusCode::OK);
        let html = html_resp.text().await.unwrap();
        assert!(html.contains("/callback/token"));

        // Mismatched state is rejected with 403 without killing the server.
        let bad_post = client
            .post(format!("{redirect_uri}/token"))
            .json(&serde_json::json!({
                "access_token": "tok-x",
                "expires_in": 3600,
                "state": "wrong"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_post.status(), reqwest::StatusCode::FORBIDDEN);

        // Valid state succeeds and finishes wait().
        let ok_post = client
            .post(format!("{redirect_uri}/token"))
            .json(&serde_json::json!({
                "access_token": "tok-good",
                "expires_in": 7200,
                "state": "state-ok"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_post.status(), reqwest::StatusCode::OK);
        let body: serde_json::Value = ok_post.json().await.unwrap();
        assert_eq!(body["ok"], true);

        srv_handle.await.unwrap().unwrap();
        assert_eq!(
            *captured.lock().unwrap(),
            Some(CallbackOutcome::Token {
                access_token: "tok-good".into(),
                expires_in: 7200,
            })
        );
    }

    #[tokio::test]
    async fn handles_authorization_code_flow() {
        let server = BoundCallbackServer::bind("http://localhost:0/callback")
            .await
            .unwrap();
        let redirect_uri = server.redirect_uri.clone();
        let captured = Arc::new(Mutex::new(None::<CallbackOutcome>));
        let cap_srv = captured.clone();

        let srv_handle = tokio::spawn(async move {
            server
                .wait(
                    "csrf-1".into(),
                    true,
                    Duration::from_secs(5),
                    CancelToken::never(),
                    move |outcome| {
                        Box::pin(async move {
                            *cap_srv.lock().unwrap() = Some(outcome);
                            Ok(())
                        })
                    },
                )
                .await
        });

        let client = reqwest::Client::new();
        let resp = client
            .get(format!("{redirect_uri}?code=auth-code-9&state=csrf-1"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert!(resp.text().await.unwrap().contains("Connected to Biblio"));

        srv_handle.await.unwrap().unwrap();
        assert_eq!(
            *captured.lock().unwrap(),
            Some(CallbackOutcome::Code("auth-code-9".into()))
        );
    }

    #[tokio::test]
    async fn handles_oauth_error_redirect_and_cancellation() {
        let server = BoundCallbackServer::bind("http://localhost:0/callback")
            .await
            .unwrap();
        let redirect_uri = server.redirect_uri.clone();
        let srv_handle = tokio::spawn(async move {
            server
                .wait(
                    "s".into(),
                    true,
                    Duration::from_secs(5),
                    CancelToken::never(),
                    |_| Box::pin(async { Ok(()) }),
                )
                .await
        });
        let resp = reqwest::Client::new()
            .get(format!("{redirect_uri}?error=access_denied"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);
        let err = srv_handle.await.unwrap().unwrap_err();
        assert!(err.is_auth_expired());

        let server2 = BoundCallbackServer::bind("http://localhost:0/callback")
            .await
            .unwrap();
        let (tx, tok) = CancelSender::new();
        let srv2 = tokio::spawn(async move {
            server2
                .wait("s".into(), false, Duration::from_secs(5), tok, |_| {
                    Box::pin(async { Ok(()) })
                })
                .await
        });
        tx.cancel();
        let err2 = srv2.await.unwrap().unwrap_err();
        assert!(err2.is_cancelled());
    }
}
