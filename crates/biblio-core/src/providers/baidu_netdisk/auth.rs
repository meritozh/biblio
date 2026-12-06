use super::http::{REQUEST_TIMEOUT, RETRY_BASE_DELAY, RequestError, oauth_api_base, retry_loop};
use super::types::{BaiduError, BaiduErrorKind, OAuthTokenResponse};

pub const DEFAULT_REDIRECT_URI: &str = "http://localhost:18923/callback";
pub(crate) const LEGACY_IP_REDIRECT_URI: &str = "http://127.0.0.1:18923/callback";

/// Manual `oob` authorize URL (no callback URL registration needed).
/// Uses `response_type=code` when `use_code_flow` is true (SecretKey provided,
/// enabling `refresh_token`), or `response_type=token` (AppKey-only Implicit
/// Grant).
pub fn build_oob_authorize_url(app_key: &str, use_code_flow: bool) -> Result<String, BaiduError> {
    let key = app_key.trim();
    if key.is_empty() {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "AppKey is required",
        ));
    }
    let response_type = if use_code_flow { "code" } else { "token" };
    let base = oauth_api_base();
    Ok(format!(
        "{base}/oauth/2.0/authorize?response_type={response_type}&client_id={}&redirect_uri=oob&scope=basic,netdisk",
        urlencoding::encode(key)
    ))
}

/// Manual `oob` implicit-grant authorize URL (fallback when loopback callback
/// is not used).
pub fn build_authorize_url(app_key: &str) -> Result<String, BaiduError> {
    build_oob_authorize_url(app_key, false)
}

/// Build an OAuth2 authorize URL targeting the local loopback callback server.
/// Uses `response_type=code` when `use_code_flow` is true (SecretKey provided,
/// enabling `refresh_token`), or `response_type=token` (AppKey-only Implicit
/// Grant).
pub fn build_callback_authorize_url(
    app_key: &str,
    redirect_uri: &str,
    use_code_flow: bool,
    state: &str,
) -> Result<String, BaiduError> {
    let key = app_key.trim();
    if key.is_empty() {
        return Err(BaiduError::new(
            BaiduErrorKind::InvalidParam,
            "AppKey is required",
        ));
    }
    let response_type = if use_code_flow { "code" } else { "token" };
    let base = oauth_api_base();
    Ok(format!(
        "{base}/oauth/2.0/authorize?response_type={response_type}&client_id={}&redirect_uri={}&scope=basic,netdisk&state={}",
        urlencoding::encode(key),
        urlencoding::encode(redirect_uri.trim()),
        urlencoding::encode(state),
    ))
}

/// Exchange an Authorization Code for `access_token` + `refresh_token`.
pub async fn exchange_authorization_code(
    app_key: &str,
    secret_key: &str,
    code: &str,
    redirect_uri: &str,
) -> Result<OAuthTokenResponse, BaiduError> {
    exchange_authorization_code_with_base(
        app_key,
        secret_key,
        code,
        redirect_uri,
        &oauth_api_base(),
    )
    .await
}

pub(super) async fn exchange_authorization_code_with_base(
    app_key: &str,
    secret_key: &str,
    code: &str,
    redirect_uri: &str,
    base: &str,
) -> Result<OAuthTokenResponse, BaiduError> {
    let url = format!(
        "{}/oauth/2.0/token?grant_type=authorization_code&code={}&client_id={}&client_secret={}&redirect_uri={}",
        base.trim_end_matches('/'),
        urlencoding::encode(code.trim()),
        urlencoding::encode(app_key.trim()),
        urlencoding::encode(secret_key.trim()),
        urlencoding::encode(redirect_uri.trim()),
    );
    fetch_oauth_token("token exchange", &url).await
}

/// Refresh an expired `access_token` using a stored `refresh_token`.
pub async fn refresh_access_token(
    app_key: &str,
    secret_key: &str,
    refresh_token: &str,
) -> Result<OAuthTokenResponse, BaiduError> {
    refresh_access_token_with_base(app_key, secret_key, refresh_token, &oauth_api_base()).await
}

pub(crate) async fn refresh_access_token_with_base(
    app_key: &str,
    secret_key: &str,
    refresh_token: &str,
    base: &str,
) -> Result<OAuthTokenResponse, BaiduError> {
    let url = format!(
        "{}/oauth/2.0/token?grant_type=refresh_token&refresh_token={}&client_id={}&client_secret={}",
        base.trim_end_matches('/'),
        urlencoding::encode(refresh_token.trim()),
        urlencoding::encode(app_key.trim()),
        urlencoding::encode(secret_key.trim()),
    );
    fetch_oauth_token("token refresh", &url).await
}

async fn fetch_oauth_token(label: &str, url: &str) -> Result<OAuthTokenResponse, BaiduError> {
    let client = super::http_client()?;
    let (status, body): (reqwest::StatusCode, String) = retry_loop(
        label,
        RETRY_BASE_DELAY,
        |e: &RequestError| e.is_transient(),
        BaiduError::from,
        || async {
            let resp = client
                .get(url)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(RequestError::from_transport)?;
            let status = resp.status();
            if status.is_server_error()
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || status.as_u16() == 509
            {
                return Err(RequestError::from_response(resp).await);
            }
            let body = resp.text().await.map_err(RequestError::from_transport)?;
            Ok((status, body))
        },
    )
    .await?;

    let parsed: OAuthTokenResponse = serde_json::from_str(&body).map_err(|e| {
        BaiduError::new(
            BaiduErrorKind::Other,
            format!("Invalid OAuth {label} response (HTTP {status}): {e}"),
        )
    })?;

    if let Some(err_code) = parsed.error.as_deref().filter(|s| !s.is_empty()) {
        let desc = parsed
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(err_code);
        let kind = match err_code {
            "invalid_grant" | "expired_token" | "invalid_token" => BaiduErrorKind::AuthExpired,
            "invalid_client" | "invalid_request" | "redirect_uri_mismatch" => {
                BaiduErrorKind::InvalidParam
            }
            _ => BaiduErrorKind::Other,
        };
        return Err(BaiduError::new(
            kind,
            format!("Baidu OAuth {label} failed ({err_code}): {desc}"),
        ));
    }

    if !status.is_success() {
        return Err(BaiduError::new(
            BaiduErrorKind::Other,
            format!("Baidu OAuth {label} failed: HTTP {status}"),
        ));
    }

    if parsed
        .access_token
        .as_deref()
        .is_none_or(|t| t.trim().is_empty())
    {
        return Err(BaiduError::new(
            BaiduErrorKind::Other,
            format!("Baidu OAuth {label} returned no access_token"),
        ));
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn builds_callback_urls_for_implicit_and_code_flows() {
        let url_tok = build_callback_authorize_url(
            "my-key",
            "http://localhost:18923/callback",
            false,
            "st-1",
        )
        .unwrap();
        assert!(url_tok.contains("response_type=token"));
        assert!(url_tok.contains("client_id=my-key"));
        assert!(url_tok.contains("state=st-1"));
        assert!(url_tok.contains("http%3A%2F%2Flocalhost%3A18923%2Fcallback"));

        let url_code = build_callback_authorize_url(
            "my-key",
            "http://localhost:18923/callback",
            true,
            "st-2",
        )
        .unwrap();
        assert!(url_code.contains("response_type=code"));
        assert!(url_code.contains("state=st-2"));
    }

    #[test]
    fn builds_oob_urls_for_implicit_and_code_flows() {
        let oob_tok = build_oob_authorize_url("my-key", false).unwrap();
        assert!(oob_tok.contains("response_type=token"));
        assert!(oob_tok.contains("redirect_uri=oob"));
        assert!(oob_tok.contains("client_id=my-key"));
        assert!(oob_tok.contains("scope=basic,netdisk"));

        let oob_code = build_oob_authorize_url("my-key", true).unwrap();
        assert!(oob_code.contains("response_type=code"));
        assert!(oob_code.contains("redirect_uri=oob"));
        assert!(oob_code.contains("client_id=my-key"));
        assert!(oob_code.contains("scope=basic,netdisk"));

        assert_eq!(build_authorize_url("my-key").unwrap(), oob_tok);
        assert!(build_oob_authorize_url("   ", true).is_err());
    }

    #[tokio::test]
    async fn exchanges_code_and_refreshes_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if req.contains("grant_type=authorization_code") {
                    if req.contains("redirect_uri=oob") {
                        (
                            "200 OK",
                            r#"{"access_token":"at-oob","refresh_token":"rt-oob","expires_in":2592000}"#,
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":2592000}"#,
                        )
                    }
                } else if req.contains("refresh_token=bad") {
                    (
                        "400 Bad Request",
                        r#"{"error":"invalid_grant","error_description":"Refresh token expired"}"#,
                    )
                } else {
                    (
                        "200 OK",
                        r#"{"access_token":"at-2","refresh_token":"rt-2","expires_in":2592000}"#,
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let base = format!("http://{addr}");
        let tok = exchange_authorization_code_with_base(
            "ak",
            "sk",
            "code1",
            "http://localhost:18923/callback",
            &base,
        )
        .await
        .unwrap();
        assert_eq!(tok.access_token.as_deref(), Some("at-1"));
        assert_eq!(tok.refresh_token.as_deref(), Some("rt-1"));

        let tok_oob =
            exchange_authorization_code_with_base("ak", "sk", "code1", "oob", &base)
                .await
                .unwrap();
        assert_eq!(tok_oob.access_token.as_deref(), Some("at-oob"));
        assert_eq!(tok_oob.refresh_token.as_deref(), Some("rt-oob"));

        let refreshed = refresh_access_token_with_base("ak", "sk", "rt-1", &base)
            .await
            .unwrap();
        assert_eq!(refreshed.access_token.as_deref(), Some("at-2"));

        let err = refresh_access_token_with_base("ak", "sk", "bad", &base)
            .await
            .unwrap_err();
        assert_eq!(err.kind, BaiduErrorKind::AuthExpired);
    }
}
