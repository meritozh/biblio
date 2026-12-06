use serde::{Deserialize, Serialize};

/// Semantic category for Baidu Netdisk API and transfer errors so workers and
/// commands can branch without string-matching error messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaiduErrorKind {
    AuthExpired,
    QuotaExceeded,
    NotFound,
    AlreadyExists,
    SessionExpired,
    RateLimited,
    InvalidParam,
    Cancelled,
    Network,
    Other,
}

/// Surface for errors during a Baidu API call or transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaiduError {
    pub kind: BaiduErrorKind,
    pub errno: Option<i32>,
    pub message: String,
}

impl BaiduError {
    pub fn new(kind: BaiduErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            errno: None,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self::new(BaiduErrorKind::Cancelled, "Transfer cancelled")
    }

    pub fn is_auth_expired(&self) -> bool {
        self.kind == BaiduErrorKind::AuthExpired
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == BaiduErrorKind::Cancelled
    }

    /// Map a Baidu OpenAPI / PCS `errno` to its semantic kind and explanation.
    pub fn explain_errno(errno: i32) -> (BaiduErrorKind, &'static str) {
        match errno {
            -6 | 110 | 111 | 31045 => (
                BaiduErrorKind::AuthExpired,
                "Access token is invalid or expired",
            ),
            31112 => (
                BaiduErrorKind::QuotaExceeded,
                "Baidu Pan storage quota exceeded",
            ),
            -9 | 31066 => (
                BaiduErrorKind::NotFound,
                "Remote file or directory not found",
            ),
            -8 | 31061 => (BaiduErrorKind::AlreadyExists, "Remote file already exists"),
            31363 => (
                BaiduErrorKind::SessionExpired,
                "Upload session missing slices (block miss)",
            ),
            31299 => (
                BaiduErrorKind::InvalidParam,
                "Invalid upload parameter or slice limit exceeded",
            ),
            31023 | 2 => (BaiduErrorKind::InvalidParam, "Invalid request parameter"),
            31034 | -62 => (BaiduErrorKind::RateLimited, "Baidu Pan API rate limit hit"),
            10 | 31326 => (BaiduErrorKind::Other, "Access denied by Baidu Pan"),
            _ => (BaiduErrorKind::Other, "Baidu API error"),
        }
    }

    /// Build a `BaiduError` from a failing `errno` returned in a 200 OK JSON body.
    pub fn from_errno(op: &str, errno: i32, detail: Option<&str>) -> Self {
        let (kind, hint) = Self::explain_errno(errno);
        let detail = detail.map(str::trim).filter(|s| !s.is_empty());
        let message = match detail {
            Some(d) => format!("Baidu {op} failed: {hint} — {d} (errno {errno})"),
            None => format!("Baidu {op} failed: {hint} (errno {errno})"),
        };
        Self {
            kind,
            errno: Some(errno),
            message,
        }
    }

    /// Convert to the coded error string expected by the command/UI boundary.
    pub fn to_command_error(&self) -> String {
        match self.kind {
            BaiduErrorKind::AuthExpired => "ACCESS_TOKEN_EXPIRED".to_string(),
            BaiduErrorKind::QuotaExceeded => {
                if self.message.starts_with("BAIDU_QUOTA_EXCEEDED") {
                    self.message.clone()
                } else {
                    format!("BAIDU_QUOTA_EXCEEDED: {}", self.message)
                }
            }
            _ => self.message.clone(),
        }
    }
}

impl std::fmt::Display for BaiduError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BaiduError {}

impl From<String> for BaiduError {
    fn from(s: String) -> Self {
        Self::new(BaiduErrorKind::Other, s)
    }
}

impl From<&str> for BaiduError {
    fn from(s: &str) -> Self {
        Self::new(BaiduErrorKind::Other, s.to_string())
    }
}

impl From<reqwest::Error> for BaiduError {
    fn from(e: reqwest::Error) -> Self {
        // Strip the URL before stringifying: every Baidu request URL carries
        // the access_token as a query param, and reqwest's Display embeds the
        // full URL, which would leak the token into UI error messages and
        // logs. `without_url` exists precisely to drop such sensitive bits.
        Self::new(
            BaiduErrorKind::Network,
            format!("HTTP error: {}", e.without_url()),
        )
    }
}

impl From<std::io::Error> for BaiduError {
    fn from(e: std::io::Error) -> Self {
        Self::new(BaiduErrorKind::Other, format!("I/O error: {e}"))
    }
}

/// Result of a successful `upload_file` call. Fields match what the
/// frontend and command layer need to persist in the `files` row.
#[derive(PartialEq, Debug, Clone, Serialize)]
pub struct UploadResult {
    pub fs_id: String,
    pub md5: String,
    pub size: i64,
    pub path: String,
}

// ── Internal wire types ─────────────────────────────────────────────

/// Response from `/xpan/file?method=precreate`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct PrecreateResponse {
    pub errno: i32,
    // Echoed by Baidu but not consumed: the rapid-upload path now falls
    // through to the normal create flow rather than reading `path`/`return_type`.
    // Kept for wire-format fidelity.
    #[allow(dead_code)]
    pub path: Option<String>,
    pub uploadid: Option<String>,
    #[allow(dead_code)]
    pub return_type: Option<i32>,
    /// Slice indices Baidu still needs uploaded for this `uploadid`. On a
    /// fresh precreate this is every index; on a re-precreate of a partially
    /// uploaded file it's the remaining subset, which is what enables resume.
    /// `serde(default)` because Baidu omits it on the rapid-upload hit path.
    #[serde(default)]
    pub block_list: Vec<u32>,
    #[serde(default)]
    pub errmsg: Option<String>,
}

/// Response from `/pcs/superfile2?method=upload`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct SliceUploadResponse {
    pub md5: Option<String>,
    /// The `errno` / `error_code` field only appears on failure; success returns just md5.
    #[serde(default)]
    pub errno: Option<i32>,
    #[serde(default)]
    pub error_code: Option<i32>,
    #[serde(default)]
    pub error_msg: Option<String>,
}

/// Response from `/xpan/file?method=create`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct CreateResponse {
    pub errno: i32,
    pub fs_id: Option<serde_json::Value>,
    pub md5: Option<String>,
    pub size: Option<i64>,
    pub path: Option<String>,
    #[serde(default)]
    pub errmsg: Option<String>,
}

/// Response from `/xpan/file?method=filemanager&opera=delete`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct FileManagerResponse {
    pub errno: i32,
    #[serde(default)]
    #[allow(dead_code)]
    pub info: Option<serde_json::Value>,
}

/// Single entry in `/xpan/multimedia?method=filemetas` response. We only
/// read `dlink`; `fs_id` and `size` are present too but unused here.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct FilemetasEntry {
    pub dlink: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct FilemetasResponse {
    pub errno: i32,
    #[serde(default)]
    pub errmsg: Option<String>,
    #[serde(default)]
    pub list: Vec<FilemetasEntry>,
}

/// Response from `/rest/2.0/xpan/nas?method=uinfo`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct UinfoResponse {
    pub errno: i32,
    #[serde(default)]
    pub errmsg: Option<String>,
    #[serde(default)]
    pub uk: Option<u64>,
    #[serde(default)]
    pub baidu_name: Option<String>,
    #[serde(default)]
    pub netdisk_name: Option<String>,
    #[serde(default)]
    pub vip_type: Option<i32>,
}

/// Response from `/api/quota`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct QuotaResponse {
    pub errno: i32,
    #[serde(default)]
    pub total: Option<i64>,
    #[serde(default)]
    pub used: Option<i64>,
    #[serde(default)]
    pub free: Option<i64>,
}

#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct LocateUploadServer {
    pub server: String,
}

/// Response from `/rest/2.0/pcs/file?method=locateupload`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub(super) struct LocateUploadResponse {
    #[serde(default)]
    pub errno: Option<i32>,
    #[serde(default)]
    pub error_code: Option<i32>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub server: Vec<String>,
    #[serde(default)]
    pub servers: Vec<LocateUploadServer>,
    #[serde(default)]
    pub bak_server: Vec<String>,
}

/// Response from `https://openapi.baidu.com/oauth/2.0/token`.
#[derive(Clone, PartialEq, Debug, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_baidu_errnos_to_semantic_kinds() {
        for code in [-6, 110, 111, 31045] {
            let err = BaiduError::from_errno("test", code, None);
            assert_eq!(err.kind, BaiduErrorKind::AuthExpired);
            assert_eq!(err.errno, Some(code));
            assert_eq!(err.to_command_error(), "ACCESS_TOKEN_EXPIRED");
        }

        let quota = BaiduError::from_errno("precreate", 31112, None);
        assert_eq!(quota.kind, BaiduErrorKind::QuotaExceeded);
        assert!(quota.to_command_error().starts_with("BAIDU_QUOTA_EXCEEDED"));

        assert_eq!(
            BaiduError::from_errno("delete", -9, None).kind,
            BaiduErrorKind::NotFound
        );
        assert_eq!(
            BaiduError::from_errno("create", 31363, None).kind,
            BaiduErrorKind::SessionExpired
        );
        assert_eq!(
            BaiduError::from_errno("upload", 31299, Some("bad part")).kind,
            BaiduErrorKind::InvalidParam
        );
        assert_eq!(
            BaiduError::from_errno("list", 31034, None).kind,
            BaiduErrorKind::RateLimited
        );
    }
}
