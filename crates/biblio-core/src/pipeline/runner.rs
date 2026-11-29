use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::commands::file::folder_import::{SourceCandidate, directory_inventory};

use super::env::PipelineEnv;
use super::traits::{Phase1Node, Phase2Node, node_status};
use super::types::{FileContext, InputVariant, NodeStatus};

/// Cap concurrent Phase-1 (disk-bound) tasks. Large imports would otherwise
/// spawn hundreds of blocking threads simultaneously — EPUB/ZIP parsing and
/// cover reads — and thrash the disk / spike memory.
const PHASE1_CONCURRENCY: usize = 8;

pub type Phase1List = Arc<[Box<dyn Phase1Node>]>;
pub type Phase2List = Arc<[Box<dyn Phase2Node>]>;

/// A composed import pipeline. Phase-1 nodes run concurrently per-file on
/// the blocking pool; Phase-2 nodes run sequentially per-file on the
/// tokio runtime. Within a file, nodes execute in the order they were
/// added.
pub struct Pipeline {
    phase1: Phase1List,
    phase2: Phase2List,
}

impl Pipeline {
    pub fn builder() -> PipelineBuilder {
        PipelineBuilder {
            phase1: Vec::new(),
            phase2: Vec::new(),
        }
    }

    /// Run every path through both phases. Phase-1 work for different files
    /// overlaps via an internal semaphore; Phase-2 work is drained
    /// sequentially through an mpsc channel so downstream event ordering
    /// matches the "current N of total" display in the frontend.
    /// Run every path through both phases. `parent_author_candidates_by_path`
    /// supplies the per-file folder-name-derived author hint (filled by
    /// `file_prepare_import` once per unique picked root). Paths missing
    /// from the map get an empty hint, matching the non-folder-pick case.
    pub async fn run_batch(
        &self,
        paths: Vec<PathBuf>,
        env: Arc<PipelineEnv>,
        mut parent_author_candidates_by_path: HashMap<PathBuf, Vec<String>>,
    ) -> Vec<FileContext> {
        let inputs = paths
            .into_iter()
            .map(|path| {
                let authors = parent_author_candidates_by_path
                    .remove(&path)
                    .unwrap_or_default();
                (path, authors, None)
            })
            .collect();
        self.run_inputs(inputs, env).await
    }

    pub async fn run_source(
        &self,
        source: SourceCandidate,
        authors: Vec<String>,
        env: Arc<PipelineEnv>,
    ) -> Option<FileContext> {
        self.run_inputs(vec![(source.path().to_owned(), authors, Some(source))], env)
            .await
            .pop()
    }

    async fn run_inputs(
        &self,
        inputs: Vec<(PathBuf, Vec<String>, Option<SourceCandidate>)>,
        env: Arc<PipelineEnv>,
    ) -> Vec<FileContext> {
        let total = inputs.len();
        if total == 0 {
            return Vec::new();
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel::<FileContext>(total);
        let sem = Arc::new(tokio::sync::Semaphore::new(PHASE1_CONCURRENCY));

        let phase1 = Arc::clone(&self.phase1);
        let dispatch_env = Arc::clone(&env);

        tokio::spawn(async move {
            for (idx, (path, authors, source)) in inputs.into_iter().enumerate() {
                if dispatch_env.cancelled() {
                    break;
                }
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                if dispatch_env.cancelled() {
                    break;
                }
                let tx = tx.clone();
                let phase1 = Arc::clone(&phase1);
                let env = Arc::clone(&dispatch_env);

                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if env.cancelled() {
                        return;
                    }

                    let mut ctx = FileContext::new(path, idx, total, authors);
                    env.emit_progress(&ctx, idx + 1, "gathering_signals");
                    ctx.source = match source {
                        Some(source) => Some(source),
                        None if ctx.is_directory() => match directory_inventory(&ctx.file_path) {
                            Ok(source) => Some(source),
                            Err(error) => {
                                ctx.record(
                                    "Source",
                                    "source",
                                    InputVariant::Folder,
                                    NodeStatus::Blocking(error),
                                );
                                let _ = tx.blocking_send(ctx);
                                return;
                            }
                        },
                        None => None,
                    };
                    let variant = ctx.input_variant();
                    if let Some(source) = &ctx.source
                        && source.directory().is_some()
                        && let Err(error) = source.check_directory()
                    {
                        ctx.record(
                            "Source",
                            "source",
                            variant,
                            NodeStatus::Blocking(error.to_string()),
                        );
                        let _ = tx.blocking_send(ctx);
                        return;
                    }

                    for node in phase1.iter() {
                        if env.cancelled() {
                            return;
                        }
                        let status = if node.applies(&ctx, &env) {
                            node_status(node.run(&mut ctx, &env), node.required())
                        } else {
                            NodeStatus::Skipped
                        };
                        let blocking = matches!(status, NodeStatus::Blocking(_));
                        ctx.record(node.name(), node.step(), variant, status);
                        if blocking && env.interrupt.is_some() {
                            break;
                        }
                    }

                    let _ = tx.blocking_send(ctx);
                });
            }
            // tx drops here; Phase-2 drains and the while-let exits.
        });

        let mut results: Vec<FileContext> = Vec::new();
        while let Some(mut ctx) = rx.recv().await {
            if env.cancelled() {
                if env.interrupt.is_some() {
                    // Scoped analyses own the source until every blocking reader exits.
                    while rx.recv().await.is_some() {}
                }
                break;
            }
            ctx.processed_ordinal = results.len() + 1;

            let blocking = ctx
                .outcomes
                .iter()
                .any(|outcome| matches!(outcome.status, NodeStatus::Blocking(_)));
            if !blocking || env.interrupt.is_none() {
                for node in self.phase2.iter() {
                    if env.cancelled() {
                        break;
                    }
                    let variant = node.variant(&ctx);
                    let status = if !node.applies(&ctx, &env) {
                        NodeStatus::Skipped
                    } else {
                        let run = node.run(&mut ctx, &env);
                        let outcome = match &env.interrupt {
                            Some(token) => tokio::select! {
                                biased;
                                _ = token.cancelled() => break,
                                result = run => result,
                            },
                            None => run.await,
                        };
                        node_status(outcome, false)
                    };
                    ctx.record(node.name(), node.step(), variant, status);
                }
            }

            results.push(ctx);
        }

        // Diagnostic — reports abnormal exits (e.g. user-triggered cancel).
        // The old monolithic handler used the same line; keep it to avoid
        // breaking any log-watching in dev.
        eprintln!(
            "pipeline run_batch finished — {} of {} files processed, cancelled={}",
            results.len(),
            total,
            env.cancelled()
        );

        results
    }
}

pub struct PipelineBuilder {
    phase1: Vec<Box<dyn Phase1Node>>,
    phase2: Vec<Box<dyn Phase2Node>>,
}

impl PipelineBuilder {
    pub fn add_phase1<N: Phase1Node + 'static>(mut self, node: N) -> Self {
        self.phase1.push(Box::new(node));
        self
    }

    pub fn add_phase2<N: Phase2Node + 'static>(mut self, node: N) -> Self {
        self.phase2.push(Box::new(node));
        self
    }

    pub fn build(self) -> Pipeline {
        Pipeline {
            phase1: self.phase1.into(),
            phase2: self.phase2.into(),
        }
    }
}
