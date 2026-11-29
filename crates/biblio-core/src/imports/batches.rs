use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    Library,
    commands::{
        file::folder_import::{
            FileIdentity, ImportMode, ScanSkip, ScanSkipReason, SourceCandidate, SourceScan, scan_for_target,
            source_footprint,
        },
        processing::FilePreparedImport,
    },
    library::ServiceState,
};

use super::{EntryTarget, ImportRules, target};
use super::review::{CatalogConflict, ReviewDraft};
use crate::commands::file::manual_import::Receipt;

#[path = "batch_actions.rs"]
mod actions;
pub use actions::{BatchAction, Confirmation, ConfirmationItem, DuplicateConfirmation, ReviewAction, SubmitScope};
pub use crate::pipeline::{Cover as StagedCover, InputVariant, NodeOutcome, NodeStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct BatchId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct ItemId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct Attempt {
    pub batch: BatchId,
    pub item: ItemId,
    pub revision: u64,
}

/// An individual VNDB query may populate only the draft that started it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VndbReview {
    attempt: Attempt,
    draft_revision: u64,
    rule_revision: u64,
}

#[derive(Debug, Clone)]
pub struct GestureTicket {
    id: u64,
    paths: Arc<[PathBuf]>,
    validating: Arc<AtomicBool>,
    target: EntryTarget,
}

pub struct GestureValidation {
    library: Uuid,
    id: u64,
    result: Result<Vec<SourceScan>, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisState {
    Queued,
    Analyzing(String),
    Ready,
    Review,
    Failed,
    NeedsAnalysis,
    Cancelled,
    Transferring,
    AwaitingWrite,
    Writing,
    Imported(Receipt),
    Skipped,
}

#[derive(Debug, Clone)]
pub struct ItemView {
    pub attempt: Attempt,
    pub source: SourceCandidate,
    pub rules: Arc<ImportRules>,
    pub state: AnalysisState,
    pub prepared: Option<FilePreparedImport>,
    pub outcomes: Vec<NodeOutcome>,
    pub missing_fields: Vec<String>,
    pub draft: Option<Arc<ReviewDraft>>,
    pub catalog_conflicts: Vec<CatalogConflict>,
    pub batch_conflict: bool,
    pub submission: Option<SubmitScope>,
    pub issue: Option<String>,
    draft_revision: u64,
    edited: bool,
    checking_title: bool,
    analysis_running: bool,
    analysis_done: CancellationToken,
    parent_authors: Vec<String>,
    interrupt: CancellationToken,
}

#[derive(Debug, Clone)]
pub enum SourceFeedback {
    Skipped(Arc<ScanSkip>),
    Held {
        path: PathBuf,
        batch: BatchId,
        category: i64,
    },
}

#[derive(Debug, Clone)]
pub struct BatchView {
    pub id: BatchId,
    pub category: i64,
    pub version: u64,
    pub pending_sources: usize,
    pub cancelled: bool,
    pub finished: bool,
    pub submitting: bool,
    pub items: Vec<Arc<ItemView>>,
    pub feedback: Vec<SourceFeedback>,
}

impl BatchView {
    pub fn can_dismiss(&self) -> bool {
        (self.finished || self.cancelled)
            && !self.submitting
            && !self.items.iter().any(|item| {
                item.analysis_running || item.state == AnalysisState::Writing
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSummary {
    pub id: BatchId,
    pub category: i64,
    pub version: u64,
    pub pending_sources: usize,
    pub analyzing: usize,
    pub ready: usize,
    pub review: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub finished: bool,
    pub writing: usize,
    pub imported: usize,
    pub submitting: bool,
    pub write_failed: usize,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct BatchChanged {
    batch: BatchId,
    version: u64,
}

#[derive(Clone)]
pub struct ImportBatches {
    app: Library,
}

pub(crate) struct BatchSession {
    pub(crate) id: Uuid,
    state: Mutex<State>,
}

impl Default for BatchSession {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            state: Mutex::default(),
        }
    }
}

#[derive(Default)]
struct State {
    next_gesture: u64,
    gestures: BTreeMap<u64, Gesture>,
    by_category: HashMap<i64, BatchId>,
    latest_by_category: HashMap<i64, BatchId>,
    viewed: HashSet<BatchId>,
    batches: HashMap<BatchId, Arc<BatchView>>,
    claims: ClaimIndex,
    covers: HashMap<Attempt, Arc<StagedCover>>,
    rules_revision: u64,
    category_revisions: HashMap<i64, u64>,
    schema_revisions: HashMap<String, u64>,
    transfers: HashMap<Attempt, actions::Transfer>,
    active_confirmations: HashMap<BatchId, Uuid>,
    accepted_confirmations: HashSet<Uuid>,
}

impl BatchSession {
    pub(super) fn rules_revision(&self) -> u64 {
        self.state.lock().unwrap().rules_revision
    }

    pub(super) fn target_revision(&self, category: i64, schema: &str) -> u64 {
        self.state.lock().unwrap().target_revision(category, schema)
    }
}

enum RuleChange<'a> {
    Category(i64),
    Schema(&'a str),
}

impl RuleChange<'_> {
    fn applies(&self, category: i64, rules: &ImportRules) -> bool {
        match self {
            Self::Category(id) => *id == category,
            Self::Schema(slug) => *slug == rules.schema.id,
        }
    }

    fn record(&self, state: &mut State) {
        state.rules_revision += 1;
        match self {
            Self::Category(id) => {
                state.category_revisions.insert(*id, state.rules_revision);
            }
            Self::Schema(slug) => {
                state
                    .schema_revisions
                    .insert((*slug).into(), state.rules_revision);
            }
        }
    }
}

struct Gesture {
    target: EntryTarget,
    stage: GestureStage,
}

enum GestureStage {
    Validating(Footprint),
    Scanned {
        batch: BatchId,
        sources: Vec<SourceCandidate>,
    },
}

enum Footprint {
    Unknown,
    Roots {
        roots: Vec<SelectedRoot>,
        copy: bool,
    },
    Candidates(Vec<SourceCandidate>),
}

#[derive(Clone)]
struct SelectedRoot {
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
struct ClaimIndex {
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

    fn owner(&self, source: &SourceCandidate) -> Option<BatchId> {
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

    fn update(&mut self, source: &SourceCandidate, owner: Option<BatchId>) {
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

pub(crate) struct AnalysisJob {
    pub attempt: Attempt,
    pub source: SourceCandidate,
    pub rules: Arc<ImportRules>,
    pub category: i64,
    pub parent_authors: Vec<String>,
    pub interrupt: CancellationToken,
    pub done: CancellationToken,
}

#[derive(Default)]
struct Changes {
    jobs: Vec<AnalysisJob>,
    versions: HashMap<BatchId, u64>,
}

impl Changes {
    fn changed(&mut self, batch: &mut BatchView) {
        batch.version += 1;
        self.versions.insert(batch.id, batch.version);
    }
}

impl State {
    fn ensure_batch(&mut self, category: i64) -> BatchId {
        if let Some(&id) = self.by_category.get(&category) {
            return id;
        }
        let id = BatchId(Uuid::new_v4());
        if let Some(previous) = self.latest_by_category.insert(category, id)
            && self.viewed.contains(&previous)
        {
            self.dismiss_batch(previous);
        }
        self.by_category.insert(category, id);
        self.batches.insert(
            id,
            Arc::new(BatchView {
                id,
                category,
                version: 0,
                pending_sources: 0,
                cancelled: false,
                finished: false,
                submitting: false,
                items: Vec::new(),
                feedback: Vec::new(),
            }),
        );
        id
    }

    fn dismiss_batch(&mut self, id: BatchId) -> bool {
        let Some(batch) = self.batches.get(&id) else {
            return false;
        };
        if !batch.can_dismiss() {
            return false;
        }
        if self.latest_by_category.get(&batch.category) == Some(&id) {
            self.latest_by_category.remove(&batch.category);
        }
        self.viewed.remove(&id);
        self.batches.remove(&id);
        true
    }

    fn batch_mut(&mut self, batch: BatchId) -> Option<&mut BatchView> {
        self.batches.get_mut(&batch).map(Arc::make_mut)
    }

    fn arbitrate(&mut self, changes: &mut Changes) {
        let mut blockers = Vec::new();
        for (id, mut gesture) in std::mem::take(&mut self.gestures) {
            let GestureStage::Scanned { batch, sources } = gesture.stage else {
                if let GestureStage::Validating(ref footprint) = gesture.stage {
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
                        draft_revision: 0,
                        edited: false,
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
            if !waiting.is_empty() {
                blockers.push(Footprint::Candidates(waiting.clone()));
                gesture.stage = GestureStage::Scanned {
                    batch,
                    sources: waiting,
                };
                self.gestures.insert(id, gesture);
            }
        }
    }
}

impl ItemView {
    fn job(&self, category: i64) -> AnalysisJob {
        AnalysisJob {
            attempt: self.attempt,
            source: self.source.clone(),
            rules: self.rules.clone(),
            category,
            parent_authors: self.parent_authors.clone(),
            interrupt: self.interrupt.clone(),
            done: self.analysis_done.clone(),
        }
    }

    fn accepts_update(&self, attempt: Attempt) -> bool {
        self.attempt == attempt
            && matches!(
                self.state,
                AnalysisState::Queued | AnalysisState::Analyzing(_)
            )
            && !self.interrupt.is_cancelled()
    }
}

impl ImportBatches {
    pub(crate) fn new(app: Library) -> Self {
        Self { app }
    }

    pub async fn capture_target(&self, category: i64) -> Result<EntryTarget, String> {
        target::capture(&self.app, category)
            .await
            .map(|(target, _)| target)
    }

    pub fn register(&self, target: EntryTarget, paths: Vec<PathBuf>) -> GestureTicket {
        let mut state = self.app.imports.state.lock().unwrap();
        state.next_gesture += 1;
        let id = state.next_gesture;
        if target.library == self.app.imports.id {
            state.gestures.insert(
                id,
                Gesture {
                    target: target.clone(),
                    stage: GestureStage::Validating(Footprint::Unknown),
                },
            );
        }
        GestureTicket {
            id,
            paths: paths.into(),
            validating: Arc::new(AtomicBool::new(false)),
            target,
        }
    }

    pub async fn validate(&self, ticket: &GestureTicket) -> GestureValidation {
        if ticket.target.library != self.app.imports.id
            || ticket.validating.swap(true, Ordering::AcqRel)
        {
            return GestureValidation {
                library: Uuid::nil(),
                id: ticket.id,
                result: Err("IMPORT_GESTURE_INVALID".into()),
            };
        }
        let result = self.validate_sources(ticket).await;
        let candidates = result
            .iter()
            .flatten()
            .flat_map(|scan| scan.candidates.iter().cloned())
            .collect();
        self.publish_footprint(ticket, Footprint::Candidates(candidates));
        GestureValidation {
            library: ticket.target.library,
            id: ticket.id,
            result,
        }
    }

    async fn validate_sources(&self, ticket: &GestureTicket) -> Result<Vec<SourceScan>, String> {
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

    fn publish_footprint(&self, ticket: &GestureTicket, footprint: Footprint) {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            if ticket.target.library == self.app.imports.id
                && let Some(gesture) = state.gestures.get_mut(&ticket.id)
                && let GestureStage::Validating(stored) = &mut gesture.stage
            {
                *stored = footprint;
                state.arbitrate(&mut changes);
            }
        }
        self.publish(changes);
    }

    pub fn complete_validation(
        &self,
        ticket: GestureTicket,
        checked: GestureValidation,
    ) -> Result<BatchId, String> {
        if ticket.target.library != self.app.imports.id
            || checked.library != self.app.imports.id
            || ticket.id != checked.id
        {
            return Err("IMPORT_GESTURE_INVALID".into());
        }
        let mut changes = Changes::default();
        let result;
        {
            let mut state = self.app.imports.state.lock().unwrap();
            if !state
                .gestures
                .get(&ticket.id)
                .is_some_and(|gesture| matches!(gesture.stage, GestureStage::Validating(_)))
            {
                return Err("IMPORT_GESTURE_SETTLED".into());
            }
            let mut gesture = state.gestures.remove(&ticket.id).unwrap();
            result = checked.result.map(|scans| {
                let batch = state.ensure_batch(gesture.target.category);
                let view = state.batch_mut(batch).unwrap();
                let mut sources = Vec::new();
                for scan in scans {
                    view.feedback.extend(
                        scan.skipped
                            .into_iter()
                            .map(|skip| SourceFeedback::Skipped(Arc::new(skip))),
                    );
                    sources.extend(scan.candidates);
                }
                view.pending_sources += sources.len();
                changes.changed(view);
                gesture.stage = GestureStage::Scanned { batch, sources };
                state.gestures.insert(ticket.id, gesture);
                batch
            });
            state.arbitrate(&mut changes);
        }
        self.publish(changes);
        result
    }

    pub fn cancel_gesture(&self, ticket: &GestureTicket) -> bool {
        if ticket.target.library != self.app.imports.id {
            return false;
        }
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let Some(gesture) = state.gestures.remove(&ticket.id) else {
                return false;
            };
            if let GestureStage::Scanned { batch, sources } = gesture.stage {
                let view = state.batch_mut(batch).unwrap();
                view.pending_sources -= sources.len();
                changes.changed(view);
            }
            state.arbitrate(&mut changes);
        }
        self.publish(changes);
        true
    }

    pub fn active_batch(&self, category: i64) -> Option<BatchId> {
        self.app.imports.state.lock().unwrap().by_category.get(&category).copied()
    }

    pub fn latest_batch(&self, category: i64) -> Option<BatchId> {
        self.app.imports.state.lock().unwrap().latest_by_category.get(&category).copied()
    }

    pub fn mark_batch_viewed(&self, id: BatchId) {
        let mut state = self.app.imports.state.lock().unwrap();
        if state.batches.get(&id).is_some_and(|batch| batch.finished || batch.cancelled) {
            state.viewed.insert(id);
        }
    }

    pub fn dismiss_batch(&self, id: BatchId) -> bool {
        self.app.imports.state.lock().unwrap().dismiss_batch(id)
    }

    pub fn vndb_review(&self, attempt: Attempt) -> Option<VndbReview> {
        let state = self.app.imports.state.lock().unwrap();
        let batch = state.batches.get(&attempt.batch)?;
        let row = batch.items.iter().find(|row| row.attempt == attempt)?;
        (!batch.cancelled
            && matches!(row.state, AnalysisState::Ready | AnalysisState::Review)
            && row.rules.allows_vndb())
            .then(|| VndbReview {
                attempt,
                draft_revision: row.draft_revision,
                rule_revision: state.target_revision(batch.category, &row.rules.schema.id),
            })
    }

    pub async fn search_vndb(
        &self,
        review: VndbReview,
        query: String,
        endpoint: Option<String>,
    ) -> Result<Vec<crate::commands::vndb::VndbCandidate>, String> {
        let stale = || "IMPORT_VNDB_REVIEW_CHANGED".to_owned();
        let batch = self.snapshot(review.attempt.batch).ok_or_else(stale)?;
        let row = batch.items.iter().find(|row| row.attempt == review.attempt).ok_or_else(stale)?;
        let rules = target::rules_for(&self.app, batch.category).await?;
        if rules != *row.rules || !rules.allows_vndb()
            || self.vndb_review(review.attempt) != Some(review)
        {
            return Err(stale());
        }
        let query = async {
            match endpoint {
                Some(endpoint) => crate::providers::vndb::search_at(&endpoint, &query).await,
                None => crate::commands::vndb::vndb_search(query).await,
            }
        };
        let result = tokio::select! {
            biased;
            _ = row.interrupt.cancelled() => return Err(stale()),
            result = query => result,
        };
        if self.vndb_review(review.attempt) != Some(review) {
            return Err("IMPORT_VNDB_REVIEW_CHANGED".into());
        }
        result
    }

    pub fn snapshot(&self, batch: BatchId) -> Option<Arc<BatchView>> {
        self.app
            .imports
            .state
            .lock()
            .unwrap()
            .batches
            .get(&batch)
            .cloned()
    }

    pub fn summaries(&self) -> Vec<BatchSummary> {
        let state = self.app.imports.state.lock().unwrap();
        let mut out: Vec<_> = state
            .batches
            .values()
            .map(|batch| {
                let mut summary = BatchSummary {
                    id: batch.id,
                    category: batch.category,
                    version: batch.version,
                    pending_sources: batch.pending_sources,
                    analyzing: 0,
                    ready: 0,
                    review: 0,
                    failed: 0,
                    cancelled: batch.cancelled,
                    finished: batch.finished,
                    writing: 0,
                    imported: 0,
                    submitting: batch.submitting,
                    write_failed: 0,
                };
                for item in &batch.items {
                    if item.submission.is_some()
                        && item.issue.is_some()
                        && !matches!(item.state, AnalysisState::Imported(_))
                    {
                        summary.write_failed += 1;
                    }
                    match item.state {
                        AnalysisState::Queued | AnalysisState::Analyzing(_) | AnalysisState::Transferring => {
                            summary.analyzing += 1
                        }
                        AnalysisState::Ready => summary.ready += 1,
                        AnalysisState::Review | AnalysisState::NeedsAnalysis => summary.review += 1,
                        AnalysisState::Failed => summary.failed += 1,
                        AnalysisState::AwaitingWrite | AnalysisState::Writing => summary.writing += 1,
                        AnalysisState::Imported(_) => summary.imported += 1,
                        AnalysisState::Skipped | AnalysisState::Cancelled => {}
                    }
                }
                summary
            })
            .collect();
        out.sort_by_key(|batch| (batch.category, batch.cancelled, batch.id.0));
        out
    }

    pub fn staged_cover(&self, attempt: Attempt) -> Option<Arc<StagedCover>> {
        self.app
            .imports
            .state
            .lock()
            .unwrap()
            .covers
            .get(&attempt)
            .cloned()
    }

    pub fn cancel(&self, batch: BatchId) -> bool {
        self.discard(batch)
    }

    pub fn remove(&self, attempt: Attempt) -> bool {
        self.remove_attempt(attempt, false)
    }

    pub fn retry(&self, attempt: Attempt) -> Option<Attempt> {
        self.restart(attempt)
    }

    pub(crate) fn category_rules_changed(&self, category: i64) {
        self.invalidate_rules(RuleChange::Category(category));
    }

    pub(crate) fn schema_rules_changed(&self, schema: &str) {
        self.invalidate_rules(RuleChange::Schema(schema));
    }

    fn invalidate_rules(&self, change: RuleChange) {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            change.record(&mut state);
            let mut removed = Vec::new();
            state.gestures.retain(|_, gesture| {
                if !change.applies(gesture.target.category, &gesture.target.rules) {
                    return true;
                }
                if let GestureStage::Scanned { batch, sources } = &gesture.stage {
                    removed.push((*batch, sources.len()));
                }
                false
            });
            for (batch, count) in removed {
                let view = state.batch_mut(batch).unwrap();
                view.pending_sources -= count;
                changes.changed(view);
            }
            let mut stale_covers = Vec::new();
            for batch in state.batches.values_mut() {
                if batch.cancelled
                    || !batch
                        .items
                        .iter()
                        .any(|item| change.applies(batch.category, &item.rules))
                {
                    continue;
                }
                let view = Arc::make_mut(batch);
                for row in &mut view.items {
                    if row.state == AnalysisState::Writing && change.applies(view.category, &row.rules) {
                        row.interrupt.cancel();
                    }
                    if change.applies(view.category, &row.rules)
                        && !matches!(row.state, AnalysisState::Writing | AnalysisState::Imported(_) | AnalysisState::Skipped | AnalysisState::Cancelled)
                    {
                        let item = Arc::make_mut(row);
                        item.interrupt.cancel();
                        item.state = AnalysisState::NeedsAnalysis;
                        item.issue = Some("IMPORT_RULES_CHANGED".into());
                        item.draft_revision += 1;
                        if let Some(draft) = &mut item.draft
                            && matches!(draft.cover, super::review::ReviewCover::Url { source: super::review::CoverSource::Vndb, .. })
                        {
                            Arc::make_mut(draft).cover = super::review::ReviewCover::Removed;
                        }
                        stale_covers.push(item.attempt);
                    }
                }
                changes.changed(view);
            }
            for transfer in state.transfers.values() {
                if change.applies(transfer.target.category, &transfer.target.rules)
                    || stale_covers.contains(&transfer.origin)
                {
                    transfer.interrupt.cancel();
                }
            }
            for attempt in stale_covers {
                state.covers.remove(&attempt);
            }
            state.arbitrate(&mut changes);
        }
        self.publish(changes);
    }

    fn publish(&self, changes: Changes) {
        for (batch, version) in changes.versions {
            let _ = self
                .app
                .emit("import-batch-changed", BatchChanged { batch, version });
        }
        for job in changes.jobs {
            let _ = self.app.queues.batch_import.send(job);
        }
    }
}

impl ServiceState {
    pub(crate) fn analysis_progress(&self, attempt: Attempt, progress: &str) {
        self.update_attempt(attempt, None, |item| {
            item.state = AnalysisState::Analyzing(progress.into());
        });
    }

    fn update_attempt(
        &self,
        attempt: Attempt,
        cover: Option<StagedCover>,
        update: impl FnOnce(&mut ItemView),
    ) {
        let notification = {
            let mut state = self.imports.state.lock().unwrap();
            let Some(view) = state.batch_mut(attempt.batch) else {
                return;
            };
            let Some(row) = view
                .items
                .iter_mut()
                .find(|row| row.accepts_update(attempt))
            else {
                return;
            };
            update(Arc::make_mut(row));
            view.version += 1;
            let notification = BatchChanged {
                batch: view.id,
                version: view.version,
            };
            if let Some(cover) = cover {
                state.covers.insert(attempt, Arc::new(cover));
            }
            notification
        };
        let _ = self.emit("import-batch-changed", notification);
    }
}

pub(crate) struct AnalysisResult {
    pub state: AnalysisState,
    pub prepared: Option<FilePreparedImport>,
    pub outcomes: Vec<NodeOutcome>,
    pub missing_fields: Vec<String>,
    pub cover: Option<StagedCover>,
}

#[cfg(test)]
#[path = "batches_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::TestBatchWrite;
