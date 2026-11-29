use super::types::{BaiduError, FileManagerResponse};

const FILEMANAGER_URL: &str = "https://pan.baidu.com/rest/2.0/xpan/file";

/// Delete a file from Baidu Netdisk by path. The remote caller (biblio's
/// `file_delete` command) invokes this after removing the local row, so
/// failure here surfaces to the UI as "file still exists remotely" but
/// the local row is already gone.
pub async fn delete_file(access_token: &str, remote_path: &str) -> Result<(), BaiduError> {
    delete_by_path(access_token, remote_path, true).await
}

pub(crate) async fn delete_existing_file(access_token: &str, remote_path: &str) -> Result<(), BaiduError> {
    delete_by_path(access_token, remote_path, false).await
}

async fn delete_by_path(access_token: &str, remote_path: &str, allow_missing: bool) -> Result<(), BaiduError> {
    let filelist =
        serde_json::to_string(&[remote_path]).map_err(|e| BaiduError(format!("{e}")))?;

    let url = format!(
        "{FILEMANAGER_URL}?method=filemanager&opera=delete&access_token={access_token}"
    );

    let resp: FileManagerResponse = super::http_client()?
        .post(&url)
        .form(&[("async", "0"), ("filelist", &filelist)])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    // errno 0 = deleted. errno -9 = file didn't exist (treat as success —
    // we're aiming for the post-state).
    if resp.errno != 0 && !(allow_missing && resp.errno == -9) {
        return Err(BaiduError(format!(
            "Baidu delete failed: errno {}",
            resp.errno
        )));
    }
    Ok(())
}


pub(crate) async fn disposal_account(access_token: &str) -> Result<String, BaiduError> {
    #[derive(serde::Deserialize)]
    struct Account {
        errno: i32,
        uk: Option<u64>,
    }
    let url = reqwest::Url::parse_with_params(
        "https://pan.baidu.com/rest/2.0/xpan/nas", [("method", "uinfo"), ("access_token", access_token)],
    ).map_err(|_| BaiduError("Invalid Baidu account request URL".into()))?;
    let account: Account = super::http_client()?.get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send().await?.error_for_status()?.json().await?;
    match account {
        Account { errno: 0, uk: Some(uk) } if uk != 0 => Ok(uk.to_string()),
        _ => Err(BaiduError("Could not verify the Baidu account identity".into())),
    }
}

pub(crate) async fn matches_disposal_object(
    access_token: &str, path: &str, fs_id: &str, md5: &str,
) -> Result<bool, BaiduError> {
    #[derive(serde::Deserialize)]
    struct Information {
        errno: i32,
        #[serde(default)]
        list: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        fs_id: u64,
        path: String,
        md5: String,
    }
    let id: u64 = fs_id.parse().map_err(|_| BaiduError("Invalid stored remote object ID".into()))?;
    let ids = format!("[{id}]");
    let url = reqwest::Url::parse_with_params(
        "https://pan.baidu.com/rest/2.0/xpan/multimedia", [("method", "filemetas"), ("access_token", access_token), ("fsids", &ids)],
    ).map_err(|_| BaiduError("Invalid Baidu object request URL".into()))?;
    let reply: Information = super::http_client()?.get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send().await?.error_for_status()?.json().await?;
    if reply.errno != 0 {
        return Err(BaiduError(format!("Could not verify remote object: errno {}", reply.errno)));
    }
    Ok(reply.list.iter().any(|entry| entry.fs_id == id && entry.path == path && entry.md5 == md5))
}
