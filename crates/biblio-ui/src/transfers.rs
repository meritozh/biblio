use crate::ui::floating::{PanelRow, RowStatus, corner_stack, progress_panel};
use nsh_core::prelude::*;
use serde_json::Value;

#[derive(Clone, Copy)]
struct Panel {
    title: &'static str,
    event: &'static str,
    rows: Signal<Vec<PanelRow>>,
    shown: Signal<bool>,
    minimized: Signal<bool>,
}

#[derive(Clone, Copy)]
pub struct Transfers([Panel; 4]);
impl Transfers {
    pub fn new() -> Self {
        Self(
            [
                ("Uploads", "remote-upload-progress"),
                ("Downloads", "remote-download-progress"),
                ("Deletions", "remote-delete-progress"),
                ("Encryption", "remote-reencrypt-progress"),
            ]
            .map(|(title, event)| Panel {
                title,
                event,
                rows: signal(vec![]),
                shown: signal(false),
                minimized: signal(false),
            }),
        )
    }

    pub fn receive(self, event: &str, data: &Value) {
        let Some(panel) = self.0.iter().find(|p| p.event == event) else {
            return;
        };
        let Some(key) = data["file_id"].as_i64() else {
            return;
        };
        let status = match data["status"].as_str() {
            Some("success") => RowStatus::Done,
            Some("error") => {
                RowStatus::Failed(data["error"].as_str().unwrap_or("Transfer failed").into())
            }
            Some("skipped") => RowStatus::Skipped,
            Some("pending" | "queued") => RowStatus::Queued,
            Some(active) => RowStatus::Running {
                phase: Some(data["phase"].as_str().unwrap_or(active).into()),
                progress: data["uploaded_bytes"]
                    .as_f64()
                    .zip(data["total_bytes"].as_f64())
                    .filter(|(_, total)| *total > 0.)
                    .map(|(n, total)| (n / total).clamp(0., 1.) as f32),
            },
            None => return,
        };
        let name = data["file_name"].as_str().filter(|s| !s.is_empty());
        panel.rows.update(|rows| {
            if let Some(row) = rows.iter_mut().find(|r| r.key == key) {
                if let Some(name) = name {
                    row.name = name.to_owned();
                }
                row.status = status;
            } else {
                rows.push(PanelRow {
                    key,
                    name: name
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("File #{key}")),
                    status,
                });
            }
        });
        panel.shown.set(true);
    }

    pub fn active(self, id: i64) -> bool {
        self.0.iter().any(|p| {
            p.rows.with(|rows| {
                rows.iter().any(|r| {
                    r.key == id && matches!(r.status, RowStatus::Queued | RowStatus::Running { .. })
                })
            })
        })
    }

    pub fn panels(self, import: AnyElement) -> AnyElement {
        let mut panels = vec![import];
        for p in self.0 {
            panels.push(progress_panel(p.title, p.rows, p.minimized, p.shown));
        }
        corner_stack(panels)
    }
}
