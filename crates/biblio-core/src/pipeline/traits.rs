use async_trait::async_trait;

use super::env::PipelineEnv;
use super::types::{FileContext, InputVariant, NodeError, NodeStatus};

pub(crate) fn node_status(result: Result<(), NodeError>, required: bool) -> NodeStatus {
    match result {
        Ok(()) => NodeStatus::Ok,
        Err(e) if required => NodeStatus::Blocking(e.0),
        Err(e) => NodeStatus::Err(e.0),
    }
}

/// A Phase-1 node: synchronous, CPU/disk bound, runs on the blocking pool.
/// Phase-1 nodes must not touch the DB or the network — the `PipelineEnv`
/// is present only for access to category/tag/author maps and settings.
pub trait Phase1Node: Send + Sync {
    fn name(&self) -> &'static str;

    fn step(&self) -> &'static str {
        self.name()
    }

    fn required(&self) -> bool {
        false
    }

    fn applies(&self, _ctx: &FileContext, _env: &PipelineEnv) -> bool {
        true
    }

    fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError>;
}

/// A Phase-2 node: async, runs on the tokio runtime. DB queries and LLM
/// calls are permitted. The runner checks cancellation *between* Phase-2
/// nodes, so individual nodes don't need to.
#[async_trait]
pub trait Phase2Node: Send + Sync {
    fn name(&self) -> &'static str;

    fn step(&self) -> &'static str {
        self.name()
    }

    fn variant(&self, ctx: &FileContext) -> InputVariant {
        ctx.input_variant()
    }

    fn applies(&self, _ctx: &FileContext, _env: &PipelineEnv) -> bool {
        true
    }

    async fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError>;
}
