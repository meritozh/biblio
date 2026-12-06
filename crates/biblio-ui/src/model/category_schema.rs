//! `src/lib/categorySchema.ts`: what a category's schema decides at
//! render time (form sections, card fields, accepted extensions, prompt
//! steps), derived from the definitions `schema_list` returned.
//!
//! The TS module read the global `schemaStore`; here every function takes
//! the definitions (`AppState.schemas`) explicitly. Before they load
//! (an empty list), readers fall back to [`builtin_fallback`], the static
//! copy of the migration-v6 seeds, as TS did before `loadSchemas()`.

use biblio_core::commands::{
    Category,
    schemas::{SchemaDefinition, SchemaFieldRow, SchemaPipelineStepRow, SchemaRow},
};
use std::sync::OnceLock;

use super::types::SortKey;

/// `FormFieldKey`: the built-in form sections with dedicated widgets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum FormFieldKey {
    DisplayName,
    Category,
    Authors,
    Tags,
    Progress,
    Cover,
    Volume,
}

impl FormFieldKey {
    /// The `field_key` string, or `None` for a key without a built-in
    /// widget (`FORM_FIELD_KEYS.has`).
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "display_name" => Self::DisplayName,
            "category" => Self::Category,
            "authors" => Self::Authors,
            "tags" => Self::Tags,
            "progress" => Self::Progress,
            "cover" => Self::Cover,
            "volume" => Self::Volume,
            _ => return None,
        })
    }
}

/// `CardFieldKey`: the sections a file card shows under its title.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum CardFieldKey {
    Authors,
    Tags,
    Progress,
}

impl CardFieldKey {
    /// `CARD_FIELD_KEYS.has`.
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "authors" => Self::Authors,
            "tags" => Self::Tags,
            "progress" => Self::Progress,
            _ => return None,
        })
    }
}

/// `CategorySchema`: the render-time view of one schema.
#[derive(Clone, PartialEq, Debug)]
pub struct CategorySchema {
    pub slug: String,
    /// Built-in form sections, in render order.
    pub form_fields: Vec<FormFieldKey>,
    /// Card sections under the title, in order.
    pub card_fields: Vec<CardFieldKey>,
    /// Lowercased extensions without the dot.
    pub accepted_extensions: Vec<String>,
    /// Every form-visible field, built-in and custom, in order.
    pub field_defs: Vec<SchemaFieldRow>,
}

/// `normalizeDefinition` (`schemaBridge.ts`): the schema's extensions,
/// parsed from the stored JSON array. Malformed JSON gives none.
pub fn accepted_extensions(def: &SchemaDefinition) -> Vec<String> {
    parse_extensions(&def.schema.accepted_extensions)
}

fn parse_extensions(raw: &str) -> Vec<String> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn field(
    id: i64,
    schema: &str,
    key: &str,
    label: &str,
    card_visible: bool,
    order: i64,
) -> SchemaFieldRow {
    SchemaFieldRow {
        id,
        schema_id: schema.into(),
        field_key: key.into(),
        semantic: Some(key.into()),
        field_type: "builtin".into(),
        label: label.into(),
        options: None,
        form_visible: true,
        card_visible,
        sortable: false,
        filterable: false,
        required: false,
        order_index: order,
    }
}

fn step(id: i64, schema: &str, key: &str, label: &str, order: i64) -> SchemaPipelineStepRow {
    SchemaPipelineStepRow {
        id,
        schema_id: schema.into(),
        step_key: key.into(),
        label: label.into(),
        enabled: true,
        order_index: order,
    }
}

fn definition(
    id: &str,
    name: &str,
    extensions: &str,
    sort_order: i64,
    fields: Vec<SchemaFieldRow>,
    pipeline_steps: Vec<SchemaPipelineStepRow>,
) -> SchemaDefinition {
    SchemaDefinition {
        schema: SchemaRow {
            id: id.into(),
            name: name.into(),
            icon: None,
            description: None,
            accepted_extensions: extensions.into(),
            pipeline_template: id.into(),
            is_builtin: true,
            sort_order,
            created_at: String::new(),
            updated_at: String::new(),
        },
        fields,
        pipeline_steps,
    }
}

/// `BUILTIN_FALLBACK`: the migration-v6 seeds (novel, comic, galgame) with
/// migration v7's galgame `vndb` step.
pub fn builtin_fallback() -> &'static [SchemaDefinition] {
    static FALLBACK: OnceLock<Vec<SchemaDefinition>> = OnceLock::new();
    FALLBACK.get_or_init(|| {
        vec![
            definition(
                "novel",
                "Novel",
                r#"["txt"]"#,
                0,
                vec![
                    field(-1, "novel", "display_name", "Display Name", false, 0),
                    field(-2, "novel", "category", "Category", false, 1),
                    field(-3, "novel", "authors", "Authors", true, 2),
                    field(-4, "novel", "tags", "Tags", false, 3),
                    field(-5, "novel", "progress", "Progress", false, 4),
                ],
                vec![
                    step(-1, "novel", "filename", "Filename extraction", 0),
                    step(-2, "novel", "content", "Content analysis", 1),
                ],
            ),
            definition(
                "comic",
                "Comic",
                r#"["cbz","zip","cbr","rar","cb7","cbt","tar"]"#,
                1,
                vec![
                    field(-6, "comic", "display_name", "Display Name", false, 0),
                    field(-7, "comic", "category", "Category", false, 1),
                    field(-8, "comic", "authors", "Authors", true, 2),
                    field(-9, "comic", "cover", "Cover", false, 3),
                ],
                vec![
                    step(-3, "comic", "filename", "Filename extraction", 0),
                    step(-4, "comic", "cover_pick", "Cover detection", 1),
                    step(
                        -5,
                        "comic",
                        "filename_folder",
                        "Folder filename extraction",
                        2,
                    ),
                ],
            ),
            definition(
                "galgame",
                "Galgame",
                r#"["zip","7z","rar"]"#,
                2,
                vec![
                    field(-10, "galgame", "display_name", "Display Name", false, 0),
                    field(-11, "galgame", "category", "Category", false, 1),
                    field(-12, "galgame", "authors", "Authors", true, 2),
                    field(-13, "galgame", "cover", "Cover", false, 3),
                ],
                vec![
                    step(-6, "galgame", "filename", "Filename extraction", 0),
                    step(-14, "galgame", "vndb", "VNDB metadata lookup", 1),
                ],
            ),
        ]
    })
}

/// `definitions`: the loaded definitions, or the built-in copy while none
/// have loaded.
pub fn definitions(schemas: &[SchemaDefinition]) -> &[SchemaDefinition] {
    if schemas.is_empty() {
        builtin_fallback()
    } else {
        schemas
    }
}

/// `allSchemas`: every definition, in `sort_order`.
pub fn all_schemas(schemas: &[SchemaDefinition]) -> &[SchemaDefinition] {
    definitions(schemas)
}

/// `schemaDefBySlug`.
pub fn schema_def_by_slug<'a>(
    schemas: &'a [SchemaDefinition],
    slug: Option<&str>,
) -> Option<&'a SchemaDefinition> {
    let slug = slug?;
    definitions(schemas).iter().find(|d| d.schema.id == slug)
}

/// `schemaLabel`: the schema's name, else the raw slug, else empty.
pub fn schema_label(schemas: &[SchemaDefinition], slug: Option<&str>) -> String {
    schema_def_by_slug(schemas, slug)
        .map(|d| d.schema.name.clone())
        .or_else(|| slug.map(str::to_owned))
        .unwrap_or_default()
}

/// One enabled prompt step: `{ step, label }`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PromptStepEntry {
    /// `PromptStep`: `filename`, `content`, `cover_pick`, `filename_folder`.
    pub step: String,
    pub label: String,
}

/// `PROMPTABLE_STEPS`: the steps that consume an LLM prompt, as the core's
/// `commands/prompts.rs` has them. Other steps (`vndb`, a deterministic API
/// lookup) toggle in the schema editor but get no prompt slot.
pub const PROMPTABLE_STEPS: &[&str] = &["filename", "content", "cover_pick", "filename_folder"];

/// `promptStepsFor`: the schema's enabled promptable steps in order;
/// unknown slugs have none.
pub fn prompt_steps_for(schemas: &[SchemaDefinition], slug: Option<&str>) -> Vec<PromptStepEntry> {
    let Some(def) = schema_def_by_slug(schemas, slug) else {
        return Vec::new();
    };
    def.pipeline_steps
        .iter()
        .filter(|s| s.enabled && PROMPTABLE_STEPS.contains(&s.step_key.as_str()))
        .map(|s| PromptStepEntry {
            step: s.step_key.clone(),
            label: s.label.clone(),
        })
        .collect()
}

/// `schemaStepEnabled`: whether the schema has `step` enabled. Drives what
/// is not a backend node, such as the import review's VNDB panel. Unknown
/// slugs and steps answer false.
pub fn schema_step_enabled(schemas: &[SchemaDefinition], slug: Option<&str>, step: &str) -> bool {
    schema_def_by_slug(schemas, slug).is_some_and(|def| {
        def.pipeline_steps
            .iter()
            .any(|s| s.step_key == step && s.enabled)
    })
}

/// `toCategorySchema`.
pub fn to_category_schema(def: &SchemaDefinition) -> CategorySchema {
    let mut sorted = def.fields.clone();
    sorted.sort_by_key(|f| f.order_index);
    CategorySchema {
        slug: def.schema.id.clone(),
        form_fields: sorted
            .iter()
            .filter(|f| f.form_visible)
            .filter_map(|f| FormFieldKey::parse(&f.field_key))
            .collect(),
        card_fields: sorted
            .iter()
            .filter(|f| f.card_visible)
            .filter_map(|f| CardFieldKey::parse(&f.field_key))
            .collect(),
        accepted_extensions: accepted_extensions(def),
        field_defs: sorted.into_iter().filter(|f| f.form_visible).collect(),
    }
}

/// `defaultSchemaSlug`: the first definition's slug, else `novel`.
fn default_schema_slug(schemas: &[SchemaDefinition]) -> String {
    definitions(schemas)
        .first()
        .map(|d| d.schema.id.clone())
        .unwrap_or_else(|| "novel".into())
}

/// `coerceSchemaSlug`: a known slug as is, anything else the default.
pub fn coerce_schema_slug(schemas: &[SchemaDefinition], raw: Option<&str>) -> String {
    match raw {
        Some(raw) if definitions(schemas).iter().any(|d| d.schema.id == raw) => raw.to_owned(),
        _ => default_schema_slug(schemas),
    }
}

/// `schemaBySlug`: the schema, or the default one for an unknown slug.
pub fn schema_by_slug(schemas: &[SchemaDefinition], slug: Option<&str>) -> CategorySchema {
    let default_slug = default_schema_slug(schemas);
    let def = schema_def_by_slug(schemas, slug)
        .or_else(|| schema_def_by_slug(schemas, Some(&default_slug)))
        .unwrap_or(&builtin_fallback()[0]);
    to_category_schema(def)
}

/// `defaultSchema`.
pub fn default_schema(schemas: &[SchemaDefinition]) -> CategorySchema {
    schema_by_slug(schemas, Some(&default_schema_slug(schemas)))
}

/// `schemaForCategory`: the category's schema, the default without one.
pub fn schema_for_category(
    schemas: &[SchemaDefinition],
    category: Option<&Category>,
) -> CategorySchema {
    match category {
        None => default_schema(schemas),
        Some(c) => schema_by_slug(schemas, Some(&c.schema_slug)),
    }
}

/// `schemaForCategoryId`.
pub fn schema_for_category_id(
    schemas: &[SchemaDefinition],
    category_id: Option<i64>,
    categories: &[Category],
) -> CategorySchema {
    let Some(id) = category_id else {
        return default_schema(schemas);
    };
    schema_for_category(schemas, categories.iter().find(|c| c.id == id))
}

/// The lowercased text after the last `.` (the whole name without one), as
/// TS's `split('.').pop()` read it.
fn extension_of(path: &str) -> String {
    path.rsplit('.').next().unwrap_or("").to_lowercase()
}

/// `schemaForPath`: the first schema (lowest `sort_order`) whose
/// extensions include the path's, else `None`.
pub fn schema_for_path(schemas: &[SchemaDefinition], path: Option<&str>) -> Option<CategorySchema> {
    let ext = extension_of(path.unwrap_or(""));
    definitions(schemas)
        .iter()
        .find(|d| accepted_extensions(d).contains(&ext))
        .map(to_category_schema)
}

/// `isImportable`: whether any schema accepts the path's extension.
pub fn is_importable(schemas: &[SchemaDefinition], path: Option<&str>) -> bool {
    schema_for_path(schemas, path).is_some()
}

/// `defaultCategoryIdForSchema`: the first category using the schema.
pub fn default_category_id_for_schema(
    schemas: &[SchemaDefinition],
    slug: &str,
    categories: &[Category],
) -> Option<i64> {
    categories
        .iter()
        .find(|c| coerce_schema_slug(schemas, Some(&c.schema_slug)) == slug)
        .map(|c| c.id)
}

/// A filterable custom field: `{ key, label }`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CustomFilterField {
    pub key: String,
    pub label: String,
}

/// `customSortOptions` / `customFilterFields` (`FileListHeaderConnected`):
/// the custom fields of the selected category's schema (of every schema
/// when none is selected) that are sortable, as `field:<key>` sort
/// options, and filterable, each key once.
pub fn custom_sort_and_filter_fields(
    schemas: &[SchemaDefinition],
    categories: &[Category],
    selected_category_id: Option<i64>,
) -> (Vec<(SortKey, String)>, Vec<CustomFilterField>) {
    let category = selected_category_id.and_then(|id| categories.iter().find(|c| c.id == id));
    let mut sort_options: Vec<(SortKey, String)> = Vec::new();
    let mut filter_fields: Vec<CustomFilterField> = Vec::new();
    let defs = schemas
        .iter()
        .filter(|d| category.is_none_or(|c| d.schema.id == c.schema_slug));
    for def in defs {
        for f in def.fields.iter().filter(|f| f.semantic.is_none()) {
            let sort_key = SortKey::Field(f.field_key.clone());
            if f.sortable && !sort_options.iter().any(|(k, _)| *k == sort_key) {
                sort_options.push((sort_key, f.label.clone()));
            }
            if f.filterable && !filter_fields.iter().any(|x| x.key == f.field_key) {
                filter_fields.push(CustomFilterField {
                    key: f.field_key.clone(),
                    label: f.label.clone(),
                });
            }
        }
    }
    (sort_options, filter_fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(id: i64, slug: &str) -> Category {
        Category {
            id,
            name: format!("c{id}"),
            description: None,
            icon: None,
            is_default: false,
            folder_name: None,
            schema_slug: slug.into(),
            view_config: None,
            created_at: String::new(),
        }
    }

    fn custom_schema() -> SchemaDefinition {
        let mut rating = field(10, "manga", "rating", "Rating", true, 1);
        rating.semantic = None;
        rating.field_type = "rating".into();
        rating.sortable = true;
        rating.filterable = true;
        let mut hidden = field(11, "manga", "notes", "Notes", false, 2);
        hidden.semantic = None;
        hidden.form_visible = false;
        hidden.filterable = true;
        let mut steps = vec![step(1, "manga", "filename", "Filename extraction", 0)];
        steps.push(SchemaPipelineStepRow {
            enabled: false,
            ..step(2, "manga", "cover_pick", "Cover detection", 1)
        });
        definition(
            "manga",
            "Manga",
            r#"["CBZ-not-lowercased","mobi"]"#,
            0,
            vec![hidden, rating, field(12, "manga", "tags", "Tags", true, 0)],
            steps,
        )
    }

    #[test]
    fn falls_back_to_the_builtin_seeds_before_load() {
        let none: &[SchemaDefinition] = &[];
        assert_eq!(all_schemas(none).len(), 3);
        assert_eq!(schema_label(none, Some("comic")), "Comic");
        assert_eq!(schema_label(none, Some("unknown")), "unknown");
        assert_eq!(schema_label(none, None), "");
        let novel = schema_by_slug(none, Some("novel"));
        assert_eq!(
            novel.form_fields,
            [
                FormFieldKey::DisplayName,
                FormFieldKey::Category,
                FormFieldKey::Authors,
                FormFieldKey::Tags,
                FormFieldKey::Progress
            ]
        );
        assert_eq!(novel.card_fields, [CardFieldKey::Authors]);
        assert_eq!(novel.accepted_extensions, ["txt"]);
        assert_eq!(
            prompt_steps_for(none, Some("comic"))
                .iter()
                .map(|s| s.step.as_str())
                .collect::<Vec<_>>(),
            ["filename", "cover_pick", "filename_folder"]
        );
        assert!(prompt_steps_for(none, Some("nope")).is_empty());
    }

    #[test]
    fn vndb_is_a_toggleable_step_without_a_prompt() {
        let none: &[SchemaDefinition] = &[];
        // The fallback carries migration v7's galgame step.
        assert!(schema_step_enabled(none, Some("galgame"), "vndb"));
        assert!(!schema_step_enabled(none, Some("comic"), "vndb"));
        assert!(!schema_step_enabled(none, Some("nope"), "vndb"));
        assert!(!schema_step_enabled(none, None, "vndb"));
        assert_eq!(
            prompt_steps_for(none, Some("galgame"))
                .iter()
                .map(|s| s.step.as_str())
                .collect::<Vec<_>>(),
            ["filename"]
        );

        let mut galgame = builtin_fallback()[2].clone();
        galgame
            .pipeline_steps
            .iter_mut()
            .filter(|s| s.step_key == "vndb")
            .for_each(|s| s.enabled = false);
        let loaded = vec![galgame];
        assert!(!schema_step_enabled(&loaded, Some("galgame"), "vndb"));
        assert!(schema_step_enabled(&loaded, Some("galgame"), "filename"));
    }

    #[test]
    fn routes_paths_by_extension_lowest_sort_order_first() {
        let none: &[SchemaDefinition] = &[];
        assert_eq!(
            schema_for_path(none, Some("/a/B.TXT")).unwrap().slug,
            "novel"
        );
        // zip is in comic (1) and galgame (2): comic wins.
        assert_eq!(schema_for_path(none, Some("x.zip")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(none, Some("x.cb7")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(none, Some("x.cbt")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(none, Some("x.tar")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(none, Some("x.7z")).unwrap().slug, "galgame");
        assert!(is_importable(none, Some("x.cb7")));
        assert!(is_importable(none, Some("x.cbt")));
        assert!(is_importable(none, Some("x.tar")));
        assert!(!is_importable(none, Some("x.pdf")));
        assert!(!is_importable(none, None));
        assert!(is_importable(none, Some("txt")));
    }

    #[test]
    fn unknown_slugs_coerce_to_the_first_schema() {
        let none: &[SchemaDefinition] = &[];
        assert_eq!(coerce_schema_slug(none, Some("comic")), "comic");
        assert_eq!(coerce_schema_slug(none, Some("gone")), "novel");
        assert_eq!(coerce_schema_slug(none, None), "novel");
        assert_eq!(schema_by_slug(none, Some("gone")).slug, "novel");
        assert_eq!(schema_for_category(none, None).slug, "novel");
        let cats = [category(1, "comic"), category(2, "gone")];
        assert_eq!(schema_for_category_id(none, Some(1), &cats).slug, "comic");
        assert_eq!(schema_for_category_id(none, Some(9), &cats).slug, "novel");
        assert_eq!(
            default_category_id_for_schema(none, "comic", &cats),
            Some(1)
        );
        assert_eq!(
            default_category_id_for_schema(none, "novel", &cats),
            Some(2)
        );
        assert_eq!(default_category_id_for_schema(none, "galgame", &cats), None);
    }

    #[test]
    fn projects_loaded_definitions_in_field_order() {
        let schemas = vec![custom_schema()];
        assert_eq!(default_schema(&schemas).slug, "manga");
        let s = schema_by_slug(&schemas, Some("manga"));
        assert_eq!(s.form_fields, [FormFieldKey::Tags]);
        assert_eq!(s.card_fields, [CardFieldKey::Tags]);
        assert_eq!(
            s.field_defs
                .iter()
                .map(|f| f.field_key.as_str())
                .collect::<Vec<_>>(),
            ["tags", "rating"]
        );
        assert_eq!(prompt_steps_for(&schemas, Some("manga")).len(), 1);
        // Loaded definitions replace the fallback entirely.
        assert!(schema_def_by_slug(&schemas, Some("novel")).is_none());
        assert!(is_importable(&schemas, Some("a.mobi")));
    }

    #[test]
    fn malformed_extensions_read_as_none() {
        assert!(parse_extensions("not json").is_empty());
        assert_eq!(parse_extensions(r#"["a",1,"b"]"#), ["a", "b"]);
    }

    #[test]
    fn collects_custom_sort_and_filter_fields() {
        let mut schemas = builtin_fallback().to_vec();
        schemas.push(custom_schema());
        let cats = [category(1, "manga"), category(2, "novel")];
        let (sorts, filters) = custom_sort_and_filter_fields(&schemas, &cats, Some(1));
        assert_eq!(
            sorts,
            [(SortKey::Field("rating".into()), "Rating".to_owned())]
        );
        assert_eq!(
            filters.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            ["notes", "rating"]
        );
        let (sorts, filters) = custom_sort_and_filter_fields(&schemas, &cats, Some(2));
        assert!(sorts.is_empty() && filters.is_empty());
        let (sorts, _) = custom_sort_and_filter_fields(&schemas, &cats, None);
        assert_eq!(sorts.len(), 1);
    }
}
