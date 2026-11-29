use async_trait::async_trait;

use crate::pipeline::archive::{guess_image_mime, read_entry_bytes};
use crate::pipeline::{Cover, FileContext, NodeError, Phase2Node, PipelineEnv};

/// Check the ranked images against the vision model. Keep the Phase-1
/// cover, or the first readable candidate, if the optional step fails.
pub struct LlmVisionCoverCheckNode;

#[async_trait]
impl Phase2Node for LlmVisionCoverCheckNode {
    fn name(&self) -> &'static str {
        "LlmVisionCoverCheck"
    }

    fn step(&self) -> &'static str {
        "cover_pick"
    }

    fn applies(&self, ctx: &FileContext, env: &PipelineEnv) -> bool {
        env.llm_config.enabled
            && env.enabled_steps.contains("cover_pick")
            && !ctx.cover_candidates.is_empty()
    }

    async fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError> {
        env.emit_progress(ctx, ctx.processed_ordinal, "checking_cover_vision");
        let mut read_failure = None;
        for candidate in &ctx.cover_candidates {
            let Some(entry) = ctx
                .archive_entries
                .iter()
                .find(|entry| &entry.basename == candidate)
            else {
                continue;
            };
            let bytes = match read_entry_bytes(ctx, entry.archive_index) {
                Ok(bytes) => bytes,
                Err(error) => {
                    read_failure.get_or_insert(error);
                    continue;
                }
            };
            let cover = Cover {
                data: bytes,
                mime_type: guess_image_mime(&entry.basename),
            };

            match crate::commands::llm::check_is_cover(
                &env.llm_config,
                &cover.data,
                &cover.mime_type,
            )
            .await
            {
                Ok(true) => {
                    ctx.cover = Some(cover);
                    break;
                }
                Ok(false) => {
                    ctx.cover.get_or_insert(cover);
                }
                Err(error) => {
                    // The earlier import API picked the ranked candidate
                    // immediately when the vision endpoint failed.
                    ctx.cover = Some(cover);
                    return Err(NodeError(error));
                }
            }
        }
        read_failure.map_or(Ok(()), |error| Err(NodeError(error)))
    }
}
