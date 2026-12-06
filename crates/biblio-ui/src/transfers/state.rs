//! The queue state of v0.10.0's `remoteUploadStore.ts`,
//! `remoteDownloadStore.ts` and `remoteDeleteStore.ts`, as plain data:
//! the rows the panel lists, whether it shows, and whether it is
//! minimized. The three stores had one shape; [`TransferKind`] names the
//! differences.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Which worker a queue feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferKind {
    Upload,
    Download,
    Delete,
}

impl TransferKind {
    /// The core event the worker emits per state change.
    pub fn event(self) -> &'static str {
        match self {
            TransferKind::Upload => "remote-upload-progress",
            TransferKind::Download => "remote-download-progress",
            TransferKind::Delete => "remote-delete-progress",
        }
    }

    /// The wire status of a running job (`uploading`, `downloading`,
    /// `deleting`).
    pub fn active_status(self) -> &'static str {
        match self {
            TransferKind::Upload => "uploading",
            TransferKind::Download => "downloading",
            TransferKind::Delete => "deleting",
        }
    }
}

/// A row's `status`. `Active` is the kind's running status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferStatus {
    Pending,
    Active,
    Success,
    Error,
    /// Uploads only.
    Skipped,
    Cancelled,
}

impl TransferStatus {
    /// Reads an event's `status`; `None` for anything else.
    pub fn parse(kind: TransferKind, raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "success" => Some(Self::Success),
            "error" => Some(Self::Error),
            "skipped" => Some(Self::Skipped),
            "cancelled" => Some(Self::Cancelled),
            other if other == kind.active_status() => Some(Self::Active),
            _ => None,
        }
    }

    /// Queued or running.
    pub fn in_flight(self) -> bool {
        matches!(self, Self::Pending | Self::Active)
    }
}

/// `RemoteUploadProgress` / `RemoteDownloadProgress` /
/// `RemoteDeleteProgress`: one file's row in the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct TransferRow {
    pub file_id: i64,
    pub file_name: String,
    pub status: TransferStatus,
    pub error: Option<String>,
    /// Upload or download progress ticks.
    pub uploaded_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    /// `encrypting`, `hashing`, `uploading` or `downloading`.
    pub phase: Option<String>,
    /// The download's absolute cache path, on success.
    pub local_cache_path: Option<String>,
    /// The panel's speed sampler (`speedRef`): the last network-phase
    /// tick's bytes and time (ms), and the rate derived from the tick
    /// before it.
    pub speed_sample: Option<(i64, f64)>,
    pub bytes_per_second: f64,
}

impl TransferRow {
    fn pending(file_id: i64, file_name: String) -> Self {
        Self {
            file_id,
            file_name,
            status: TransferStatus::Pending,
            error: None,
            uploaded_bytes: None,
            total_bytes: None,
            phase: None,
            local_cache_path: None,
            speed_sample: None,
            bytes_per_second: 0.0,
        }
    }

    /// `hasProgress`: a running upload with byte counts.
    pub fn has_progress(&self) -> bool {
        self.status == TransferStatus::Active
            && self.total_bytes.is_some_and(|t| t > 0)
            && self.uploaded_bytes.is_some()
    }

    /// The percent done, when [`Self::has_progress`].
    pub fn percent(&self) -> Option<i64> {
        if !self.has_progress() {
            return None;
        }
        let (done, total) = (self.uploaded_bytes?, self.total_bytes?);
        Some(((done as f64 / total as f64) * 100.0).round().min(100.0) as i64)
    }
}

/// One queue: `uploads` / `downloads` / `deletes`, `showPanel`,
/// `minimized`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransferState {
    /// Append-only across the session; finished rows stay until cleared.
    pub rows: Vec<TransferRow>,
    pub show_panel: bool,
    pub minimized: bool,
}

/// The panel's tallies (`counts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferCounts {
    pub pending: usize,
    pub active: usize,
    pub done: usize,
    pub failed: usize,
    pub total: usize,
}

impl TransferCounts {
    /// Queued plus running.
    pub fn in_flight(self) -> usize {
        self.pending + self.active
    }
}

impl TransferState {
    /// `hasInFlight`.
    pub fn has_in_flight(&self) -> bool {
        self.rows.iter().any(|r| r.status.in_flight())
    }

    /// The ids queued or running (`useInFlight*Ids`).
    pub fn in_flight_ids(&self) -> HashSet<i64> {
        self.rows
            .iter()
            .filter(|r| r.status.in_flight())
            .map(|r| r.file_id)
            .collect()
    }

    /// The panel's tallies.
    pub fn counts(&self) -> TransferCounts {
        let mut counts = TransferCounts {
            total: self.rows.len(),
            ..TransferCounts::default()
        };
        for row in &self.rows {
            match row.status {
                TransferStatus::Pending => counts.pending += 1,
                TransferStatus::Active => counts.active += 1,
                TransferStatus::Success => counts.done += 1,
                TransferStatus::Error => counts.failed += 1,
                TransferStatus::Skipped | TransferStatus::Cancelled => {}
            }
        }
        counts
    }

    /// The first half of `enqueue*`: skips ids already in flight, drops an
    /// old finished row of each id queued again, appends a pending row per
    /// new id and pops the panel open, expanded. Returns the ids to send
    /// to the worker (empty: nothing to do).
    pub fn enqueue(&mut self, file_ids: &[i64], names: &HashMap<i64, String>) -> Vec<i64> {
        let in_flight = self.in_flight_ids();
        let mut ids: Vec<i64> = Vec::new();
        for id in file_ids {
            if !in_flight.contains(id) && !ids.contains(id) {
                ids.push(*id);
            }
        }
        if ids.is_empty() {
            return ids;
        }
        self.rows.retain(|r| !ids.contains(&r.file_id));
        self.rows.extend(ids.iter().map(|id| {
            let name = names
                .get(id)
                .cloned()
                .unwrap_or_else(|| format!("File {id}"));
            TransferRow::pending(*id, name)
        }));
        self.show_panel = true;
        self.minimized = false;
        ids
    }

    /// The enqueue command failed: the rows it added that are still pending
    /// fail with `error`.
    pub fn fail_pending(&mut self, ids: &[i64], error: &str) {
        for row in &mut self.rows {
            if ids.contains(&row.file_id) && row.status == TransferStatus::Pending {
                row.status = TransferStatus::Error;
                row.error = Some(error.to_owned());
            }
        }
    }

    /// The progress listener: patches the row of the event's file. Byte
    /// counts, phase and cache path only ride some events, so an event
    /// without them keeps the last values. `now_ms` feeds the upload
    /// speed sampler. Returns whether a row changed.
    pub fn apply_event(&mut self, kind: TransferKind, event: &Value, now_ms: f64) -> bool {
        let Some(file_id) = event["file_id"].as_i64() else {
            return false;
        };
        let Some(status) = event["status"]
            .as_str()
            .and_then(|s| TransferStatus::parse(kind, s))
        else {
            return false;
        };
        let mut changed = false;
        for row in self.rows.iter_mut().filter(|r| r.file_id == file_id) {
            changed = true;
            row.status = status;
            row.error = event["error"].as_str().map(str::to_owned);
            if let Some(name) = event["file_name"].as_str().filter(|n| !n.is_empty()) {
                row.file_name = name.to_owned();
            }
            if let Some(bytes) = event["uploaded_bytes"]
                .as_i64()
                .or_else(|| event["downloaded_bytes"].as_i64())
            {
                row.uploaded_bytes = Some(bytes);
            }
            if let Some(bytes) = event["total_bytes"].as_i64() {
                row.total_bytes = Some(bytes);
            }
            if let Some(phase) = event["phase"].as_str() {
                row.phase = Some(phase.to_owned());
            }
            if let Some(path) = event["local_cache_path"].as_str() {
                row.local_cache_path = Some(path.to_owned());
            }
            sample_speed(row, now_ms);
        }
        changed
    }

    /// `minimizePanel`.
    pub fn minimize(&mut self) {
        self.minimized = true;
    }

    /// `expandPanel`.
    pub fn expand(&mut self) {
        self.minimized = false;
    }

    /// `dismissPanel`: hides the panel, unless work is in flight.
    pub fn dismiss(&mut self) {
        if !self.has_in_flight() {
            self.show_panel = false;
            self.minimized = false;
        }
    }

    /// `clearCompleted`: drops the finished rows.
    pub fn clear_completed(&mut self) {
        self.rows.retain(|r| r.status.in_flight());
    }
}

/// The panel's per-file speed: only for the network phase (`uploading` or
/// `downloading`), from successive ticks; a tick without new bytes keeps the
/// last rate.
fn sample_speed(row: &mut TransferRow, now_ms: f64) {
    let network_phase = matches!(row.phase.as_deref(), Some("uploading" | "downloading"));
    if !(row.has_progress() && network_phase) {
        row.bytes_per_second = 0.0;
        return;
    }
    let Some(bytes) = row.uploaded_bytes else {
        return;
    };
    let mut bps = 0.0;
    if let Some((last_bytes, last_ms)) = row.speed_sample {
        if bytes > last_bytes && now_ms > last_ms {
            bps = (bytes - last_bytes) as f64 / (now_ms - last_ms) * 1000.0;
        } else {
            bps = row.bytes_per_second;
        }
    }
    row.speed_sample = Some((bytes, now_ms));
    row.bytes_per_second = bps;
}

/// `formatBytes`: a compact size (`512 B`, `4.2 GB`).
pub fn format_bytes(n: f64) -> String {
    if n < 1024.0 {
        return format!("{} B", n.floor() as i64);
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut v = n / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(pairs: &[(i64, &str)]) -> HashMap<i64, String> {
        pairs.iter().map(|(id, n)| (*id, (*n).to_owned())).collect()
    }

    #[test]
    fn enqueue_skips_in_flight_ids_and_replaces_finished_rows() {
        let mut s = TransferState::default();
        assert_eq!(s.enqueue(&[1, 2, 2], &names(&[(1, "One")])), vec![1, 2]);
        assert!(s.show_panel && !s.minimized);
        assert_eq!(s.rows[1].file_name, "File 2");
        s.minimize();
        // 1 is still pending: nothing new.
        assert!(s.enqueue(&[1], &HashMap::new()).is_empty());
        assert!(s.minimized);
        s.apply_event(
            TransferKind::Upload,
            &json!({"file_id": 1, "file_name": "One", "status": "error", "error": "boom"}),
            0.0,
        );
        assert_eq!(s.enqueue(&[1], &HashMap::new()), vec![1]);
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.rows[1].file_id, 1);
        assert_eq!(s.rows[1].status, TransferStatus::Pending);
        assert!(!s.minimized);
    }

    #[test]
    fn events_patch_their_row_and_keep_missing_fields() {
        let mut s = TransferState::default();
        s.enqueue(&[7], &names(&[(7, "Seven")]));
        let tick = json!({"file_id": 7, "file_name": "", "status": "uploading",
            "error": null, "uploaded_bytes": 50, "total_bytes": 200, "phase": "encrypting"});
        assert!(s.apply_event(TransferKind::Upload, &tick, 0.0));
        let row = &s.rows[0];
        assert_eq!(row.file_name, "Seven");
        assert_eq!(row.percent(), Some(25));
        assert_eq!(row.bytes_per_second, 0.0);
        // A status-only event keeps the byte counts and phase.
        s.apply_event(
            TransferKind::Upload,
            &json!({"file_id": 7, "file_name": "Seven", "status": "uploading", "error": null}),
            1.0,
        );
        assert_eq!(s.rows[0].uploaded_bytes, Some(50));
        assert_eq!(s.rows[0].phase.as_deref(), Some("encrypting"));
        // Another kind's status is not this queue's.
        assert!(!s.apply_event(
            TransferKind::Upload,
            &json!({"file_id": 7, "file_name": "Seven", "status": "deleting"}),
            2.0,
        ));
        assert!(!s.apply_event(
            TransferKind::Upload,
            &json!({"file_id": 8, "status": "success"}),
            2.0
        ));
    }

    #[test]
    fn samples_the_upload_speed_during_the_network_phase() {
        let mut s = TransferState::default();
        s.enqueue(&[1], &HashMap::new());
        let tick = |bytes: i64| {
            json!({"file_id": 1, "file_name": "a", "status": "uploading",
                "uploaded_bytes": bytes, "total_bytes": 10_000, "phase": "uploading"})
        };
        s.apply_event(TransferKind::Upload, &tick(1000), 1000.0);
        assert_eq!(s.rows[0].bytes_per_second, 0.0);
        s.apply_event(TransferKind::Upload, &tick(3000), 2000.0);
        assert_eq!(s.rows[0].bytes_per_second, 2000.0);
        // No new bytes: the estimate stays.
        s.apply_event(TransferKind::Upload, &tick(3000), 3000.0);
        assert_eq!(s.rows[0].bytes_per_second, 2000.0);
    }

    #[test]
    fn counts_dismisses_and_clears() {
        let mut s = TransferState::default();
        s.enqueue(&[1, 2, 3], &HashMap::new());
        s.apply_event(
            TransferKind::Download,
            &json!({"file_id": 1, "file_name": "a", "status": "success", "local_cache_path": "/c/a"}),
            0.0,
        );
        s.apply_event(
            TransferKind::Download,
            &json!({"file_id": 2, "file_name": "b", "status": "downloading"}),
            0.0,
        );
        assert_eq!(s.rows[0].local_cache_path.as_deref(), Some("/c/a"));
        let c = s.counts();
        assert_eq!(
            (c.pending, c.active, c.done, c.failed, c.total),
            (1, 1, 1, 0, 3)
        );
        assert_eq!(s.in_flight_ids(), HashSet::from([2, 3]));
        s.dismiss();
        assert!(s.show_panel);
        s.clear_completed();
        assert_eq!(s.rows.len(), 2);
        s.fail_pending(&[2, 3], "Queue closed");
        assert_eq!(s.rows[0].status, TransferStatus::Active);
        assert_eq!(s.rows[1].error.as_deref(), Some("Queue closed"));
        s.clear_completed();
        s.minimize();
        s.dismiss();
        assert!(s.show_panel);
        s.rows.clear();
        s.dismiss();
        assert!(!s.show_panel && !s.minimized);
    }

    #[test]
    fn formats_bytes_like_the_panel() {
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(4.2 * 1024.0 * 1024.0 * 1024.0), "4.2 GB");
    }

    #[test]
    fn tracks_download_progress_speed_and_cancellation() {
        let mut s = TransferState::default();
        s.enqueue(&[10, 11], &names(&[(10, "Ten"), (11, "Eleven")]));
        let tick = |bytes: i64| {
            json!({
                "file_id": 10,
                "file_name": "Ten",
                "status": "downloading",
                "downloaded_bytes": bytes,
                "total_bytes": 10_000,
                "phase": "downloading"
            })
        };
        assert!(s.apply_event(TransferKind::Download, &tick(2_500), 1000.0));
        assert_eq!(s.rows[0].percent(), Some(25));
        assert_eq!(s.rows[0].bytes_per_second, 0.0);
        assert!(s.apply_event(TransferKind::Download, &tick(7_500), 2000.0));
        assert_eq!(s.rows[0].percent(), Some(75));
        assert_eq!(s.rows[0].bytes_per_second, 5000.0);

        assert!(s.apply_event(
            TransferKind::Download,
            &json!({"file_id": 10, "status": "cancelled"}),
            3000.0,
        ));
        assert_eq!(s.rows[0].status, TransferStatus::Cancelled);
        assert_eq!(s.rows[0].bytes_per_second, 0.0);
        assert!(!s.rows[0].status.in_flight());
        assert_eq!(s.in_flight_ids(), HashSet::from([11]));
        let c = s.counts();
        assert_eq!(
            (c.pending, c.active, c.done, c.failed, c.total),
            (1, 0, 0, 0, 2)
        );
        s.clear_completed();
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].file_id, 11);
    }
}
