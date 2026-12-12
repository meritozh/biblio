use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(PartialEq, Debug, Serialize, Deserialize, FromRow, Clone)]
pub struct Prompt {
    pub id: i64,
    pub name: String,
    pub content: String,
    /// Legacy free-text label, kept for back-compat with rows written
    /// before the schema-slug refactor. The active discriminator is
    /// `(schema_slug, step)`.
    pub category: Option<String>,
    /// Legacy mime_group column. Kept readable for one release while
    /// callers migrate to `schema_slug`; will be dropped in a follow-up
    /// migration.
    pub mime_group: String,
    /// Built-in schema slug (`'novel'` / `'comic'`). Mirrors
    /// `Category.schema_slug` and is the active key for prompt lookup.
    pub schema_slug: Option<String>,
    /// Pipeline step the prompt feeds. Novel: `'filename'`, `'content'`.
    /// Comic: `'filename'`, `'cover_pick'`, `'filename_folder'`.
    pub step: String,
    pub is_default: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PromptCreate {
    pub name: String,
    pub content: String,
    pub schema_slug: String,
    pub step: String,
}

const PROMPT_SELECT_BY_ID: &str = "SELECT id, name, content, category, mime_group, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE id = ?";

/// Validate that `step` is a prompt step of the category `slug`
/// (`crate::category`). Non-LLM steps (e.g. `vndb`, a deterministic API
/// lookup) take no prompt — a stored one would silently never run.
fn validate_slug_step(slug: &str, step: &str) -> Result<(), String> {
    if crate::category::by_slug(slug).is_some_and(|c| c.prompt_steps().any(|s| s.key == step)) {
        Ok(())
    } else {
        Err("INVALID_PROMPT_SCHEMA_STEP".to_string())
    }
}

/// Map a schema slug back to a legacy mime_group value. Used during
/// INSERT/UPDATE so the legacy column we keep around for one release
/// stays consistent with the new row. Custom schemas store their own
/// slug — the column is read by nothing on this build, it just needs
/// to be non-NULL and stable.
fn legacy_mime_group(slug: &str, step: &str) -> String {
    match (slug, step) {
        ("novel", _) => "text".to_string(),
        ("comic", "filename_folder") => "image_folder".to_string(),
        ("comic", _) => "archive".to_string(),
        ("galgame", _) => "game".to_string(),
        (other, _) => other.to_string(),
    }
}

fn legacy_category_label(slug: &str, step: &str) -> String {
    // Pre-v3 callers stored 'filename' / 'content' in `category` for
    // novel/text steps; preserve that exact token there. Comic and
    // image_folder rows use `<group>_<step>` to avoid collision.
    match slug {
        "novel" => step.to_string(),
        other => format!("{}_{}", legacy_mime_group(other, step), step),
    }
}

/// Fetch the content of the currently-active prompt for a given
/// (schema_slug, step) pair. Used by `llm.rs` to build preambles.
pub async fn prompt_get_active(
    pool: &sqlx::SqlitePool,
    schema_slug: &str,
    step: &str,
) -> Result<String, String> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT content FROM prompts WHERE schema_slug = ? AND step = ? AND is_default = 1 LIMIT 1",
    )
    .bind(schema_slug)
    .bind(step)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    row.map(|(c,)| c)
        .ok_or_else(|| format!("NO_ACTIVE_PROMPT: {}/{}", schema_slug, step))
}

pub async fn prompt_list(
    app: crate::Library,
    schema_slug: Option<String>,
    step: Option<String>,
) -> Result<Vec<Prompt>, String> {
    let pool = app.pool.clone();

    let prompts: Vec<Prompt> = match (schema_slug.as_deref(), step.as_deref()) {
        (Some(slug), Some(s)) => sqlx::query_as(
            "SELECT id, name, content, category, mime_group, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE schema_slug = ? AND step = ? ORDER BY created_at DESC",
        )
        .bind(slug)
        .bind(s)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        (Some(slug), None) => sqlx::query_as(
            "SELECT id, name, content, category, mime_group, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE schema_slug = ? ORDER BY step, created_at DESC",
        )
        .bind(slug)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        _ => sqlx::query_as(
            "SELECT id, name, content, category, mime_group, schema_slug, step, is_default, created_at, updated_at FROM prompts ORDER BY schema_slug, step, created_at DESC",
        )
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
    };

    Ok(prompts)
}

pub async fn prompt_create(app: crate::Library, payload: PromptCreate) -> Result<Prompt, String> {
    let pool = app.pool.clone();

    validate_slug_step(&payload.schema_slug, &payload.step)?;
    let slug = payload.schema_slug.trim().to_ascii_lowercase();
    let legacy_group = legacy_mime_group(&slug, &payload.step);
    let legacy_category = legacy_category_label(&slug, &payload.step);

    let id = sqlx::query(
        "INSERT INTO prompts (name, content, category, mime_group, schema_slug, step, is_default) VALUES (?, ?, ?, ?, ?, ?, 0)",
    )
    .bind(&payload.name)
    .bind(&payload.content)
    .bind(&legacy_category)
    .bind(&legacy_group)
    .bind(&slug)
    .bind(&payload.step)
    .execute(&pool)
    .await
    .map_err(|e| e.to_string())?
    .last_insert_rowid();

    let prompt: Prompt = sqlx::query_as(PROMPT_SELECT_BY_ID)
        .bind(id)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(prompt)
}

pub async fn prompt_update(
    app: crate::Library,
    id: i64,
    payload: PromptCreate,
) -> Result<Prompt, String> {
    let pool = app.pool.clone();

    validate_slug_step(&payload.schema_slug, &payload.step)?;
    let slug = payload.schema_slug.trim().to_ascii_lowercase();
    let legacy_group = legacy_mime_group(&slug, &payload.step);
    let legacy_category = legacy_category_label(&slug, &payload.step);

    sqlx::query(
        "UPDATE prompts SET name = ?, content = ?, category = ?, mime_group = ?, schema_slug = ?, step = ?, updated_at = datetime('now') WHERE id = ?",
    )
    .bind(&payload.name)
    .bind(&payload.content)
    .bind(&legacy_category)
    .bind(&legacy_group)
    .bind(&slug)
    .bind(&payload.step)
    .bind(id)
    .execute(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let prompt: Prompt = sqlx::query_as(PROMPT_SELECT_BY_ID)
        .bind(id)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(prompt)
}

pub async fn prompt_delete(app: crate::Library, id: i64) -> Result<(), String> {
    let pool = app.pool.clone();

    let is_default: bool = sqlx::query_scalar("SELECT is_default FROM prompts WHERE id = ?")
        .bind(id)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;

    if is_default {
        return Err("Cannot delete the default prompt".to_string());
    }

    sqlx::query("DELETE FROM prompts WHERE id = ?")
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// Per-(schema_slug, step) default switching: clears the active flag on
/// any sibling in the same slug + step, then marks `id` active.
pub async fn set_default_impl(pool: &sqlx::SqlitePool, id: i64) -> Result<Prompt, String> {
    let target: Option<(Option<String>, String)> =
        sqlx::query_as("SELECT schema_slug, step FROM prompts WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;

    let (slug_opt, step) = target.ok_or_else(|| "PROMPT_NOT_FOUND".to_string())?;
    // Legacy rows written before schema_slug existed may have it NULL. Refuse
    // to flip the active prompt for those — they need to be edited (the
    // update path will populate the column) before they can be activated.
    let slug = slug_opt.ok_or_else(|| "PROMPT_MISSING_SCHEMA_SLUG".to_string())?;
    validate_slug_step(&slug, &step)?;

    sqlx::query(
        "UPDATE prompts SET is_default = 0 WHERE schema_slug = ? AND step = ? AND is_default = 1",
    )
    .bind(&slug)
    .bind(&step)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query("UPDATE prompts SET is_default = 1, updated_at = datetime('now') WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query_as(PROMPT_SELECT_BY_ID)
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())
}

pub async fn prompt_set_default(app: crate::Library, id: i64) -> Result<Prompt, String> {
    let pool = app.pool.clone();
    set_default_impl(&pool, id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_slug_step_accepts_known_pairs() {
        for (slug, step) in [
            ("novel", "filename"),
            ("novel", "content"),
            ("comic", "filename"),
            ("comic", "cover_pick"),
            ("comic", "filename_folder"),
            ("galgame", "filename"),
        ] {
            assert!(validate_slug_step(slug, step).is_ok(), "{slug}/{step}");
        }
    }

    #[test]
    fn validate_slug_step_rejects_unknown() {
        // Retired with the category reclassify feature; vndb takes no prompt.
        for (slug, step) in [
            ("novel", "cover_pick"),
            ("manga", "filename"),
            ("novel", "category_reanalyze"),
            ("galgame", "vndb"),
        ] {
            assert_eq!(
                validate_slug_step(slug, step).unwrap_err(),
                "INVALID_PROMPT_SCHEMA_STEP",
                "{slug}/{step}"
            );
        }
    }

    #[test]
    fn legacy_mime_group_routes_filename_folder_to_image_folder() {
        assert_eq!(legacy_mime_group("novel", "filename"), "text");
        assert_eq!(legacy_mime_group("comic", "filename"), "archive");
        assert_eq!(legacy_mime_group("comic", "cover_pick"), "archive");
        assert_eq!(
            legacy_mime_group("comic", "filename_folder"),
            "image_folder"
        );
        // Custom schemas keep their own slug in the legacy column.
        assert_eq!(legacy_mime_group("podcast", "filename"), "podcast");
    }

    #[test]
    fn legacy_category_label_preserves_text_step_for_back_compat() {
        assert_eq!(legacy_category_label("novel", "filename"), "filename");
        assert_eq!(legacy_category_label("novel", "content"), "content");
        assert_eq!(
            legacy_category_label("comic", "filename"),
            "archive_filename"
        );
        assert_eq!(
            legacy_category_label("comic", "filename_folder"),
            "image_folder_filename_folder"
        );
    }
}
