use crate::pipeline::{ExtractedField, FileContext, NodeError, Phase1Node, PipelineEnv};

/// Detect MIME type from the first few KB of a file (via `infer`), falling
/// back to the extension when the magic bytes don't match anything known.
/// Writes to `ctx.mime` and appends a `mime_type` extracted field.
pub struct MimeDetectNode;

impl Phase1Node for MimeDetectNode {
    fn name(&self) -> &'static str {
        "MimeDetect"
    }

    fn required(&self) -> bool {
        true
    }

    /// Skip when the source is a directory — the auto-zipped image-folder
    /// import has no single file to sniff, and the comic pipeline downstream
    /// doesn't need the mime to make decisions.
    fn applies(&self, ctx: &FileContext, _env: &PipelineEnv) -> bool {
        !ctx.is_directory()
    }

    fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError> {
        // Read only the bytes `infer` actually inspects. The previous
        // `std::fs::read` slurped the whole file (multi-GB for comic
        // archives) — with 8-way Phase-1 concurrency that put enough
        // pressure on RAM to spill into macOS swap, which is why disk
        // usage grew per import and only recovered on reboot.
        use std::io::Read;
        let mut file = ctx
            .open_file()
            .map_err(|e| NodeError(format!("Failed to open file: {e}")))?;
        let mut buf = [0u8; 8192];
        let mut filled = 0usize;
        while filled < buf.len() {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(NodeError(format!("Failed to read file: {e}"))),
            }
        }
        let sample = &buf[..filled];

        let mime_type = match infer::get(sample) {
            Some(t) => t.mime_type().to_string(),
            None => ctx
                .file_path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| match ext.to_lowercase().as_str() {
                    "pdf" => "application/pdf",
                    "jpg" | "jpeg" => "image/jpeg",
                    "png" => "image/png",
                    "gif" => "image/gif",
                    "txt" => "text/plain",
                    "html" | "htm" => "text/html",
                    "epub" => "application/epub+zip",
                    _ => "application/octet-stream",
                })
                .unwrap_or("application/octet-stream")
                .to_string(),
        };

        if env.interrupt.is_some() {
            let extension = ctx
                .file_path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default();
            let supported = match extension.to_ascii_lowercase().as_str() {
                "txt" => mime_type == "text/plain",
                "cbz" | "zip" => mime_type == "application/zip",
                "cbr" | "rar" => mime_type == "application/vnd.rar",
                "7z" => mime_type == "application/x-7z-compressed",
                _ => false,
            };
            if !supported {
                return Err(NodeError(format!(
                    "Source type {mime_type} does not match .{extension}"
                )));
            }
        }
        ctx.mime = Some(mime_type.clone());
        upsert_field(&mut ctx.extracted_metadata, "mime_type", &mime_type);

        Ok(())
    }
}

pub(super) fn upsert_field(fields: &mut Vec<ExtractedField>, key: &str, value: &str) {
    if let Some(existing) = fields.iter_mut().find(|f| f.key == key) {
        existing.value = value.to_string();
    } else {
        fields.push(ExtractedField {
            key: key.to_string(),
            value: value.to_string(),
            data_type: "text".to_string(),
        });
    }
}
