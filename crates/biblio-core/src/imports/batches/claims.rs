use super::*;
use crate::commands::file::folder_import::{
    FileIdentity, ImportMode, ScanSkipReason, scan_for_target, source_footprint,
};

pub(super) struct Gesture {
    pub(super) batch: BatchId,
    pub(super) target: EntryTarget,
    pub(super) stage: GestureStage,
}

pub(super) enum GestureStage {
    Validating { inputs: usize, footprint: Footprint },
    Scanned(Vec<SourceCandidate>),
}

impl Gesture {
    pub(super) fn pending_sources(&self) -> usize {
        match &self.stage {
            GestureStage::Validating { inputs, .. } => *inputs,
            GestureStage::Scanned(sources) => sources.len(),
        }
    }
}

pub(super) enum Footprint {
    Unknown,
    Roots {
        roots: Vec<SelectedRoot>,
        copy: bool,
    },
    Candidates(Vec<SourceCandidate>),
}

#[derive(Clone)]
pub(super) struct SelectedRoot {
    entry_path: PathBuf,
    path: PathBuf,
    identity: FileIdentity,
    directory: bool,
}

impl Footprint {
    fn might_intersect(&self, source: &SourceCandidate) -> bool {
        match self {
            Self::Unknown => true,
            Self::Candidates(candidates) => candidates
                .iter()
                .any(|other| sources_intersect(source, other)),
            Self::Roots { roots, copy } => roots.iter().any(|root| {
                // An expanding Copy directory might introduce files
                // through links. A Move directory can have hard-link
                // members even when its path is outside the selection.
                if root.directory {
                    return *copy
                        || source.may_alias()
                        || source.directory().is_some()
                        || source.entry_path().starts_with(&root.path)
                        || source.read_path().starts_with(&root.path);
                }
                source.identity() == root.identity
                    || source.entry_path() == root.entry_path
                    || source.read_path() == root.path
                    || source.directory().is_some_and(|members| {
                        root.path.starts_with(source.read_path())
                            || root.entry_path.starts_with(source.read_path())
                            || members
                                .members()
                                .iter()
                                .any(|member| member.identity == root.identity)
                    })
            }),
        }
    }
}

fn sources_intersect(a: &SourceCandidate, b: &SourceCandidate) -> bool {
    if a.identity() == b.identity() || a.entry_path() == b.entry_path() {
        return true;
    }
    for (ancestor, child) in [(a, b), (b, a)] {
        if let Some(directory) = ancestor.directory() {
            if child.entry_path().starts_with(ancestor.read_path())
                || child.read_path().starts_with(ancestor.read_path())
                || directory
                    .members()
                    .iter()
                    .any(|member| member.identity == child.identity())
            {
                return true;
            }
        }
    }
    match (a.directory(), b.directory()) {
        (Some(a), Some(b)) => {
            let identities: std::collections::HashSet<_> =
                a.members().iter().map(|m| m.identity).collect();
            b.members().iter().any(|m| identities.contains(&m.identity))
        }
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct ClaimIndex {
    identities: HashMap<FileIdentity, BatchId>,
    paths: BTreeMap<PathBuf, BatchId>,
    directories: HashMap<PathBuf, BatchId>,
}

impl ClaimIndex {
    fn identities(source: &SourceCandidate) -> impl Iterator<Item = FileIdentity> + '_ {
        std::iter::once(source.identity()).chain(
            source
                .directory()
                .into_iter()
                .flat_map(|directory| directory.members().iter().map(|m| m.identity)),
        )
    }

    pub(super) fn owner(&self, source: &SourceCandidate) -> Option<BatchId> {
        for path in [source.entry_path(), source.read_path()] {
            if let Some(owner) = self.paths.get(path).or_else(|| {
                path.ancestors()
                    .skip(1)
                    .find_map(|p| self.directories.get(p))
            }) {
                return Some(*owner);
            }
            if source.directory().is_some() {
                if let Some((_, owner)) = self
                    .paths
                    .range(path.to_path_buf()..)
                    .next()
                    .filter(|(p, _)| p.starts_with(path))
                {
                    return Some(*owner);
                }
            }
        }
        Self::identities(source).find_map(|identity| self.identities.get(&identity).copied())
    }

    pub(super) fn update(&mut self, source: &SourceCandidate, owner: Option<BatchId>) {
        fn update<K: Eq + std::hash::Hash>(
            map: &mut HashMap<K, BatchId>,
            key: K,
            owner: Option<BatchId>,
        ) {
            match owner {
                Some(owner) => {
                    map.insert(key, owner);
                }
                None => {
                    map.remove(&key);
                }
            }
        }
        for identity in Self::identities(source) {
            update(&mut self.identities, identity, owner);
        }
        for path in [source.read_path(), source.entry_path()] {
            match owner {
                Some(owner) => {
                    self.paths.insert(path.into(), owner);
                }
                None => {
                    self.paths.remove(path);
                }
            }
            if source.directory().is_some() {
                update(&mut self.directories, path.into(), owner);
            }
        }
    }
}

impl State {
    pub(super) fn arbitrate(&mut self, changes: &mut Changes) {
        let mut blockers = Vec::new();
        let mut settled = Vec::new();
        for (id, mut gesture) in std::mem::take(&mut self.gestures) {
            let GestureStage::Scanned(sources) = gesture.stage else {
                if let GestureStage::Validating { ref footprint, .. } = gesture.stage {
                    blockers.push(match footprint {
                        Footprint::Unknown => Footprint::Unknown,
                        Footprint::Roots { roots, copy } => Footprint::Roots {
                            roots: roots.clone(),
                            copy: *copy,
                        },
                        Footprint::Candidates(sources) => Footprint::Candidates(sources.clone()),
                    });
                }
                self.gestures.insert(id, gesture);
                continue;
            };
            let batch = gesture.batch;
            let mut waiting = Vec::new();
            let authors = crate::commands::processing::scanned_parent_authors(
                &sources,
                &gesture.target.rules,
            );
            for source in sources {
                if blockers
                    .iter()
                    .any(|earlier| earlier.might_intersect(&source))
                {
                    waiting.push(source);
                    continue;
                }
                let owner = self.claims.owner(&source);
                let parent_authors = authors.get(source.path()).cloned().unwrap_or_default();
                if owner.is_none() {
                    self.claims.update(&source, Some(batch));
                }
                let category = owner.map(|owner| self.batches[&owner].category);
                let view = self.batch_mut(batch).expect("gesture batch exists");
                view.pending_sources -= 1;
                if let Some((owner, category)) = owner.zip(category) {
                    view.feedback.push(SourceFeedback::Held {
                        path: source.path().into(),
                        batch: owner,
                        category,
                    });
                } else {
                    let item = ItemView {
                        attempt: Attempt {
                            batch,
                            item: ItemId(Uuid::new_v4()),
                            revision: 1,
                        },
                        source,
                        rules: gesture.target.rules.clone(),
                        state: AnalysisState::Queued,
                        prepared: None,
                        outcomes: Vec::new(),
                        missing_fields: Vec::new(),
                        draft: None,
                        catalog_conflicts: Vec::new(),
                        batch_conflict: false,
                        submission: None,
                        issue: None,
                        explicit_replacement: false,
                        draft_revision: 0,
                        edited: false,
                        filename_fallback: false,
                        checking_title: false,
                        analysis_running: true,
                        analysis_done: CancellationToken::new(),
                        parent_authors,
                        interrupt: CancellationToken::new(),
                    };
                    changes.jobs.push(item.job(view.category));
                    view.items.push(Arc::new(item));
                }
                changes.changed(view);
            }
            if waiting.is_empty() {
                settled.push(batch);
            } else {
                blockers.push(Footprint::Candidates(waiting.clone()));
                gesture.stage = GestureStage::Scanned(waiting);
                self.gestures.insert(id, gesture);
            }
        }
        for batch in settled {
            self.finish_batch(batch, changes);
        }
    }
}

impl ImportBatches {
    pub(super) async fn validate_sources(
        &self,
        ticket: &GestureTicket,
        target_ready: impl FnOnce(),
    ) -> Result<Vec<SourceScan>, String> {
        if ticket.paths.is_empty() || ticket.target.library != self.app.imports.id {
            return Err("IMPORT_GESTURE_INVALID".into());
        }
        let (current, mode) = target::capture(&self.app, ticket.target.category).await?;
        if current.rules != ticket.target.rules
            || current.rule_revision != ticket.target.rule_revision
        {
            return Err("IMPORT_RULES_CHANGED".into());
        }
        if current.storage != ticket.target.storage
            || current.storage_identity != ticket.target.storage_identity
        {
            return Err("STORAGE_ROOT_CHANGED".into());
        }
        target_ready();
        let paths = ticket.paths.clone();
        let footprint = tokio::task::spawn_blocking(move || {
            let roots = paths
                .iter()
                .map(|path| {
                    let (entry_path, path, identity, directory) = source_footprint(path)?;
                    Ok(SelectedRoot {
                        entry_path,
                        path,
                        identity,
                        directory,
                    })
                })
                .collect::<std::io::Result<Vec<_>>>();
            match roots {
                Ok(roots) => Footprint::Roots {
                    roots,
                    copy: mode == ImportMode::Copy,
                },
                Err(_) => Footprint::Unknown,
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        self.publish_footprint(ticket, footprint);
        let mut result = scan_for_target(
            ticket.paths.to_vec(),
            &current.rules.schema,
            current.storage,
            mode,
            Some(current.storage_identity),
            #[cfg(test)]
            None,
        ).await?;
        for scan in &mut result {
            let mut retained = Vec::new();
            for candidate in std::mem::take(&mut scan.candidates) {
                let held = self.app.imports.state.lock().unwrap().claims.owner(&candidate).is_some();
                if held {
                    retained.push(candidate);
                    continue;
                }
                match crate::commands::file::manual_import::check_available_source(&self.app, &candidate).await {
                    Ok(()) => retained.push(candidate),
                    Err(reason) => scan.skipped.push(ScanSkip {
                        path: candidate.path().into(),
                        reason: ScanSkipReason::ReadFailed(reason),
                    }),
                }
            }
            scan.candidates = retained;
        }
        Ok(result)
    }

    pub(super) fn publish_footprint(&self, ticket: &GestureTicket, footprint: Footprint) {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            if ticket.target.library == self.app.imports.id
                && let Some(gesture) = state.gestures.get_mut(&ticket.id)
                && let GestureStage::Validating { footprint: stored, .. } = &mut gesture.stage
            {
                *stored = footprint;
                state.arbitrate(&mut changes);
            }
        }
        self.publish(changes);
    }
}
