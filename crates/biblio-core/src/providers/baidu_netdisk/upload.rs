use md5::{Digest, Md5};
use reqwest::multipart::{Form, Part};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::http::{
    CancelToken, REQUEST_TIMEOUT, RETRY_BASE_DELAY, RequestError, pan_api_base, pcs_api_base,
    retry_loop_cancellable, send_and_parse, with_retry_cancellable,
};
use super::types::{
    BaiduError, BaiduErrorKind, CreateResponse, LocateUploadResponse, PrecreateResponse,
    SliceUploadResponse, UploadResult,
};

/// SVIP per-slice maximum (32 MiB). Used as the default by `upload_file`;
/// `upload_file_prehashed` accepts any tier-adapted `slice_size` (4/16/32 MiB).
pub const SLICE_SIZE_SVIP: usize = 32 * 1024 * 1024;
#[cfg(test)]
const SLICE_SIZE: usize = SLICE_SIZE_SVIP;

/// Rotate dynamic PCS upload edge nodes every 256 slices (matching pan-tools).
const HOST_ROTATE_PERIOD: usize = 256;
const LOCATE_UPLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// How many slice POSTs run concurrently. MUST be 1: Baidu's `superfile2`
/// endpoint cannot reliably handle concurrent slice uploads for a single file
/// — with >=2 in-flight POSTs the request body is intermittently dropped,
/// yielding errno 31299 ("Invalid param").
const SLICE_CONCURRENCY: usize = 1;

/// How many times the whole precreate->slices->create flow is re-attempted when
/// Baidu signals the upload session went stale mid-flight (uploadid expired,
/// or a block went missing at create time).
const MAX_SESSION_ATTEMPTS: usize = 3;

/// Baidu errno at `create` time meaning one or more slices the session
/// expected are missing server-side ("block miss in superfile2"). Recoverable
/// by re-precreating and re-uploading the missing slices.
const ERRNO_BLOCK_MISS: i32 = 31363;

/// Total timeout for a single slice POST (600s handles ~55 KB/s uplinks).
const SLICE_TIMEOUT: Duration = Duration::from_secs(600);

enum SessionError {
    Expired(String),
    Fatal(BaiduError),
}

/// Which long-running phase of the upload a progress tick belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadPhase {
    Hashing,
    Uploading,
}

/// Upload a local file to Baidu Netdisk under `remote_path` (hashing slices
/// first with SVIP 32 MiB slice size).
pub async fn upload_file(
    access_token: &str,
    local_path: &Path,
    remote_path: &str,
    mut on_progress: impl FnMut(UploadPhase, i64, i64),
) -> Result<UploadResult, BaiduError> {
    let slice_size = SLICE_SIZE_SVIP;
    let (slice_md5s, total_size) =
        hash_file_in_slices_with_progress(local_path, slice_size, |done, total| {
            on_progress(UploadPhase::Hashing, done as i64, total as i64);
        })?;

    upload_file_prehashed(
        access_token,
        local_path,
        remote_path,
        slice_size,
        slice_md5s,
        total_size,
        CancelToken::never(),
        async |_| {},
        on_progress,
    )
    .await
}

/// Upload a local file using precomputed `block_list` MD5s (typically produced
/// in a single pass during container encryption), with cooperative cancellation
/// and a callback emitting each newly-issued `uploadid` for checkpointing.
#[allow(clippy::too_many_arguments)]
pub async fn upload_file_prehashed<F: Future<Output = ()> + Send>(
    access_token: &str,
    local_path: &Path,
    remote_path: &str,
    slice_size: usize,
    block_list: Vec<String>,
    total_size: i64,
    cancel: CancelToken,
    on_upload_id: impl FnMut(String) -> F,
    on_progress: impl FnMut(UploadPhase, i64, i64),
) -> Result<UploadResult, BaiduError> {
    upload_file_prehashed_with_bases(
        access_token,
        local_path,
        remote_path,
        slice_size,
        block_list,
        total_size,
        &pan_api_base(),
        &pcs_api_base(),
        cancel,
        on_upload_id,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn upload_file_prehashed_with_bases<F: Future<Output = ()> + Send>(
    access_token: &str,
    local_path: &Path,
    remote_path: &str,
    slice_size: usize,
    block_list: Vec<String>,
    total_size: i64,
    pan_base: &str,
    pcs_base: &str,
    cancel: CancelToken,
    mut on_upload_id: impl FnMut(String) -> F,
    mut on_progress: impl FnMut(UploadPhase, i64, i64),
) -> Result<UploadResult, BaiduError> {
    if cancel.is_cancelled() {
        return Err(BaiduError::cancelled());
    }
    let total_slices = block_list.len();
    let block_list_json = serde_json::to_string(&block_list).map_err(|e| {
        BaiduError::new(
            BaiduErrorKind::Other,
            format!("Failed to serialize block_list: {e}"),
        )
    })?;

    let client = super::http_client()?;
    let mut on_slice_progress = |done: i64, total: i64| {
        on_progress(UploadPhase::Uploading, done, total);
    };

    let mut last_expired: Option<String> = None;
    for session in 1..=MAX_SESSION_ATTEMPTS {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        match run_upload_session(
            &client,
            access_token,
            local_path,
            remote_path,
            total_size,
            total_slices,
            slice_size,
            &block_list_json,
            pan_base,
            pcs_base,
            cancel.clone(),
            &mut on_upload_id,
            &mut on_slice_progress,
        )
        .await
        {
            Ok(result) => return Ok(result),
            Err(SessionError::Fatal(e)) => return Err(e),
            Err(SessionError::Expired(why)) => {
                eprintln!(
                    "Baidu upload session {session}/{MAX_SESSION_ATTEMPTS} expired ({why}); \
                     re-precreating to resume"
                );
                last_expired = Some(why);
            }
        }
    }

    Err(BaiduError::new(
        BaiduErrorKind::SessionExpired,
        format!(
            "Baidu upload failed after {MAX_SESSION_ATTEMPTS} session attempts (last: {})",
            last_expired.unwrap_or_else(|| "unknown".into())
        ),
    ))
}

#[allow(clippy::too_many_arguments)]
async fn run_upload_session<F: Future<Output = ()> + Send>(
    client: &reqwest::Client,
    access_token: &str,
    local_path: &Path,
    remote_path: &str,
    total_size: i64,
    total_slices: usize,
    slice_size: usize,
    block_list_json: &str,
    pan_base: &str,
    pcs_base: &str,
    cancel: CancelToken,
    on_upload_id: &mut impl FnMut(String) -> F,
    on_progress: &mut impl FnMut(i64, i64),
) -> Result<UploadResult, SessionError> {
    let pan_base = pan_base.trim_end_matches('/');
    let encoded_token = urlencoding::encode(access_token);

    // ── 1. Precreate ────────────────────────────────────────────────
    let precreate_url =
        format!("{pan_base}/rest/2.0/xpan/file?method=precreate&access_token={encoded_token}");
    let size_str = total_size.to_string();
    let precreate_form = [
        ("path", remote_path),
        ("size", size_str.as_str()),
        ("isdir", "0"),
        ("rtype", "3"),
        ("autoinit", "1"),
        ("block_list", block_list_json),
    ];

    let precreate: PrecreateResponse =
        with_retry_cancellable("precreate", cancel.clone(), || {
            client
                .post(&precreate_url)
                .timeout(REQUEST_TIMEOUT)
                .form(&precreate_form)
        })
        .await
        .map_err(SessionError::Fatal)?;

    if precreate.errno != 0 {
        return Err(SessionError::Fatal(BaiduError::from_errno(
            "precreate",
            precreate.errno,
            precreate.errmsg.as_deref(),
        )));
    }
    let uploadid = precreate.uploadid.ok_or_else(|| {
        SessionError::Fatal(BaiduError::new(
            BaiduErrorKind::Other,
            "Baidu precreate returned no uploadid",
        ))
    })?;
    on_upload_id(uploadid.clone()).await;

    let needed = needed_indices(&precreate.block_list, total_slices);

    // ── 2. Locate optimal PCS upload hosts (best-effort) ────────────
    let hosts = if needed.is_empty() {
        vec![pcs_base.trim_end_matches('/').to_string()]
    } else {
        locate_upload_hosts_with_base(client, access_token, remote_path, &uploadid, pcs_base).await
    };

    // ── 3. Upload needed slices ─────────────────────────────────────
    let already_present = total_slices.saturating_sub(needed.len());
    upload_slices(
        client,
        access_token,
        local_path,
        remote_path,
        &uploadid,
        &hosts,
        &needed,
        total_size,
        total_slices,
        slice_size,
        already_present,
        cancel.clone(),
        on_progress,
    )
    .await?;

    // ── 4. Create ───────────────────────────────────────────────────
    let create_url =
        format!("{pan_base}/rest/2.0/xpan/file?method=create&access_token={encoded_token}");
    let create_form = [
        ("path", remote_path),
        ("size", size_str.as_str()),
        ("isdir", "0"),
        ("rtype", "3"),
        ("uploadid", uploadid.as_str()),
        ("block_list", block_list_json),
    ];

    let create: CreateResponse = with_retry_cancellable("create", cancel, || {
        client
            .post(&create_url)
            .timeout(REQUEST_TIMEOUT)
            .form(&create_form)
    })
    .await
    .map_err(SessionError::Fatal)?;

    if create.errno != 0 {
        if create.errno == ERRNO_BLOCK_MISS {
            return Err(SessionError::Expired(format!(
                "create reported block miss (errno {ERRNO_BLOCK_MISS})"
            )));
        }
        return Err(SessionError::Fatal(BaiduError::from_errno(
            "create",
            create.errno,
            create.errmsg.as_deref(),
        )));
    }

    Ok(UploadResult {
        fs_id: create
            .fs_id
            .map(|v| v.to_string().trim_matches('"').to_string())
            .unwrap_or_default(),
        md5: create.md5.unwrap_or_default(),
        size: create.size.unwrap_or(total_size),
        path: create.path.unwrap_or_else(|| remote_path.to_string()),
    })
}

/// Query Baidu's `locateupload` endpoint for optimal regional PCS upload hosts,
/// always falling back to `pcs_base` (`https://d.pcs.baidu.com`).
pub(super) async fn locate_upload_hosts_with_base(
    client: &reqwest::Client,
    access_token: &str,
    remote_path: &str,
    uploadid: &str,
    pcs_base: &str,
) -> Vec<String> {
    let fallback = pcs_base.trim_end_matches('/').to_string();
    let url = format!(
        "{fallback}/rest/2.0/pcs/file?method=locateupload&access_token={}&upload_version=2.0&path={}&uploadid={}",
        urlencoding::encode(access_token),
        urlencoding::encode(remote_path),
        urlencoding::encode(uploadid),
    );
    let resp = match client.get(&url).timeout(LOCATE_UPLOAD_TIMEOUT).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => return vec![fallback],
    };
    let parsed: LocateUploadResponse = match resp.json().await {
        Ok(v) => v,
        Err(_) => return vec![fallback],
    };
    if parsed.errno.is_some_and(|e| e != 0) || parsed.error_code.is_some_and(|e| e != 0) {
        return vec![fallback];
    }

    let mut hosts = Vec::new();
    let candidates = parsed
        .servers
        .iter()
        .map(|s| s.server.as_str())
        .chain(parsed.server.iter().map(String::as_str))
        .chain(parsed.host.iter().map(String::as_str))
        .chain(parsed.bak_server.iter().map(String::as_str));
    for raw in candidates {
        if let Some(norm) = normalize_upload_host(raw)
            && !hosts.contains(&norm)
        {
            hosts.push(norm);
        }
    }
    if !hosts.contains(&fallback) {
        hosts.push(fallback);
    }
    hosts
}

fn normalize_upload_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        // Keep plaintext http:// only for local loopback test hosts.
        if rest.starts_with("127.0.0.1") || rest.starts_with("localhost") {
            return Some(trimmed.to_string());
        }
        return Some(format!("https://{rest}"));
    }
    if trimmed.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    Some(format!("https://{trimmed}"))
}

fn needed_indices(block_list: &[u32], total_slices: usize) -> Vec<usize> {
    if block_list.is_empty() {
        return Vec::new();
    }
    let mut idx: Vec<usize> = block_list
        .iter()
        .map(|&i| i as usize)
        .filter(|&i| i < total_slices)
        .collect();
    idx.sort_unstable();
    idx.dedup();
    idx
}

#[allow(clippy::too_many_arguments)]
async fn upload_slices(
    client: &reqwest::Client,
    access_token: &str,
    local_path: &Path,
    remote_path: &str,
    uploadid: &str,
    hosts: &[String],
    needed: &[usize],
    total_size: i64,
    total_slices: usize,
    slice_size: usize,
    already_present: usize,
    cancel: CancelToken,
    on_progress: &mut impl FnMut(i64, i64),
) -> Result<(), SessionError> {
    use tokio::task::JoinSet;

    let report = |completed: usize, on_progress: &mut dyn FnMut(i64, i64)| {
        let done_slices = (already_present + completed) as i64;
        let uploaded = (done_slices * slice_size as i64).min(total_size);
        on_progress(uploaded, total_size);
    };

    if needed.is_empty() {
        report(0, on_progress);
        return Ok(());
    }
    report(0, on_progress);
    let _ = total_slices;

    let mut file = std::fs::File::open(local_path)
        .map_err(|e| SessionError::Fatal(BaiduError::from(e)))?;
    let mut buf = vec![0u8; slice_size];
    let mut join_set: JoinSet<Result<(), SessionError>> = JoinSet::new();
    let mut iter = needed.iter().copied().enumerate();
    let mut next = iter.next();
    let mut completed = 0usize;
    let encoded_token = urlencoding::encode(access_token).into_owned();
    let encoded_path = urlencoding::encode(remote_path).into_owned();

    loop {
        if cancel.is_cancelled() {
            join_set.abort_all();
            return Err(SessionError::Fatal(BaiduError::cancelled()));
        }

        while join_set.len() < SLICE_CONCURRENCY {
            let Some((slice_pos, partseq)) = next else {
                break;
            };
            next = iter.next();

            let offset = partseq as u64 * slice_size as u64;
            file.seek(SeekFrom::Start(offset))
                .map_err(|e| SessionError::Fatal(BaiduError::from(e)))?;
            let mut read_total = 0usize;
            while read_total < slice_size {
                let n = file
                    .read(&mut buf[read_total..])
                    .map_err(|e| SessionError::Fatal(BaiduError::from(e)))?;
                if n == 0 {
                    break;
                }
                read_total += n;
            }
            let slice_bytes = buf[..read_total].to_vec();

            let client = client.clone();
            let base_host_idx = (slice_pos / HOST_ROTATE_PERIOD) % hosts.len();
            let hosts = hosts.to_vec();
            let query = format!(
                "/rest/2.0/pcs/superfile2?method=upload&access_token={encoded_token}\
                 &type=tmpfile&path={encoded_path}&uploadid={uploadid}&partseq={partseq}"
            );
            let task_cancel = cancel.clone();
            join_set.spawn(async move {
                upload_one_slice(
                    &client,
                    &hosts,
                    base_host_idx,
                    &query,
                    slice_bytes,
                    partseq,
                    task_cancel,
                )
                .await
            });
        }

        let Some(joined) = join_set.join_next().await else {
            break;
        };
        match joined {
            Ok(Ok(())) => {
                completed += 1;
                report(completed, on_progress);
            }
            Ok(Err(e)) => {
                join_set.abort_all();
                return Err(e);
            }
            Err(join_err) => {
                join_set.abort_all();
                return Err(SessionError::Fatal(BaiduError::new(
                    BaiduErrorKind::Other,
                    format!("slice task join error: {join_err}"),
                )));
            }
        }
    }

    Ok(())
}

async fn upload_one_slice(
    client: &reqwest::Client,
    hosts: &[String],
    base_host_idx: usize,
    query: &str,
    slice_bytes: Vec<u8>,
    partseq: usize,
    cancel: CancelToken,
) -> Result<(), SessionError> {
    let attempt_idx = AtomicUsize::new(0);
    let resp: SliceUploadResponse = retry_loop_cancellable(
        &format!("slice {partseq}"),
        RETRY_BASE_DELAY,
        cancel,
        RequestError::is_transient,
        |e| e,
        || RequestError {
            status: None,
            errno: None,
            message: "Transfer cancelled".to_string(),
        },
        || {
            let step = attempt_idx.fetch_add(1, Ordering::Relaxed);
            let idx = (base_host_idx + step) % hosts.len();
            let slice_url = format!("{}{query}", hosts[idx]);
            let form = Form::new().part(
                "file",
                Part::bytes(slice_bytes.clone()).file_name(format!("part{partseq}")),
            );
            send_and_parse::<SliceUploadResponse>(
                client
                    .post(&slice_url)
                    .timeout(SLICE_TIMEOUT)
                    .multipart(form),
            )
        },
    )
    .await
    .map_err(|e| {
        if e.message == "Transfer cancelled" {
            return SessionError::Fatal(BaiduError::cancelled());
        }
        if e.is_forbidden() && !matches!(e.errno, Some(-6 | 110 | 111 | 31045)) {
            SessionError::Expired(format!("slice {partseq} got HTTP 403 (uploadid expired)"))
        } else {
            SessionError::Fatal(BaiduError::from(e))
        }
    })?;

    if let Some(errno) = resp.errno.or(resp.error_code)
        && errno != 0
    {
        return Err(SessionError::Fatal(BaiduError::from_errno(
            "superfile2",
            errno,
            resp.error_msg.as_deref(),
        )));
    }
    if resp.md5.is_none() {
        return Err(SessionError::Fatal(BaiduError::new(
            BaiduErrorKind::Other,
            format!("superfile2 returned no md5 for partseq {partseq}"),
        )));
    }
    Ok(())
}

/// Hash a file in fixed-size slices, returning per-slice MD5s (hex) and total bytes.
pub(super) fn hash_file_in_slices_with_progress(
    path: &Path,
    slice_size: usize,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(Vec<String>, i64), BaiduError> {
    let mut file = std::fs::File::open(path)?;
    let total_size = file.metadata()?.len();
    let mut buf = vec![0u8; slice_size];
    let mut hashes = Vec::new();
    let mut total: i64 = 0;

    loop {
        let mut read_total = 0usize;
        while read_total < slice_size {
            let n = file.read(&mut buf[read_total..])?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        if read_total == 0 {
            break;
        }
        total += read_total as i64;

        let mut hasher = Md5::new();
        hasher.update(&buf[..read_total]);
        hashes.push(hex_encode(&hasher.finalize()));
        on_progress(total as u64, total_size);

        if read_total < slice_size {
            break;
        }
    }

    if hashes.is_empty() {
        let hasher = Md5::new();
        hashes.push(hex_encode(&hasher.finalize()));
    }

    Ok((hashes, total))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests;
