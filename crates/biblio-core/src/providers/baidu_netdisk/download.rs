use std::fs::OpenOptions;
use std::future::Future;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::RANGE;
use tokio::sync::{Mutex as AsyncMutex, RwLock};
use tokio::task::JoinSet;

use super::http::{
    CancelToken, RETRY_BASE_DELAY, RETRY_MAX_DELAY, REQUEST_TIMEOUT, RequestError, pan_api_base,
    with_retry_cancellable,
};
use super::types::{BaiduError, BaiduErrorKind, FilemetasResponse};

const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_CHUNK_SIZE: u64 = 4 * 1024 * 1024;
const RANGE_CONCURRENCY_THRESHOLD: u64 = 16 * 1024 * 1024;
const DOWNLOAD_CONCURRENCY: usize = 4;
const DOWNLOAD_MAX_STALL_RETRIES: usize = 5;
const DOWNLOAD_MAX_TOTAL_RETRIES: usize = 24;
const PROBE_END_BYTE: u64 = 32 * 1024 - 1;

#[derive(Clone, Copy)]
struct DownloadTuning {
    chunk_size: u64,
    concurrency_threshold: u64,
    concurrency: usize,
    read_idle_timeout: Duration,
    retry_base_delay: Duration,
}

impl Default for DownloadTuning {
    fn default() -> Self {
        Self {
            chunk_size: DOWNLOAD_CHUNK_SIZE,
            concurrency_threshold: RANGE_CONCURRENCY_THRESHOLD,
            concurrency: DOWNLOAD_CONCURRENCY,
            read_idle_timeout: READ_IDLE_TIMEOUT,
            retry_base_delay: RETRY_BASE_DELAY,
        }
    }
}

/// Look up the short-lived download link for a single file by its `fs_id`.
/// Baidu requires a fresh dlink per download attempt — the URL it returns
/// embeds an expiring signature, so callers should consume it immediately
/// instead of caching across retries.
pub(super) async fn get_download_dlink_with_base(
    access_token: &str,
    fs_id: &str,
    base: &str,
    cancel: CancelToken,
) -> Result<String, BaiduError> {
    let client = super::http_client()?;
    let fsids = format!("[{fs_id}]");
    let url = format!(
        "{}/rest/2.0/xpan/multimedia?method=filemetas&access_token={}&fsids={}&dlink=1&thumb=0&extra=0",
        base.trim_end_matches('/'),
        urlencoding::encode(access_token),
        urlencoding::encode(&fsids),
    );

    let resp: FilemetasResponse = with_retry_cancellable("filemetas", cancel, || {
        client.get(&url).timeout(REQUEST_TIMEOUT)
    })
    .await?;

    if resp.errno != 0 {
        return Err(BaiduError::from_errno(
            "filemetas",
            resp.errno,
            resp.errmsg.as_deref(),
        ));
    }

    resp.list
        .into_iter()
        .find_map(|e| e.dlink)
        .ok_or_else(|| BaiduError::new(BaiduErrorKind::NotFound, "Baidu filemetas returned no dlink"))
}

/// Destination, expected size, cancellation, and progress sink for a Baidu download.
pub struct DownloadRequest<'a> {
    pub dest: &'a Path,
    pub expected_size: Option<u64>,
    pub cancel: CancelToken,
    pub on_progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
}

impl<'a> DownloadRequest<'a> {
    pub fn new(
        dest: &'a Path,
        expected_size: Option<u64>,
        cancel: CancelToken,
        on_progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
    ) -> Self {
        Self {
            dest,
            expected_size,
            cancel,
            on_progress,
        }
    }

    pub fn quiet(dest: &'a Path, expected_size: Option<u64>, cancel: CancelToken) -> Self {
        Self::new(dest, expected_size, cancel, Arc::new(|_, _| {}))
    }
}

struct FetchSource<'a> {
    access_token: &'a str,
    fetcher: DlinkFetcher,
    can_refresh: bool,
}

/// Stream the file at `dlink` to `dest` without buffering the whole file in RAM.
#[cfg(test)]
pub(super) async fn download_to(access_token: &str, dlink: &str, dest: &Path) -> Result<u64, BaiduError> {
    let dlink = dlink.to_string();
    let fetcher: DlinkFetcher = Arc::new(move |_| {
        let link = dlink.clone();
        Box::pin(async move { Ok(link) })
    });
    download_with_fetcher(
        FetchSource {
            access_token,
            fetcher,
            can_refresh: false,
        },
        DownloadRequest::quiet(dest, None, CancelToken::never()),
        DownloadTuning::default(),
    )
    .await
}

/// Download a Baidu Netdisk file by `fs_id` to `dest` with streaming disk writes,
/// bounded-concurrent HTTP `Range` transfers for large objects, read-idle stall
/// detection, automatic `dlink` refresh on HTTP 403, progress reporting, and
/// cooperative cancellation.
pub async fn download_file_to(
    access_token: &str,
    fs_id: &str,
    request: DownloadRequest<'_>,
) -> Result<u64, BaiduError> {
    let base = pan_api_base();
    let token = access_token.to_string();
    let id = fs_id.to_string();
    let fetcher: DlinkFetcher = Arc::new(move |cancel_tok| {
        let base = base.clone();
        let token = token.clone();
        let id = id.clone();
        Box::pin(async move { get_download_dlink_with_base(&token, &id, &base, cancel_tok).await })
    });
    download_with_fetcher(
        FetchSource {
            access_token,
            fetcher,
            can_refresh: true,
        },
        request,
        DownloadTuning::default(),
    )
    .await
}

type DlinkFuture = Pin<Box<dyn Future<Output = Result<String, BaiduError>> + Send>>;
type DlinkFetcher = Arc<dyn Fn(CancelToken) -> DlinkFuture + Send + Sync>;

struct SharedDlink {
    current: RwLock<String>,
    refresh_lock: AsyncMutex<()>,
    fetcher: DlinkFetcher,
    can_refresh: bool,
}

impl SharedDlink {
    async fn init(
        fetcher: DlinkFetcher,
        can_refresh: bool,
        cancel: &mut CancelToken,
    ) -> Result<Self, BaiduError> {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        let tok = cancel.clone();
        let initial = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = fetcher(tok) => res?,
        };
        Ok(Self {
            current: RwLock::new(initial),
            refresh_lock: AsyncMutex::new(()),
            fetcher,
            can_refresh,
        })
    }

    async fn get(&self) -> String {
        self.current.read().await.clone()
    }

    /// Coordinate a single dlink refresh across concurrent workers when HTTP 403
    /// signals the signature expired.
    async fn refresh_if_stale(
        &self,
        stale_link: &str,
        cancel: &mut CancelToken,
    ) -> Result<Option<String>, BaiduError> {
        if !self.can_refresh {
            return Ok(None);
        }
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        let _guard = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            guard = self.refresh_lock.lock() => guard,
        };
        {
            let cur = self.current.read().await;
            if *cur != stale_link {
                return Ok(Some(cur.clone()));
            }
        }
        let tok = cancel.clone();
        let fresh = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = (self.fetcher)(tok) => res?,
        };
        *self.current.write().await = fresh.clone();
        Ok(Some(fresh))
    }
}

struct PartGuard {
    path: PathBuf,
    active: bool,
}

impl PartGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn append_access_token(dlink: &str, access_token: &str) -> String {
    if access_token.is_empty() || dlink.contains("access_token=") {
        return dlink.to_string();
    }
    let encoded = urlencoding::encode(access_token);
    if dlink.contains('?') {
        format!("{dlink}&access_token={encoded}")
    } else {
        format!("{dlink}?access_token={encoded}")
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let total = header.rsplit('/').next()?.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok()
}

fn parse_header_u64(resp: &reqwest::Response, name: &str) -> Option<u64> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn part_path_for(dest: &Path) -> PathBuf {
    let ext = dest
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("part");
    dest.with_extension(format!("{ext}.part"))
}

async fn download_with_fetcher(
    source: FetchSource<'_>,
    request: DownloadRequest<'_>,
    tuning: DownloadTuning,
) -> Result<u64, BaiduError> {
    let FetchSource {
        access_token,
        fetcher,
        can_refresh,
    } = source;
    let DownloadRequest {
        dest,
        expected_size,
        mut cancel,
        on_progress: progress_cb,
    } = request;

    if cancel.is_cancelled() {
        return Err(BaiduError::cancelled());
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let client = super::http_client()?;
    let shared_dlink = Arc::new(SharedDlink::init(fetcher, can_refresh, &mut cancel).await?);
    let part_path = part_path_for(dest);
    let mut part_guard = PartGuard::new(part_path.clone());

    // Probe attempt loop: negotiates Range support, total length, and
    // handles early 403/5xx/stall errors before committing to single vs multi-range.
    let mut probe_resp: Option<reqwest::Response> = None;
    let mut delay = tuning.retry_base_delay;
    for attempt in 1..=DOWNLOAD_MAX_STALL_RETRIES {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        let dlink = shared_dlink.get().await;
        let url = append_access_token(&dlink, access_token);
        let send_fut = client
            .get(&url)
            .header(RANGE, format!("bytes=0-{PROBE_END_BYTE}"))
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = tokio::time::timeout(tuning.read_idle_timeout, send_fut) => match res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    let req_err = RequestError::from_transport(e);
                    if attempt == DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(req_err.into());
                    }
                    backoff_cancellable(&mut cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
                Err(_) => {
                    if attempt == DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(BaiduError::new(
                            BaiduErrorKind::Network,
                            "Download timed out waiting for response headers",
                        ));
                    }
                    backoff_cancellable(&mut cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
            }
        };

        let status = resp.status();
        if status.is_success() {
            probe_resp = Some(resp);
            break;
        }
        if (status == StatusCode::FORBIDDEN || status == StatusCode::RANGE_NOT_SATISFIABLE)
            && attempt < DOWNLOAD_MAX_STALL_RETRIES
            && shared_dlink.refresh_if_stale(&dlink, &mut cancel).await?.is_some()
        {
            continue;
        }
        let req_err = RequestError::from_response(resp).await;
        if req_err.is_transient() && attempt < DOWNLOAD_MAX_STALL_RETRIES {
            backoff_cancellable(&mut cancel, delay).await?;
            delay = (delay * 2).min(RETRY_MAX_DELAY);
            continue;
        }
        return Err(req_err.into());
    }

    let mut resp = probe_resp.expect("probe loop either breaks with Some or returns Err");
    let status = resp.status();
    let supports_range = status == StatusCode::PARTIAL_CONTENT;
    let header_total = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total)
        .or_else(|| parse_header_u64(&resp, "x-bs-file-size"))
        .or_else(|| (!supports_range).then(|| resp.content_length()).flatten());
    let total_size = header_total.or(expected_size);

    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&part_path)?;
    let file_mutex = Arc::new(Mutex::new(file));

    let downloaded = Arc::new(AtomicU64::new(0));
    let mut written: u64 = 0;

    // Drain the probe response body into offset 0..written.
    let probe_stream_err = stream_response_to_file(
        &mut resp,
        &file_mutex,
        &mut written,
        u64::MAX,
        total_size.unwrap_or(0),
        &downloaded,
        &progress_cb,
        &mut cancel,
        tuning.read_idle_timeout,
    )
    .await;

    let mut finished_bytes: Option<u64> = None;

    if let Err(err) = probe_stream_err {
        if err.is_cancelled() || err.is_auth_expired() {
            return Err(err);
        }
        if !supports_range {
            // 200 OK stream broke mid-body: retry whole-file stream cleanly.
            finished_bytes = Some(
                stream_full_with_retry(
                    &client,
                    access_token,
                    &shared_dlink,
                    &file_mutex,
                    total_size,
                    &downloaded,
                    &progress_cb,
                    &mut cancel,
                    tuning,
                )
                .await?,
            );
        } else {
            // 206 partial probe dropped mid-body; continue from `written` below.
        }
    }

    if finished_bytes.is_none() {
        if !supports_range {
            finished_bytes = Some(written);
        } else {
            let Some(total) = total_size else {
                // Unknown total with 206 is unusual; treat probe payload as complete if empty/small.
                finished_bytes = Some(written);
                // Fall through to publish.
                return finalize_download(
                    &file_mutex,
                    &part_path,
                    dest,
                    &mut part_guard,
                    &cancel,
                    finished_bytes.unwrap(),
                )
                .await;
            };

            if written >= total {
                finished_bytes = Some(written);
            } else if total >= tuning.concurrency_threshold {
                {
                    let f = file_mutex.lock().unwrap();
                    f.set_len(total)?;
                }
                download_ranges_concurrent(
                    &client,
                    access_token,
                    &shared_dlink,
                    &file_mutex,
                    written,
                    total,
                    &downloaded,
                    &progress_cb,
                    cancel.clone(),
                    tuning,
                )
                .await?;
                finished_bytes = Some(total);
            } else {
                download_single_range_resumable(
                    &client,
                    access_token,
                    &shared_dlink,
                    &file_mutex,
                    written,
                    total,
                    &downloaded,
                    &progress_cb,
                    &mut cancel,
                    tuning,
                )
                .await?;
                finished_bytes = Some(total);
            }
        }
    }

    finalize_download(
        &file_mutex,
        &part_path,
        dest,
        &mut part_guard,
        &cancel,
        finished_bytes.unwrap_or(written),
    )
    .await
}

async fn finalize_download(
    file_mutex: &Arc<Mutex<std::fs::File>>,
    part_path: &Path,
    dest: &Path,
    part_guard: &mut PartGuard,
    cancel: &CancelToken,
    total_written: u64,
) -> Result<u64, BaiduError> {
    if cancel.is_cancelled() {
        return Err(BaiduError::cancelled());
    }
    {
        let mut f = file_mutex.lock().unwrap();
        f.flush()?;
        f.sync_all()?;
    }
    tokio::fs::rename(part_path, dest).await?;
    part_guard.disarm();
    Ok(total_written)
}

async fn backoff_cancellable(cancel: &mut CancelToken, delay: Duration) -> Result<(), BaiduError> {
    if delay.is_zero() {
        return Ok(());
    }
    tokio::select! {
        _ = cancel.cancelled() => Err(BaiduError::cancelled()),
        _ = tokio::time::sleep(delay) => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_response_to_file(
    resp: &mut reqwest::Response,
    file_mutex: &Arc<Mutex<std::fs::File>>,
    cursor: &mut u64,
    end_exclusive: u64,
    total_for_progress: u64,
    downloaded: &Arc<AtomicU64>,
    progress_cb: &Arc<dyn Fn(u64, u64) + Send + Sync>,
    cancel: &mut CancelToken,
    idle_timeout: Duration,
) -> Result<(), BaiduError> {
    loop {
        if *cursor >= end_exclusive {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        let next_chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = tokio::time::timeout(idle_timeout, resp.chunk()) => res,
        };
        let chunk = match next_chunk {
            Ok(Ok(Some(c))) => c,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(e)) => return Err(BaiduError::from(e)),
            Err(_) => {
                return Err(BaiduError::new(
                    BaiduErrorKind::Network,
                    "Download stalled (read idle timeout)",
                ));
            }
        };
        if chunk.is_empty() {
            continue;
        }
        let remaining = end_exclusive.saturating_sub(*cursor) as usize;
        let to_write = chunk.len().min(remaining);
        {
            let mut f = file_mutex.lock().unwrap();
            f.seek(SeekFrom::Start(*cursor))?;
            f.write_all(&chunk[..to_write])?;
        }
        *cursor += to_write as u64;
        let done = downloaded.fetch_add(to_write as u64, Ordering::Relaxed) + to_write as u64;
        if total_for_progress > 0 {
            progress_cb(done.min(total_for_progress), total_for_progress);
        }
        if to_write < chunk.len() {
            return Ok(());
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_full_with_retry(
    client: &reqwest::Client,
    access_token: &str,
    shared_dlink: &Arc<SharedDlink>,
    file_mutex: &Arc<Mutex<std::fs::File>>,
    expected_total: Option<u64>,
    downloaded: &Arc<AtomicU64>,
    progress_cb: &Arc<dyn Fn(u64, u64) + Send + Sync>,
    cancel: &mut CancelToken,
    tuning: DownloadTuning,
) -> Result<u64, BaiduError> {
    let mut delay = tuning.retry_base_delay;
    for attempt in 1..=DOWNLOAD_MAX_STALL_RETRIES {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        {
            let f = file_mutex.lock().unwrap();
            f.set_len(0)?;
        }
        downloaded.store(0, Ordering::Relaxed);
        let dlink = shared_dlink.get().await;
        let url = append_access_token(&dlink, access_token);
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = tokio::time::timeout(tuning.read_idle_timeout, client.get(&url).send()) => match res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    if attempt == DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(RequestError::from_transport(e).into());
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
                Err(_) => {
                    if attempt == DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(BaiduError::new(BaiduErrorKind::Network, "Download timed out"));
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
            }
        };
        if !resp.status().is_success() {
            let status = resp.status();
            if status == StatusCode::FORBIDDEN
                && attempt < DOWNLOAD_MAX_STALL_RETRIES
                && shared_dlink.refresh_if_stale(&dlink, cancel).await?.is_some()
            {
                continue;
            }
            let req_err = RequestError::from_response(resp).await;
            if req_err.is_transient() && attempt < DOWNLOAD_MAX_STALL_RETRIES {
                backoff_cancellable(cancel, delay).await?;
                delay = (delay * 2).min(RETRY_MAX_DELAY);
                continue;
            }
            return Err(req_err.into());
        }
        let total = resp.content_length().or(expected_total).unwrap_or(0);
        let mut resp = resp;
        let mut cursor = 0u64;
        match stream_response_to_file(
            &mut resp,
            file_mutex,
            &mut cursor,
            u64::MAX,
            total,
            downloaded,
            progress_cb,
            cancel,
            tuning.read_idle_timeout,
        )
        .await
        {
            Ok(()) => return Ok(cursor),
            Err(e) if e.is_cancelled() || e.is_auth_expired() => return Err(e),
            Err(e) => {
                if attempt == DOWNLOAD_MAX_STALL_RETRIES {
                    return Err(e);
                }
                backoff_cancellable(cancel, delay).await?;
                delay = (delay * 2).min(RETRY_MAX_DELAY);
            }
        }
    }
    Err(BaiduError::new(
        BaiduErrorKind::Network,
        "Download failed after retries",
    ))
}

#[allow(clippy::too_many_arguments)]
async fn download_single_range_resumable(
    client: &reqwest::Client,
    access_token: &str,
    shared_dlink: &Arc<SharedDlink>,
    file_mutex: &Arc<Mutex<std::fs::File>>,
    start: u64,
    total: u64,
    downloaded: &Arc<AtomicU64>,
    progress_cb: &Arc<dyn Fn(u64, u64) + Send + Sync>,
    cancel: &mut CancelToken,
    tuning: DownloadTuning,
) -> Result<(), BaiduError> {
    download_range_resumable(
        client,
        access_token,
        shared_dlink,
        file_mutex,
        start,
        total,
        total,
        downloaded,
        progress_cb,
        cancel,
        tuning,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_ranges_concurrent(
    client: &reqwest::Client,
    access_token: &str,
    shared_dlink: &Arc<SharedDlink>,
    file_mutex: &Arc<Mutex<std::fs::File>>,
    start: u64,
    total: u64,
    downloaded: &Arc<AtomicU64>,
    progress_cb: &Arc<dyn Fn(u64, u64) + Send + Sync>,
    cancel: CancelToken,
    tuning: DownloadTuning,
) -> Result<(), BaiduError> {
    let mut ranges = Vec::new();
    let mut off = start;
    while off < total {
        let end = (off + tuning.chunk_size).min(total);
        ranges.push((off, end));
        off = end;
    }

    let mut join_set: JoinSet<Result<(), BaiduError>> = JoinSet::new();
    let mut iter = ranges.into_iter();
    let mut next = iter.next();

    loop {
        while join_set.len() < tuning.concurrency {
            let Some((r_start, r_end)) = next else { break };
            next = iter.next();

            let client = client.clone();
            let token = access_token.to_string();
            let dlink = shared_dlink.clone();
            let file = file_mutex.clone();
            let downloaded = downloaded.clone();
            let progress = progress_cb.clone();
            let mut task_cancel = cancel.clone();

            join_set.spawn(async move {
                download_range_resumable(
                    &client,
                    &token,
                    &dlink,
                    &file,
                    r_start,
                    r_end,
                    total,
                    &downloaded,
                    &progress,
                    &mut task_cancel,
                    tuning,
                )
                .await
            });
        }

        let Some(joined) = join_set.join_next().await else {
            break;
        };
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                join_set.abort_all();
                return Err(e);
            }
            Err(join_err) => {
                join_set.abort_all();
                return Err(BaiduError::new(
                    BaiduErrorKind::Other,
                    format!("Download worker task failed: {join_err}"),
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_range_resumable(
    client: &reqwest::Client,
    access_token: &str,
    shared_dlink: &Arc<SharedDlink>,
    file_mutex: &Arc<Mutex<std::fs::File>>,
    start: u64,
    end_exclusive: u64,
    total_for_progress: u64,
    downloaded: &Arc<AtomicU64>,
    progress_cb: &Arc<dyn Fn(u64, u64) + Send + Sync>,
    cancel: &mut CancelToken,
    tuning: DownloadTuning,
) -> Result<(), BaiduError> {
    let mut cursor = start;
    let mut stall_attempts = 0usize;
    let mut total_attempts = 0usize;
    let mut delay = tuning.retry_base_delay;

    while cursor < end_exclusive {
        if cancel.is_cancelled() {
            return Err(BaiduError::cancelled());
        }
        total_attempts += 1;
        if total_attempts > DOWNLOAD_MAX_TOTAL_RETRIES {
            return Err(BaiduError::new(
                BaiduErrorKind::Network,
                "Download chunk exceeded maximum retry budget",
            ));
        }

        let before = cursor;
        let dlink = shared_dlink.get().await;
        let url = append_access_token(&dlink, access_token);
        let range_hdr = format!("bytes={cursor}-{}", end_exclusive - 1);
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(BaiduError::cancelled()),
            res = tokio::time::timeout(
                tuning.read_idle_timeout,
                client.get(&url).header(RANGE, range_hdr).send(),
            ) => match res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    stall_attempts += 1;
                    let req_err = RequestError::from_transport(e);
                    if stall_attempts >= DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(req_err.into());
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
                Err(_) => {
                    stall_attempts += 1;
                    if stall_attempts >= DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(BaiduError::new(
                            BaiduErrorKind::Network,
                            "Download stalled waiting for range response",
                        ));
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                    continue;
                }
            }
        };

        let status = resp.status();
        if status == StatusCode::FORBIDDEN || status == StatusCode::RANGE_NOT_SATISFIABLE {
            if stall_attempts < DOWNLOAD_MAX_STALL_RETRIES
                && shared_dlink.refresh_if_stale(&dlink, cancel).await?.is_some()
            {
                stall_attempts += 1;
                continue;
            }
            return Err(RequestError::from_response(resp).await.into());
        }
        if !status.is_success() {
            let req_err = RequestError::from_response(resp).await;
            if req_err.is_transient() && stall_attempts + 1 < DOWNLOAD_MAX_STALL_RETRIES {
                stall_attempts += 1;
                backoff_cancellable(cancel, delay).await?;
                delay = (delay * 2).min(RETRY_MAX_DELAY);
                continue;
            }
            return Err(req_err.into());
        }
        // Server ignored Range and returned 200 OK while cursor > 0: only valid if cursor == 0.
        if status == StatusCode::OK && cursor > 0 {
            return Err(BaiduError::new(
                BaiduErrorKind::Network,
                "Remote server ignored Range header during resume",
            ));
        }

        let mut resp = resp;
        match stream_response_to_file(
            &mut resp,
            file_mutex,
            &mut cursor,
            end_exclusive,
            total_for_progress,
            downloaded,
            progress_cb,
            cancel,
            tuning.read_idle_timeout,
        )
        .await
        {
            Ok(()) => {
                if cursor >= end_exclusive {
                    return Ok(());
                }
                // Server closed early before end_exclusive.
                if cursor > before {
                    stall_attempts = 0;
                    delay = tuning.retry_base_delay;
                } else {
                    stall_attempts += 1;
                    if stall_attempts >= DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(BaiduError::new(
                            BaiduErrorKind::Network,
                            "Remote server closed download stream prematurely",
                        ));
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                }
            }
            Err(e) if e.is_cancelled() || e.is_auth_expired() => return Err(e),
            Err(e) => {
                if cursor > before {
                    // Progress was made before the drop; resume cleanly from new `cursor`.
                    stall_attempts = 0;
                    delay = tuning.retry_base_delay;
                } else {
                    stall_attempts += 1;
                    if stall_attempts >= DOWNLOAD_MAX_STALL_RETRIES {
                        return Err(e);
                    }
                    backoff_cancellable(cancel, delay).await?;
                    delay = (delay * 2).min(RETRY_MAX_DELAY);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::baidu_netdisk::http::CancelSender;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn fast_tuning() -> DownloadTuning {
        DownloadTuning {
            chunk_size: 64 * 1024,
            concurrency_threshold: 128 * 1024,
            concurrency: 4,
            read_idle_timeout: Duration::from_secs(2),
            retry_base_delay: Duration::from_millis(10),
        }
    }

    async fn read_req(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn parse_range_header(req: &str, total: usize) -> Option<(usize, usize)> {
        for line in req.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("range")
                && let Some(spec) = v.trim().strip_prefix("bytes=")
                && let Some((a, b)) = spec.split_once('-')
            {
                let start: usize = a.parse().ok()?;
                let end: usize = b.parse().ok()?;
                return Some((start, end.min(total.saturating_sub(1))));
            }
        }
        None
    }

    #[tokio::test]
    async fn streams_non_range_200_download() {
        let payload: Vec<u8> = (0..12_345).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data = payload.clone();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_req(&mut stream).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(&data).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("small.bin");
        let got = download_to("tok", &format!("http://{addr}/file"), &dest)
            .await
            .unwrap();
        assert_eq!(got, payload.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert!(!part_path_for(&dest).exists());
    }

    #[tokio::test]
    async fn downloads_large_file_with_concurrent_ranges_and_progress() {
        let payload: Vec<u8> = (0..300 * 1024).map(|i| ((i * 17) % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data = Arc::new(payload.clone());
        let range_requests = Arc::new(AtomicUsize::new(0));
        let rr = range_requests.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let data = data.clone();
                let rr = rr.clone();
                tokio::spawn(async move {
                    let req = read_req(&mut stream).await;
                    if let Some((start, end)) = parse_range_header(&req, data.len()) {
                        rr.fetch_add(1, Ordering::SeqCst);
                        let slice = &data[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len(),
                            slice.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes()).await;
                        let _ = stream.write_all(slice).await;
                    }
                });
            }
        });

        let dlink = format!("http://{addr}/big");
        let fetcher: DlinkFetcher = Arc::new(move |_| {
            let l = dlink.clone();
            Box::pin(async move { Ok(l) })
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("big.bin");
        let last_progress = Arc::new(AtomicU64::new(0));
        let lp = last_progress.clone();
        let got = download_with_fetcher(
            FetchSource {
                access_token: "tok",
                fetcher,
                can_refresh: true,
            },
            DownloadRequest::new(
                &dest,
                Some(payload.len() as u64),
                CancelToken::never(),
                Arc::new(move |done, total| {
                    assert!(done <= total);
                    lp.fetch_max(done, Ordering::SeqCst);
                }),
            ),
            fast_tuning(),
        )
        .await
        .unwrap();

        assert_eq!(got, payload.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert_eq!(last_progress.load(Ordering::SeqCst), payload.len() as u64);
        assert!(range_requests.load(Ordering::SeqCst) >= 5);
    }

    #[tokio::test]
    async fn resumes_dropped_range_and_refreshes_expired_dlink_on_403() {
        let payload: Vec<u8> = (0..180 * 1024).map(|i| (i % 239) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data = Arc::new(payload.clone());
        let drop_once = Arc::new(AtomicUsize::new(0));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let data = data.clone();
                let drop_once = drop_once.clone();
                tokio::spawn(async move {
                    let req = read_req(&mut stream).await;
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/v1") {
                        // Simulate expired dlink once the probe finishes (any range > 0).
                        if let Some((start, _)) = parse_range_header(&req, data.len())
                            && start > 0
                        {
                            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 7\r\nConnection: close\r\n\r\nexpired";
                            let _ = stream.write_all(resp.as_bytes()).await;
                            return;
                        }
                    }
                    if let Some((start, end)) = parse_range_header(&req, data.len()) {
                        let slice = &data[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len(),
                            slice.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes()).await;
                        if start > 0 && drop_once.fetch_add(1, Ordering::SeqCst) == 0 {
                            // Truncate mid-chunk to force resume from partial offset.
                            let half = slice.len() / 2;
                            let _ = stream.write_all(&slice[..half]).await;
                            return;
                        }
                        let _ = stream.write_all(slice).await;
                    }
                });
            }
        });

        let fetch_count = Arc::new(AtomicUsize::new(0));
        let fc = fetch_count.clone();
        let fetcher: DlinkFetcher = Arc::new(move |_| {
            let n = fc.fetch_add(1, Ordering::SeqCst);
            let url = if n == 0 {
                format!("http://{addr}/v1")
            } else {
                format!("http://{addr}/v2")
            };
            Box::pin(async move { Ok(url) })
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("resumed.bin");
        let got = download_with_fetcher(
            FetchSource {
                access_token: "tok",
                fetcher,
                can_refresh: true,
            },
            DownloadRequest::quiet(&dest, None, CancelToken::never()),
            fast_tuning(),
        )
        .await
        .unwrap();
        assert_eq!(got, payload.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert_eq!(fetch_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancellation_aborts_cleanly_and_removes_part_file() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, token) = CancelSender::new();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_req(&mut stream).await;
                let hdr = "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(b"partial").await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let dlink = format!("http://{addr}/slow");
        let fetcher: DlinkFetcher = Arc::new(move |_| {
            let l = dlink.clone();
            Box::pin(async move { Ok(l) })
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("cancel.bin");

        let cancel_trigger = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_trigger.cancel();
        });

        let err = download_with_fetcher(
            FetchSource {
                access_token: "tok",
                fetcher,
                can_refresh: false,
            },
            DownloadRequest::quiet(&dest, Some(1_000_000), token),
            fast_tuning(),
        )
        .await
        .unwrap_err();
        assert!(err.is_cancelled(), "expected cancelled, got {err:?}");
        assert!(!dest.exists());
        assert!(!part_path_for(&dest).exists());
    }

    #[tokio::test]
    async fn cancellation_aborts_stalled_initial_dlink_lookup() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _keep_open = stream;
                    std::future::pending::<()>().await;
                });
            }
        });

        let base = format!("http://{addr}");
        let fetcher: DlinkFetcher = Arc::new(move |cancel_tok| {
            let base = base.clone();
            Box::pin(async move {
                get_download_dlink_with_base("tok", "123", &base, cancel_tok).await
            })
        });

        let (tx, token) = CancelSender::new();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            tx.cancel();
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("stalled-dlink.bin");
        let err = tokio::time::timeout(
            Duration::from_secs(1),
            download_with_fetcher(
                FetchSource {
                    access_token: "tok",
                    fetcher,
                    can_refresh: true,
                },
                DownloadRequest::quiet(&dest, None, token),
                fast_tuning(),
            ),
        )
        .await
        .expect("cancelling initial dlink lookup should abort immediately")
        .unwrap_err();
        assert!(err.is_cancelled(), "expected cancelled, got {err:?}");
        assert!(!dest.exists());
    }

    #[tokio::test]
    async fn cancellation_aborts_stalled_dlink_refresh_on_403() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = read_req(&mut stream).await;
                    let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 7\r\nConnection: close\r\n\r\nexpired";
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = calls.clone();
        let initial_url = format!("http://{addr}/v1");
        let fetcher: DlinkFetcher = Arc::new(move |_| {
            let n = calls_ref.fetch_add(1, Ordering::SeqCst);
            let url = initial_url.clone();
            Box::pin(async move {
                if n == 0 {
                    Ok(url)
                } else {
                    std::future::pending::<()>().await;
                    unreachable!()
                }
            })
        });

        let (tx, token) = CancelSender::new();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            tx.cancel();
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("stalled-refresh.bin");
        let err = tokio::time::timeout(
            Duration::from_secs(1),
            download_with_fetcher(
                FetchSource {
                    access_token: "tok",
                    fetcher,
                    can_refresh: true,
                },
                DownloadRequest::quiet(&dest, None, token),
                fast_tuning(),
            ),
        )
        .await
        .expect("cancelling stalled dlink refresh should abort immediately")
        .unwrap_err();
        assert!(err.is_cancelled(), "expected cancelled, got {err:?}");
        assert!(!dest.exists());
        assert!(!part_path_for(&dest).exists());
    }
}
