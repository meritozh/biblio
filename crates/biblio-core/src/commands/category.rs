//! The library's categories. Migration 13 fixes them to one row per
//! built-in kind (`categories.schema_slug` is unique); the rows anchor
//! `files.category_id` and remember each category's last view. They are
//! not created, renamed or deleted at runtime.

use crate::Library;
use crate::commands::*;

macro_rules! category_select {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, description, icon, is_default, folder_name, schema_slug, view_config, created_at FROM categories ",
            $tail
        )
    };
}

/// Every category, in the order of `crate::category::ALL`.
pub async fn category_list(app: Library) -> Result<Vec<Category>, String> {
    let pool = app.pool.clone();
    let mut categories: Vec<Category> = sqlx::query_as(category_select!("ORDER BY id"))
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?;
    categories.sort_by_key(|c| {
        crate::category::ALL
            .iter()
            .position(|s| s.slug == c.schema_slug)
            .unwrap_or(usize::MAX)
    });
    Ok(categories)
}

pub async fn category_get(app: Library, id: i64) -> Result<Category, String> {
    let pool = app.pool.clone();
    sqlx::query_as(category_select!("WHERE id = ?"))
        .bind(id)
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("CATEGORY_NOT_FOUND".to_string())
}

/// The category of a kind (`novel`, `comic`, `galgame`).
pub async fn category_for_slug(app: Library, slug: String) -> Result<Category, String> {
    let pool = app.pool.clone();
    sqlx::query_as(category_select!("WHERE schema_slug = lower(?)"))
        .bind(slug.trim())
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("CATEGORY_NOT_FOUND".to_string())
}

/// Store the category's remembered view (`CategoryViewConfig` JSON, owned
/// by the UI). `None` or a blank string clears it; malformed JSON is
/// rejected.
pub async fn category_view_config_set(
    app: Library,
    id: i64,
    view_config: Option<String>,
) -> Result<(), String> {
    let pool = app.pool.clone();
    let normalized = normalize_view_config(view_config)?;
    let updated = sqlx::query("UPDATE categories SET view_config = ? WHERE id = ?")
        .bind(&normalized)
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;
    if updated.rows_affected() == 0 {
        return Err("CATEGORY_NOT_FOUND".to_string());
    }
    Ok(())
}

/// Coerce blank-string and whitespace-only payloads to NULL so the DB
/// column stays clean, and reject malformed JSON early. The frontend
/// owns the shape; we just confirm it parses.
fn normalize_view_config(raw: Option<String>) -> Result<Option<String>, String> {
    match raw {
        Some(s) if !s.trim().is_empty() => {
            serde_json::from_str::<serde_json::Value>(&s)
                .map_err(|e| format!("INVALID_VIEW_CONFIG_JSON: {e}"))?;
            Ok(Some(s))
        }
        _ => Ok(None),
    }
}
