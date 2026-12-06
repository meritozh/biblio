use super::http::{REQUEST_TIMEOUT, pan_api_base, with_retry};
use super::types::{BaiduError, BaiduErrorKind, FileManagerResponse};

const DELETE_BATCH_LIMIT: usize = 100;

/// Delete a single file from Baidu Netdisk by path.
#[allow(dead_code)]
pub async fn delete_file(access_token: &str, remote_path: &str) -> Result<(), BaiduError> {
    delete_files(access_token, &[remote_path.to_string()]).await
}

/// Batch-delete one or more files from Baidu Netdisk in chunks of up to 100
/// paths per `filemanager?opera=delete` request, with transient-error retries.
pub async fn delete_files(access_token: &str, remote_paths: &[String]) -> Result<(), BaiduError> {
    delete_files_with_base(access_token, remote_paths, &pan_api_base()).await
}

pub(super) async fn delete_files_with_base(
    access_token: &str,
    remote_paths: &[String],
    base: &str,
) -> Result<(), BaiduError> {
    if remote_paths.is_empty() {
        return Ok(());
    }
    let client = super::http_client()?;
    let url = format!(
        "{}/rest/2.0/xpan/file?method=filemanager&opera=delete&access_token={}",
        base.trim_end_matches('/'),
        urlencoding::encode(access_token),
    );

    for chunk in remote_paths.chunks(DELETE_BATCH_LIMIT) {
        let filelist = serde_json::to_string(chunk)
            .map_err(|e| BaiduError::new(BaiduErrorKind::Other, format!("{e}")))?;
        let resp: FileManagerResponse = with_retry("delete", || {
            client
                .post(&url)
                .timeout(REQUEST_TIMEOUT)
                .form(&[("async", "0"), ("filelist", filelist.as_str())])
        })
        .await?;

        // errno 0 = deleted. errno -9 = file didn't exist (treat as success —
        // we're aiming for the post-state).
        if resp.errno != 0 && resp.errno != -9 {
            return Err(BaiduError::from_errno("delete", resp.errno, None));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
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
    async fn empty_list_makes_no_request() {
        delete_files_with_base("tok", &[], "http://127.0.0.1:1")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn batches_over_100_paths_and_treats_minus_9_as_ok() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = calls.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _req = read_http_request(&mut stream).await;
                let n = calls_srv.fetch_add(1, Ordering::SeqCst);
                let errno = if n == 0 { 0 } else { -9 };
                let body = format!(r#"{{"errno":{errno}}}"#);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let paths: Vec<String> = (0..105).map(|i| format!("/apps/biblio/obj-{i}")).collect();
        delete_files_with_base("tok", &paths, &format!("http://{addr}"))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn maps_delete_error_semantically() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_http_request(&mut stream).await;
                let body = r#"{"errno":-6}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let err = delete_files_with_base(
            "tok",
            &["/apps/biblio/x".into()],
            &format!("http://{addr}"),
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind, BaiduErrorKind::AuthExpired);
        assert_eq!(err.to_command_error(), "ACCESS_TOKEN_EXPIRED");
    }
}
