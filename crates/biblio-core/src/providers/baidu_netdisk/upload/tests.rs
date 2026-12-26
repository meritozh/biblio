use super::*;
use crate::providers::baidu_netdisk::http::{CancelSender, retry_loop};
use std::io::Write;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SLICE_4MB: usize = 4 * 1024 * 1024;

#[derive(Debug, PartialEq)]
struct TestErr {
    transient: bool,
}
impl std::fmt::Display for TestErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TestErr(transient={})", self.transient)
    }
}

#[tokio::test]
async fn retry_loop_recovers_from_transient_then_succeeds() {
    let calls = AtomicUsize::new(0);
    let result: Result<u32, TestErr> = retry_loop(
        "test",
        Duration::ZERO,
        |e: &TestErr| e.transient,
        |e| e,
        || {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if n < 3 {
                    Err(TestErr { transient: true })
                } else {
                    Ok(42)
                }
            }
        },
    )
    .await;
    assert_eq!(result, Ok(42));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn retry_loop_gives_up_after_max_attempts() {
    let calls = AtomicUsize::new(0);
    let result: Result<u32, TestErr> = retry_loop(
        "test",
        Duration::ZERO,
        |e: &TestErr| e.transient,
        |e| e,
        || {
            calls.fetch_add(1, Ordering::SeqCst);
            async move { Err::<u32, _>(TestErr { transient: true }) }
        },
    )
    .await;
    assert_eq!(result, Err(TestErr { transient: true }));
    assert_eq!(calls.load(Ordering::SeqCst), super::super::http::MAX_ATTEMPTS);
}

#[tokio::test]
async fn retry_loop_does_not_retry_permanent_error() {
    let calls = AtomicUsize::new(0);
    let result: Result<u32, TestErr> = retry_loop(
        "test",
        Duration::ZERO,
        |e: &TestErr| e.transient,
        |e| e,
        || {
            calls.fetch_add(1, Ordering::SeqCst);
            async move { Err::<u32, _>(TestErr { transient: false }) }
        },
    )
    .await;
    assert_eq!(result, Err(TestErr { transient: false }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn upload_slice_size_is_32mb_and_keeps_block_list_under_cap() {
    const GB: u64 = 1024 * 1024 * 1024;
    assert_eq!(SLICE_SIZE, 32 * 1024 * 1024);
    assert_eq!((8 * GB).div_ceil(SLICE_SIZE as u64), 256);
    assert!((20 * GB).div_ceil(SLICE_SIZE as u64) <= 2048);
}

#[test]
fn needed_indices_empty_block_list_means_nothing_to_upload() {
    assert_eq!(needed_indices(&[], 10), Vec::<usize>::new());
}

#[test]
fn needed_indices_fresh_precreate_returns_all() {
    assert_eq!(needed_indices(&[0, 1, 2, 3], 4), vec![0, 1, 2, 3]);
}

#[test]
fn needed_indices_resume_returns_only_remaining_subset() {
    assert_eq!(needed_indices(&[1, 3], 5), vec![1, 3]);
}

#[test]
fn needed_indices_sorts_dedups_and_drops_out_of_range() {
    assert_eq!(needed_indices(&[3, 1, 1, 9, 3], 5), vec![1, 3]);
}

#[test]
fn hash_empty_file_returns_empty_block_md5() {
    let tmp = tempfile_with_contents(&[]);
    let (hashes, size) = hash_file_in_slices_with_progress(&tmp, SLICE_4MB, |_, _| {}).unwrap();
    assert_eq!(size, 0);
    assert_eq!(hashes, vec!["d41d8cd98f00b204e9800998ecf8427e".to_string()]);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn hash_small_file_single_block() {
    let tmp = tempfile_with_contents(b"hello world");
    let (hashes, size) = hash_file_in_slices_with_progress(&tmp, SLICE_4MB, |_, _| {}).unwrap();
    assert_eq!(size, 11);
    assert_eq!(hashes.len(), 1);
    assert_eq!(hashes[0], "5eb63bbbe01eeed093cb22bb8f5acdc3");
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn hash_multi_block_file_produces_per_slice_md5s() {
    let data: Vec<u8> = (0..10 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let tmp = tempfile_with_contents(&data);
    let (hashes, size) = hash_file_in_slices_with_progress(&tmp, SLICE_4MB, |_, _| {}).unwrap();
    assert_eq!(size, data.len() as i64);
    assert_eq!(hashes.len(), 3);
    for h in &hashes {
        assert_eq!(h.len(), 32);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn normalize_upload_host_upgrades_baidu_and_keeps_loopback() {
    assert_eq!(
        normalize_upload_host("http://c2.pcs.baidu.com/"),
        Some("https://c2.pcs.baidu.com".into())
    );
    assert_eq!(
        normalize_upload_host("c3.pcs.baidu.com"),
        Some("https://c3.pcs.baidu.com".into())
    );
    assert_eq!(
        normalize_upload_host("http://127.0.0.1:9000/"),
        Some("http://127.0.0.1:9000".into())
    );
}

async fn read_full_http_req(stream: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(end) = text.find("\r\n\r\n") {
            let len = text[..end]
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if buf.len() >= end + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
async fn prehashed_upload_uses_locateupload_host_and_reports_uploadid() {
    let edge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let edge_addr = edge_listener.local_addr().unwrap();
    let edge_hits = Arc::new(AtomicUsize::new(0));
    let edge_hits_srv = edge_hits.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = edge_listener.accept().await {
            let _req = read_full_http_req(&mut stream).await;
            edge_hits_srv.fetch_add(1, Ordering::SeqCst);
            let body = r#"{"md5":"abc"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let main_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let main_addr = main_listener.local_addr().unwrap();
    let edge_url = format!("http://{edge_addr}");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = main_listener.accept().await {
            let req = read_full_http_req(&mut stream).await;
            let first = req.lines().next().unwrap_or("");
            let body = if first.contains("method=precreate") {
                r#"{"errno":0,"uploadid":"uid-123","block_list":[0,1]}"#.to_string()
            } else if first.contains("method=locateupload") {
                format!(r#"{{"errno":0,"servers":[{{"server":"{edge_url}"}}]}}"#)
            } else if first.contains("method=create") {
                r#"{"errno":0,"fs_id":999,"md5":"fullmd5","size":10,"path":"/apps/biblio/obj"}"#
                    .to_string()
            } else {
                r#"{"errno":-1}"#.to_string()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let tmp = tempfile_with_contents(b"0123456789");
    let seen_uid = Arc::new(Mutex::new(None::<String>));
    let seen_uid_cb = seen_uid.clone();
    let base = format!("http://{main_addr}");
    let mut progress = Vec::new();
    let res = upload_file_prehashed_with_bases(
        "tok",
        PrehashedUpload {
            local_path: &tmp,
            remote_path: "/apps/biblio/obj",
            slice_size: 6,
            block_list: vec!["h0".into(), "h1".into()],
            total_size: 10,
        },
        &base,
        &base,
        CancelToken::never(),
        move |uid| {
            let seen = seen_uid_cb.clone();
            async move {
                tokio::task::yield_now().await;
                *seen.lock().unwrap() = Some(uid);
            }
        },
        |phase, done, total| progress.push((phase, done, total)),
    )
    .await
    .unwrap();

    assert_eq!(seen_uid.lock().unwrap().as_deref(), Some("uid-123"));
    assert_eq!(edge_hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        progress,
        [0, 6, 10].map(|done| (UploadPhase::Uploading, done, 10))
    );
    assert_eq!(res.fs_id, "999");
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn prehashed_upload_honors_cancellation() {
    let tmp = tempfile_with_contents(b"abc");
    let (tx, token) = CancelSender::new();
    tx.cancel();
    let err = upload_file_prehashed_with_bases(
        "tok",
        PrehashedUpload {
            local_path: &tmp,
            remote_path: "/apps/biblio/obj",
            slice_size: 1024,
            block_list: vec!["h0".into()],
            total_size: 3,
        },
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        token,
        async |_| {},
        |_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(err.is_cancelled());
    let _ = std::fs::remove_file(&tmp);
}

fn tempfile_with_contents(contents: &[u8]) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("biblio-upload-test-{}-{}", std::process::id(), id));
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(contents).unwrap();
    f.sync_all().unwrap();
    path
}
