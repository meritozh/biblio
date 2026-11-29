use super::*;
pub(super) fn get_unique_destination(dest: &std::path::Path) -> PathBuf {
    destination_candidates(dest.to_path_buf())
        .find(|path| !path.exists())
        .expect("an available destination name")
}

pub(super) fn destination_candidates(dest: PathBuf) -> impl Iterator<Item = PathBuf> {
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("file").to_owned();
    let extension = dest.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let parent = dest.parent().unwrap_or(std::path::Path::new(".")).to_owned();
    std::iter::once(dest).chain((1..=u64::MAX).map(move |n| parent.join(format!("{stem} ({n}){extension}"))))
}

/// Build a clean filename from metadata: "<display_name> <progress> <authors>.ext"
pub fn build_novel_filename(
    display_name: &str,
    progress: Option<&str>,
    author_names: &[String],
    ext_with_dot: &str,
) -> String {
    let mut parts: Vec<String> = vec![display_name.to_string()];
    if let Some(p) = progress {
        if !p.is_empty() {
            parts.push(p.to_string());
        }
    }
    if !author_names.is_empty() {
        parts.push(author_names.join(", "));
    }
    format!("{}{}", parts.join(" "), ext_with_dot)
}

/// Remove filesystem-invalid characters from a filename
pub fn sanitize_filename(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect()
}

/// Move a file, handling cross-drive moves
/// Returns the final destination path
pub(super) fn move_file(
    source: &std::path::Path,
    dest: &std::path::Path,
) -> Result<PathBuf, String> {
    let final_dest = get_unique_destination(dest);

    // Try rename first (fast, same filesystem)
    if fs::rename(source, &final_dest).is_ok() {
        return Ok(final_dest);
    }

    // Fall back to copy + delete (cross-drive)
    fs::copy(source, &final_dest).map_err(|e| {
        // Map common filesystem errors to user-friendly codes
        let err_str = e.to_string().to_lowercase();
        if err_str.contains("permission denied") {
            "PERMISSION_DENIED".to_string()
        } else if err_str.contains("disk full") || err_str.contains("no space") {
            "DISK_FULL".to_string()
        } else if err_str.contains("being used") || err_str.contains("locked") {
            "FILE_LOCKED".to_string()
        } else {
            format!("Failed to copy file: {}", e)
        }
    })?;

    fs::remove_file(source).map_err(|e| format!("Failed to remove original: {}", e))?;

    Ok(final_dest)
}
