//! `savedFilters.ts`: named filter presets, kept in the app's storage
//! (`nsh_core::storage::Storage`, as `localStorage` kept them) under
//! `biblio.saved-filters`.
//!
//! Presets are global, not per category: a "Remote + uncached" shortcut is
//! useful in every category. Conditions keep their shape, so loading a
//! preset just replaces the editor's set.

use super::filters::{Condition, parse_conditions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

/// The storage key (`STORAGE_KEY`).
pub const STORAGE_KEY: &str = "biblio.saved-filters";

/// `SavedFilter`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFilter {
    pub id: String,
    pub name: String,
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Where the presets are kept: the app's storage, or a map in tests.
pub trait KeyValue {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&mut self, key: &str, value: String);
}

/// The app's storage (`nsh/storage`). Use it where components run.
pub struct AppStorage;

impl KeyValue for AppStorage {
    fn get(&self, key: &str) -> Option<String> {
        nsh_core::storage::Storage::get_item(key)
    }

    fn set(&mut self, key: &str, value: String) {
        if let Err(error) = nsh_core::storage::Storage::set_item(key, value) {
            log::warn!("saved filters not stored: {error:?}");
        }
    }
}

/// `readAll`: the stored presets, skipping entries that are not one and
/// conditions that are not a condition.
fn read_all(store: &impl KeyValue) -> Vec<SavedFilter> {
    let Some(raw) = store.get(STORAGE_KEY) else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let text = |key: &str| item.get(key)?.as_str().map(str::to_owned);
            let conditions = item.get("conditions").filter(|c| c.is_array())?;
            Some(SavedFilter {
                id: text("id")?,
                name: text("name")?,
                conditions: parse_conditions(conditions),
                created_at: text("createdAt").unwrap_or_default(),
                updated_at: text("updatedAt").unwrap_or_default(),
            })
        })
        .collect()
}

fn write_all(store: &mut impl KeyValue, presets: &[SavedFilter]) {
    match serde_json::to_string(presets) {
        Ok(json) => store.set(STORAGE_KEY, json),
        Err(error) => log::warn!("saved filters not serialized: {error}"),
    }
}

/// `listSavedFilters`: the presets, last updated first.
pub fn list_saved_filters(store: &impl KeyValue) -> Vec<SavedFilter> {
    let mut presets = read_all(store);
    presets.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    presets
}

/// `saveFilterPreset`: stores `conditions` under `name` (trimmed),
/// replacing the preset of the same name, ignoring case. Errors on a blank
/// name or no conditions.
pub fn save_filter_preset(
    store: &mut impl KeyValue,
    name: &str,
    conditions: &[Condition],
) -> Result<SavedFilter, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Filter name is required".into());
    }
    if conditions.is_empty() {
        return Err("Cannot save an empty filter".into());
    }
    let now = now_iso();
    let mut presets = read_all(store);
    let existing = presets
        .iter()
        .position(|p| p.name.to_lowercase() == trimmed.to_lowercase());
    let saved = match existing {
        Some(at) => {
            let updated = SavedFilter {
                name: trimmed.to_owned(),
                conditions: conditions.to_vec(),
                updated_at: now,
                ..presets[at].clone()
            };
            presets[at] = updated.clone();
            updated
        }
        None => {
            let created = SavedFilter {
                id: make_preset_id(),
                name: trimmed.to_owned(),
                conditions: conditions.to_vec(),
                created_at: now.clone(),
                updated_at: now,
            };
            presets.insert(0, created.clone());
            created
        }
    };
    write_all(store, &presets);
    Ok(saved)
}

/// `deleteSavedFilter`.
pub fn delete_saved_filter(store: &mut impl KeyValue, id: &str) {
    let kept: Vec<SavedFilter> = read_all(store).into_iter().filter(|p| p.id != id).collect();
    write_all(store, &kept);
}

/// `clonePresetConditions`: the conditions with fresh ids, so loading a
/// preset never collides with ids already in the editor.
pub fn clone_preset_conditions(conditions: &[Condition]) -> Vec<Condition> {
    let stamp = base36(millis());
    let round = APPLY_ROUND.fetch_add(1, Ordering::Relaxed);
    conditions
        .iter()
        .enumerate()
        .map(|(i, c)| Condition {
            id: format!("{}-apply-{stamp}{round}-{i}", c.id),
            ..c.clone()
        })
        .collect()
}

static APPLY_ROUND: AtomicU64 = AtomicU64::new(0);
static PRESET_COUNTER: AtomicU64 = AtomicU64::new(0);

fn millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `sf-<ms>-<suffix>`, unique within the run.
fn make_preset_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::from(d.subsec_nanos()))
        .unwrap_or(0);
    let n = PRESET_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("sf-{}-{}", base36(millis()), base36(nanos ^ (n << 32)))
}

/// `new Date().toISOString()`: UTC, milliseconds, `Z`.
fn now_iso() -> String {
    let ms = millis();
    let secs = ms / 1000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        ms % 1000
    )
}

#[cfg(test)]
mod tests {
    //! `savedFilters.test.ts`.

    use super::*;
    use crate::model::filters::{ConditionValue, Field, Op};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Memory(HashMap<String, String>);

    impl KeyValue for Memory {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
    }

    fn sample() -> Vec<Condition> {
        vec![
            Condition {
                value: Some(ConditionValue::Bool(true)),
                ..Condition::bare("c1", Field::Favorite, Op::Is)
            },
            Condition::bare("c2", Field::LocalCache, Op::NotEmpty),
        ]
    }

    #[test]
    fn saves_and_lists_named_presets() {
        let mut store = Memory::default();
        save_filter_preset(&mut store, "Remote favorites", &sample()).unwrap();
        let listed = list_saved_filters(&store);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Remote favorites");
        assert_eq!(listed[0].conditions.len(), 2);
        assert!(listed[0].id.starts_with("sf-"));
        assert!(listed[0].created_at.ends_with('Z'));
    }

    #[test]
    fn overwrites_a_preset_with_the_same_name_ignoring_case() {
        let mut store = Memory::default();
        let first = save_filter_preset(&mut store, "Mine", &sample()).unwrap();
        let replacement = vec![Condition {
            value: Some(ConditionValue::Bool(false)),
            ..Condition::bare("c3", Field::Favorite, Op::Is)
        }];
        save_filter_preset(&mut store, "mine", &replacement).unwrap();
        let listed = list_saved_filters(&store);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].conditions, replacement);
        assert_eq!(listed[0].id, first.id);
        assert_eq!(listed[0].name, "mine");
    }

    #[test]
    fn rejects_an_empty_name_or_empty_conditions() {
        let mut store = Memory::default();
        let name = save_filter_preset(&mut store, "  ", &sample()).unwrap_err();
        assert!(name.to_lowercase().contains("name"));
        let empty = save_filter_preset(&mut store, "Empty", &[]).unwrap_err();
        assert!(empty.to_lowercase().contains("empty"));
        assert!(list_saved_filters(&store).is_empty());
    }

    #[test]
    fn deletes_presets_and_clones_conditions_with_fresh_ids() {
        let mut store = Memory::default();
        let saved = save_filter_preset(&mut store, "Temp", &sample()).unwrap();
        delete_saved_filter(&mut store, &saved.id);
        assert!(list_saved_filters(&store).is_empty());

        let cloned = clone_preset_conditions(&sample());
        assert_eq!(cloned.len(), 2);
        assert_ne!(cloned[0].id, "c1");
        assert_eq!(cloned[0].field, Field::Favorite);
        assert_ne!(clone_preset_conditions(&sample())[0].id, cloned[0].id);
    }

    #[test]
    fn keeps_the_ts_storage_shape_and_skips_bad_entries() {
        let mut store = Memory::default();
        store.set(
            STORAGE_KEY,
            r#"[
                {"id":"sf-a","name":"Old","conditions":[{"id":"x","field":"favorite","op":"is","value":true},{"field":"tags","op":"bogus"}],"createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z"},
                {"id":"sf-b","name":"Newer","conditions":[],"createdAt":"2026-02-01T00:00:00.000Z","updatedAt":"2026-02-01T00:00:00.000Z"},
                {"name":"no id","conditions":[]},
                7
            ]"#
            .into(),
        );
        let listed = list_saved_filters(&store);
        let names: Vec<&str> = listed.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Newer", "Old"]);
        assert_eq!(listed[1].conditions.len(), 1);

        save_filter_preset(&mut store, "Fresh", &sample()).unwrap();
        let raw: Value = serde_json::from_str(&store.get(STORAGE_KEY).unwrap()).unwrap();
        let first = &raw[0];
        assert_eq!(first["name"], "Fresh");
        assert!(first["createdAt"].is_string() && first["updatedAt"].is_string());
        assert_eq!(first["conditions"][0]["field"], "favorite");
        assert_eq!(list_saved_filters(&store)[0].name, "Fresh");

        store.set(STORAGE_KEY, "not json".into());
        assert!(list_saved_filters(&store).is_empty());
    }

    #[test]
    fn timestamps_are_iso_utc() {
        let now = now_iso();
        assert_eq!(now.len(), "2026-12-02T00:00:00.000Z".len());
        assert!(now.starts_with("20"));
        assert_eq!(&now[10..11], "T");
    }
}
