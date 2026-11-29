use crate::pipeline::archive::{ArchiveImageEntry, list_image_entries};
use crate::pipeline::{ArchiveEntry, FileContext, NodeError, Phase1Node, PipelineEnv};

/// Enumerate image entries inside a comic archive (ZIP/CBZ or RAR/CBR)
/// without extracting them. Captures `(basename, archive_index)` so the
/// Phase-2 vision check can pull only the candidate images it actually
/// needs by re-opening the same scanned source.
pub struct ArchiveListImagesNode;

impl Phase1Node for ArchiveListImagesNode {
    fn name(&self) -> &'static str {
        "ArchiveListImages"
    }

    fn required(&self) -> bool {
        true
    }

    fn run(&self, ctx: &mut FileContext, _env: &PipelineEnv) -> Result<(), NodeError> {
        let listed = list_image_entries(ctx).map_err(NodeError)?;
        ctx.archive_entries = listed
            .into_iter()
            .map(
                |ArchiveImageEntry {
                     basename,
                     archive_index,
                 }| ArchiveEntry {
                    basename,
                    archive_index,
                },
            )
            .collect();
        Ok(())
    }
}
