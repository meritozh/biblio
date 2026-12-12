use async_trait::async_trait;

use super::content_sample::is_novel_file;
use crate::pipeline::runner::emit_progress;
use crate::pipeline::{FileContext, NodeError, Phase2Node, PipelineEnv};

/// LLM Call 2: tag the novel from content samples.
/// Runs only when the filename LLM applies *and* the user has opted in
/// via `settings.analyze_content` *and* a content sample is available.
/// The request timeout lives inside `extract_content_metadata`.
pub struct ContentLlmNode;

#[async_trait]
impl Phase2Node for ContentLlmNode {
    fn name(&self) -> &'static str {
        "ContentLlm"
    }

    fn applies(&self, ctx: &FileContext, env: &PipelineEnv) -> bool {
        if !env.llm_config.enabled {
            return false;
        }
        if !env.llm_config.analyze_content {
            return false;
        }
        if ctx.content_sample.is_none() {
            return false;
        }
        is_novel_file(&ctx.file_path.to_string_lossy())
    }

    async fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError> {
        let Some(sample) = ctx.content_sample.clone() else {
            return Ok(());
        };

        emit_progress(
            &env.app,
            ctx.processed_ordinal,
            ctx.total,
            &ctx.event_key(),
            "analyzing_content",
        );

        let meta = crate::commands::llm::extract_content_metadata(
            &env.llm_config,
            &env.pool,
            &sample,
            ctx.display_name.as_deref(),
            &env.tag_names,
            env.category.slug,
        )
        .await
        .map_err(|e| {
            eprintln!("LLM content analysis failed for {}: {}", ctx.file_name, e);
            NodeError(e)
        })?;

        for tag in meta.tags {
            if let Some(&id) = env.tag_map.get(&tag.to_lowercase()) {
                if !ctx.tag_ids.contains(&id) {
                    ctx.tag_ids.push(id);
                }
            } else if !ctx.suggested_tags.contains(&tag) {
                ctx.suggested_tags.push(tag);
            }
        }

        Ok(())
    }
}
