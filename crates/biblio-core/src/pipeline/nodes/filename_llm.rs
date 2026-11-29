use async_trait::async_trait;

use super::content_sample::is_novel_file;
use crate::pipeline::{FileContext, InputVariant, NodeError, Phase2Node, PipelineEnv};

/// Which input shape this node is responsible for. Drives the
/// `applies()` gate so a single comic pipeline can carry both an
/// archive- and a folder-flavored filename node, with exactly one
/// firing per file. The other is recorded as `Skipped` by the runner.
#[derive(Debug, Clone, Copy)]
enum FilenameSource {
    /// Plain text files (.txt). `applies` falls back to `is_novel_file`
    /// as a final sanity check on top of the dispatcher's extension filter.
    Text,
    /// Comic archives (.zip / .cbz / .rar / .cbr).
    Archive,
    /// Image-folder imports — directories of loose images that the
    /// commit step zips into a `.zip`. Uses a dedicated prompt step
    /// (`filename_folder` under the comic schema) that returns no
    /// `authors` (folder name is the work title; author candidates
    /// come from the picked-root LLM cleanup).
    Folder,
    /// Galgame imports — either an archive (.zip / .7z / .rar) or an
    /// installed folder. Cleans the name into `ctx.display_name` so the
    /// frontend can seed a VNDB search; authors come from VNDB (the
    /// confirmed developer), not the filename.
    Galgame,
}

/// LLM Call 1: extract display_name / authors / progress from the filename.
/// The pipeline step is fixed at construction time so the dispatcher
/// decides which prompt step to use, not the runtime MIME check. The
/// prompt slug comes from `env.schema_slug` (the category's actual
/// schema) with `env.schema_template` as fallback, so a custom schema
/// inherits its template's prompts until the user writes their own.
///
/// The actual network call is gated by `LLM_REQUEST_TIMEOUT` inside
/// `extract_filename_metadata`.
pub struct FilenameLlmNode {
    step: &'static str,
    source: FilenameSource,
}

impl FilenameLlmNode {
    pub fn text() -> Self {
        Self {
            step: "filename",
            source: FilenameSource::Text,
        }
    }
    pub fn archive() -> Self {
        Self {
            step: "filename",
            source: FilenameSource::Archive,
        }
    }
    pub fn folder() -> Self {
        Self {
            step: "filename_folder",
            source: FilenameSource::Folder,
        }
    }
    pub fn galgame() -> Self {
        Self {
            step: "filename",
            source: FilenameSource::Galgame,
        }
    }
}

#[async_trait]
impl Phase2Node for FilenameLlmNode {
    fn name(&self) -> &'static str {
        "FilenameLlm"
    }

    fn step(&self) -> &'static str {
        self.step
    }

    fn variant(&self, ctx: &FileContext) -> InputVariant {
        match self.source {
            FilenameSource::Text => InputVariant::Text,
            FilenameSource::Archive => InputVariant::Archive,
            FilenameSource::Folder => InputVariant::Folder,
            FilenameSource::Galgame => ctx.input_variant(),
        }
    }

    fn applies(&self, ctx: &FileContext, env: &PipelineEnv) -> bool {
        if !env.llm_config.enabled {
            return false;
        }
        // The schema editor's step toggle: a schema without this
        // filename step skips LLM name extraction entirely.
        if !env.enabled_steps.contains(self.step) {
            return false;
        }
        let is_dir = ctx.is_directory();
        match self.source {
            FilenameSource::Text => {
                if is_dir {
                    return false;
                }
                is_novel_file(&ctx.file_path.to_string_lossy())
            }
            // Archive variant only fires for real archive files; the
            // comic pipeline also carries the Folder variant, which
            // catches directory inputs.
            FilenameSource::Archive => !is_dir,
            // Folder variant only fires for directory inputs.
            FilenameSource::Folder => is_dir,
            // Galgame inputs can be either an archive or an installed
            // folder; the galgame pipeline carries only this one filename
            // node, so it handles both shapes.
            FilenameSource::Galgame => true,
        }
    }

    async fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError> {
        env.emit_progress(ctx, ctx.processed_ordinal, "extracting_name");

        let meta = crate::commands::llm::extract_filename_metadata(
            &env.llm_config,
            &env.pool,
            &ctx.file_name,
            &env.schema_slug,
            &env.schema_template,
            self.step,
        )
        .await
        .map_err(|e| {
            // Keep the log path identical to the old monolith so ops-style
            // grepping for "LLM filename extraction failed" still works.
            eprintln!(
                "LLM filename extraction failed for {}: {}",
                ctx.file_name, e
            );
            NodeError(e)
        })?;

        if let Some(name) = meta.display_name {
            if !name.is_empty() {
                ctx.display_name = Some(name);
            }
        }
        if let Some(p) = meta.progress {
            if !p.is_empty() {
                ctx.progress = Some(p);
            }
        }
        for author in meta.authors {
            if !ctx.suggested_author_names.contains(&author) {
                ctx.suggested_author_names.push(author);
            }
        }

        Ok(())
    }
}
