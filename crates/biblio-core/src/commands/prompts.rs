use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(PartialEq, Debug, Serialize, Deserialize, FromRow, Clone)]
pub struct Prompt {
    pub id: i64,
    pub name: String,
    pub content: String,
    /// The slug of the category (`crate::category::Spec`) the prompt
    /// belongs to; with `step`, the key for prompt lookup.
    pub schema_slug: String,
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

const PROMPT_SELECT_BY_ID: &str = "SELECT id, name, content, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE id = ?";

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
            "SELECT id, name, content, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE schema_slug = ? AND step = ? ORDER BY created_at DESC",
        )
        .bind(slug)
        .bind(s)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        (Some(slug), None) => sqlx::query_as(
            "SELECT id, name, content, schema_slug, step, is_default, created_at, updated_at FROM prompts WHERE schema_slug = ? ORDER BY step, created_at DESC",
        )
        .bind(slug)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        _ => sqlx::query_as(
            "SELECT id, name, content, schema_slug, step, is_default, created_at, updated_at FROM prompts ORDER BY schema_slug, step, created_at DESC",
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

    let id = sqlx::query(
        "INSERT INTO prompts (name, content, schema_slug, step, is_default) VALUES (?, ?, ?, ?, 0)",
    )
    .bind(&payload.name)
    .bind(&payload.content)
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

    sqlx::query(
        "UPDATE prompts SET name = ?, content = ?, schema_slug = ?, step = ?, updated_at = datetime('now') WHERE id = ?",
    )
    .bind(&payload.name)
    .bind(&payload.content)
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
    let target: Option<(String, String)> =
        sqlx::query_as("SELECT schema_slug, step FROM prompts WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;

    let (slug, step) = target.ok_or_else(|| "PROMPT_NOT_FOUND".to_string())?;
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
}
