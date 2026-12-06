//! v0.10.0's `translateError` (`src/lib/tauri.ts`): the user-facing text of
//! the coded errors the core returns.

const MESSAGES: &[(&str, &str)] = &[
    (
        "STORAGE_PATH_NOT_CONFIGURED",
        "Please configure a storage folder in settings first.",
    ),
    (
        "STORAGE_PATH_CHANGE_BLOCKED",
        "Cannot change storage path while files are stored. Remove all files first.",
    ),
    (
        "STORAGE_PATH_NOT_FOUND",
        "The selected folder does not exist.",
    ),
    (
        "STORAGE_PATH_NOT_WRITABLE",
        "Cannot write to the selected folder. Please choose another location.",
    ),
    (
        "STORAGE_PATH_SYSTEM_DIRECTORY",
        "Cannot use a system directory. Please choose another location.",
    ),
    (
        "SOURCE_FILE_NOT_FOUND",
        "The source file could not be found.",
    ),
    (
        "FILE_ALREADY_IN_STORAGE",
        "This file is already in the managed storage.",
    ),
    (
        "FILE_NOT_IN_STORAGE",
        "This file is not in managed storage.",
    ),
    ("FILE_NOT_FOUND", "The file was not found."),
    (
        "CATEGORY_HAS_FILES",
        "Cannot delete category with files. Move or delete files first.",
    ),
    ("CATEGORY_NOT_FOUND", "The selected category was not found."),
    (
        "CATEGORY_FOLDER_NOT_SET",
        "The category folder is not configured.",
    ),
    (
        "CANNOT_DELETE_DEFAULT",
        "Cannot delete the default category.",
    ),
    (
        "PERMISSION_DENIED",
        "Permission denied. Please check folder permissions.",
    ),
    ("FILE_LOCKED", "File is in use by another application."),
    (
        "DISK_FULL",
        "Not enough disk space to complete the operation.",
    ),
    (
        "NO_ACTIVE_PROMPT",
        "No active prompt configured — set one in /prompts.",
    ),
    (
        "REMOTE_NOT_AUTHENTICATED",
        "Baidu Pan not configured. Please sign in via Settings > Storage.",
    ),
    (
        "ACCESS_TOKEN_EXPIRED",
        "Baidu Pan token expired. Re-authenticate in Settings > Storage.",
    ),
    (
        "BAIDU_QUOTA_EXCEEDED",
        "Not enough Baidu Pan storage space.",
    ),
];

fn lookup(code: &str) -> Option<&'static str> {
    MESSAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, message)| *message)
}

/// The message for `error`: a known code, a known code before a `:`
/// (`NO_ACTIVE_PROMPT: name.txt`), or `error` itself.
pub fn translate_error(error: &str) -> String {
    if let Some(message) = lookup(error) {
        return message.to_owned();
    }
    if let Some((prefix, detail)) = error.split_once(':') {
        let prefix = prefix.trim();
        let detail = detail.trim();
        if prefix == "BAIDU_QUOTA_EXCEEDED" && !detail.is_empty() {
            return format!("Not enough Baidu Pan storage space ({detail}).");
        }
        return lookup(prefix).map_or_else(|| error.to_owned(), str::to_owned);
    }
    error.to_owned()
}

#[cfg(test)]
mod tests {
    use super::translate_error;

    #[test]
    fn translates_codes_and_prefixed_codes() {
        assert_eq!(
            translate_error("STORAGE_PATH_NOT_FOUND"),
            "The selected folder does not exist."
        );
        assert_eq!(
            translate_error("NO_ACTIVE_PROMPT: a.txt"),
            "No active prompt configured — set one in /prompts."
        );
        assert_eq!(translate_error("boom"), "boom");
        assert_eq!(translate_error(""), "");
        assert_eq!(translate_error(":x"), ":x");
        assert_eq!(
            translate_error("BAIDU_QUOTA_EXCEEDED"),
            "Not enough Baidu Pan storage space."
        );
        assert_eq!(
            translate_error("BAIDU_QUOTA_EXCEEDED: need 100 bytes, 50 bytes free"),
            "Not enough Baidu Pan storage space (need 100 bytes, 50 bytes free)."
        );
    }
}
