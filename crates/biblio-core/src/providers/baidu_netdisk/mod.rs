//! Baidu Netdisk (xpan Open Platform) client used by biblio's remote
//! storage path. Auth uses either a loopback OAuth2 callback (Implicit Grant
//! or Authorization Code with optional SecretKey auto-refresh) or the manual
//! `oob` token flow.
//!
//! Operations exposed:
//! - `auth` / `oauth_callback` — OAuth authorize URLs, code/refresh exchange, local callback server
//! - `account`                 — `uinfo` profile & VIP tier, `/api/quota` capacity, tier limits
//! - `upload_file` / `_prehashed` — precreate → `locateupload` → superfile2 slices → create
//! - `delete_file` / `delete_files` — `filemanager:delete` (single or batch)
//! - `get_download_dlink`      — `filemetas` to fetch a short-lived download URL
//! - `download_file_to` / `download_to` — streaming & concurrent `Range` downloader with resume + dlink refresh
//!
//! Not implemented: remote listing, move/rename, rapid-upload by MD5 match.

mod account;
mod auth;
mod delete;
mod download;
mod http;
mod oauth_callback;
mod types;
mod upload;

pub use account::{UploadTierLimits, get_account_info, get_quota};
pub use auth::{
    DEFAULT_REDIRECT_URI, build_authorize_url, build_callback_authorize_url,
    build_oob_authorize_url, exchange_authorization_code, refresh_access_token,
};
pub(crate) use auth::LEGACY_IP_REDIRECT_URI;
#[cfg(test)]
pub(crate) use auth::refresh_access_token_with_base;
pub use delete::delete_files;
pub use download::{DownloadRequest, download_file_to};
pub use http::{CancelSender, CancelToken, set_api_base_override};
pub use oauth_callback::{BoundCallbackServer, CallbackOutcome, is_ip_callback_url};
pub use types::{BaiduError, BaiduErrorKind, UploadResult};
pub use upload::{PrehashedUpload, UploadPhase, upload_file, upload_file_prehashed};

use std::time::Duration;

use types::BaiduErrorKind as Kind;

/// Connect-phase timeout shared by every Baidu request. Deliberately scoped to
/// the connection handshake, NOT total request time: a large file download
/// streams chunks for minutes, so a total timeout here would abort big
/// transfers. Per-request timeouts or read-idle timeouts are applied locally.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Build a reqwest client preconfigured for Baidu's PCS / xpan endpoints.
///
/// Baidu's `*.pcs.baidu.com` and xpan hosts require the literal
/// `User-Agent: pan.baidu.com`; other UAs get intermittent 403/500 responses
/// even with a valid access_token.
pub(super) fn http_client() -> Result<reqwest::Client, BaiduError> {
    reqwest::Client::builder()
        .user_agent("pan.baidu.com")
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|e| {
            BaiduError::new(
                Kind::Network,
                format!("Failed to build HTTP client: {}", e.without_url()),
            )
        })
}
