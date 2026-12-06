use serde::{Deserialize, Serialize};

use super::http::{REQUEST_TIMEOUT, pan_api_base, with_retry};
use super::types::{BaiduError, QuotaResponse, UinfoResponse};

const MIB: usize = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// Basic Baidu Netdisk profile returned by `xpan/nas?method=uinfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub uk: u64,
    pub baidu_name: String,
    pub netdisk_name: String,
    pub vip_type: i32,
}

impl AccountInfo {
    /// Human-readable display name, preferring `netdisk_name` then `baidu_name`.
    pub fn display_name(&self) -> &str {
        let netdisk = self.netdisk_name.trim();
        if !netdisk.is_empty() {
            return netdisk;
        }
        let baidu = self.baidu_name.trim();
        if !baidu.is_empty() {
            return baidu;
        }
        "Baidu User"
    }

    #[cfg(test)]
    pub fn vip_label(vip_type: i32) -> &'static str {
        match vip_type {
            2 => "SVIP",
            1 => "VIP",
            _ => "Free",
        }
    }
}

/// Cloud storage quota returned by `/api/quota`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaInfo {
    pub total: i64,
    pub used: i64,
    pub free: i64,
}

/// Per-tier upload limits derived from the account's `vip_type`.
///
/// Baidu OpenAPI caps slice uploads at 32 MiB (SVIP), 16 MiB (VIP), or 4 MiB
/// (Free) and caps `block_list` at ~2,048 slices per object. `part_size` is
/// chosen so `ceil(encrypted_size(part_size) / slice_size)` stays well under
/// 2,048 while also respecting Baidu's per-object cap (20 GiB SVIP / 10 GiB VIP
/// / 4 GiB Free).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadTierLimits {
    pub slice_size: usize,
    pub part_size: u64,
}

impl UploadTierLimits {
    pub fn for_vip_type(vip_type: Option<i32>) -> Self {
        match vip_type {
            Some(2) => Self {
                slice_size: 32 * MIB,
                part_size: 10 * GIB,
            },
            Some(1) => Self {
                slice_size: 16 * MIB,
                part_size: 8 * GIB,
            },
            // Free tier or unknown account defaults conservatively to 4 MiB slices
            // and 3 GiB parts (768 slices) so non-SVIP accounts never fail with 31299.
            _ => Self {
                slice_size: 4 * MIB,
                part_size: 3 * GIB,
            },
        }
    }
}

/// Fetch account profile & membership tier from Baidu xpan (`uinfo`).
pub async fn get_account_info(access_token: &str) -> Result<AccountInfo, BaiduError> {
    get_account_info_with_base(access_token, &pan_api_base()).await
}

pub(super) async fn get_account_info_with_base(
    access_token: &str,
    base: &str,
) -> Result<AccountInfo, BaiduError> {
    let client = super::http_client()?;
    let url = format!(
        "{}/rest/2.0/xpan/nas?method=uinfo&access_token={}",
        base.trim_end_matches('/'),
        urlencoding::encode(access_token)
    );
    let resp: UinfoResponse =
        with_retry("uinfo", || client.get(&url).timeout(REQUEST_TIMEOUT)).await?;
    if resp.errno != 0 {
        return Err(BaiduError::from_errno(
            "uinfo",
            resp.errno,
            resp.errmsg.as_deref(),
        ));
    }
    Ok(AccountInfo {
        uk: resp.uk.unwrap_or(0),
        baidu_name: resp.baidu_name.unwrap_or_default(),
        netdisk_name: resp.netdisk_name.unwrap_or_default(),
        vip_type: resp.vip_type.unwrap_or(0),
    })
}

/// Fetch cloud storage capacity from Baidu Pan (`/api/quota`).
pub async fn get_quota(access_token: &str) -> Result<QuotaInfo, BaiduError> {
    get_quota_with_base(access_token, &pan_api_base()).await
}

pub(super) async fn get_quota_with_base(
    access_token: &str,
    base: &str,
) -> Result<QuotaInfo, BaiduError> {
    let client = super::http_client()?;
    let url = format!(
        "{}/api/quota?access_token={}&checkfree=1&checkexpire=1",
        base.trim_end_matches('/'),
        urlencoding::encode(access_token)
    );
    let resp: QuotaResponse =
        with_retry("quota", || client.get(&url).timeout(REQUEST_TIMEOUT)).await?;
    if resp.errno != 0 {
        return Err(BaiduError::from_errno("quota", resp.errno, None));
    }
    let total = resp.total.unwrap_or(0);
    let used = resp.used.unwrap_or(0);
    let free = resp.free.unwrap_or_else(|| (total - used).max(0));
    Ok(QuotaInfo { total, used, free })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::baidu_netdisk::types::BaiduErrorKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_one(status: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let status = status.to_string();
        let body = body.to_string();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn tier_limits_match_baidu_slice_and_block_caps() {
        let svip = UploadTierLimits::for_vip_type(Some(2));
        assert_eq!(svip, UploadTierLimits { slice_size: 32 * MIB, part_size: 10 * GIB });
        assert!(svip.part_size.div_ceil(svip.slice_size as u64) <= 2048);

        let vip = UploadTierLimits::for_vip_type(Some(1));
        assert_eq!(vip, UploadTierLimits { slice_size: 16 * MIB, part_size: 8 * GIB });
        assert!(vip.part_size.div_ceil(vip.slice_size as u64) <= 2048);

        let free = UploadTierLimits::for_vip_type(Some(0));
        assert_eq!(free, UploadTierLimits { slice_size: 4 * MIB, part_size: 3 * GIB });
        assert!(free.part_size.div_ceil(free.slice_size as u64) <= 2048);
        assert_eq!(UploadTierLimits::for_vip_type(None), free);
    }

    #[tokio::test]
    async fn fetches_account_info_and_classifies_auth_error() {
        let base = serve_one(
            "200 OK",
            r#"{"errno":0,"uk":42,"baidu_name":"bname","netdisk_name":"nname","vip_type":2}"#,
        )
        .await;
        let info = get_account_info_with_base("tok", &base).await.unwrap();
        assert_eq!(info.uk, 42);
        assert_eq!(info.display_name(), "nname");
        assert_eq!(AccountInfo::vip_label(info.vip_type), "SVIP");

        let err_base = serve_one("200 OK", r#"{"errno":-6,"errmsg":"Invalid Bduss"}"#).await;
        let err = get_account_info_with_base("bad", &err_base).await.unwrap_err();
        assert_eq!(err.kind, BaiduErrorKind::AuthExpired);
        assert_eq!(err.to_command_error(), "ACCESS_TOKEN_EXPIRED");
    }

    #[tokio::test]
    async fn fetches_quota_with_explicit_or_derived_free_space() {
        let base1 = serve_one(
            "200 OK",
            r#"{"errno":0,"total":1000,"used":250,"free":750}"#,
        )
        .await;
        assert_eq!(
            get_quota_with_base("tok", &base1).await.unwrap(),
            QuotaInfo { total: 1000, used: 250, free: 750 }
        );

        let base2 = serve_one("200 OK", r#"{"errno":0,"total":1000,"used":400}"#).await;
        assert_eq!(
            get_quota_with_base("tok", &base2).await.unwrap(),
            QuotaInfo { total: 1000, used: 400, free: 600 }
        );
    }
}
