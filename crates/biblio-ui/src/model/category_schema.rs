//! `src/lib/categorySchema.ts`: what a category decides at render time
//! (form sections, card fields, accepted extensions, prompt steps), read
//! from the categories `biblio_core::category` defines in code.

use biblio_core::{
    category::{self, Builtin, Field, FieldKind, Spec},
    commands::Category,
};

use super::types::SortKey;

/// `FormFieldKey`: the built-in form sections with dedicated widgets.
pub type FormFieldKey = Builtin;

/// `CardFieldKey`: the sections a file card shows under its title.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum CardFieldKey {
    Authors,
    Tags,
    Progress,
}

impl CardFieldKey {
    /// The card section of a field, if it has one.
    fn of(field: &Field) -> Option<Self> {
        Some(match field.kind {
            FieldKind::Builtin(Builtin::Authors) => Self::Authors,
            FieldKind::Builtin(Builtin::Tags) => Self::Tags,
            FieldKind::Builtin(Builtin::Progress) => Self::Progress,
            _ => return None,
        })
    }
}

/// `CategorySchema`: the render-time view of one category.
#[derive(Clone, PartialEq, Debug)]
pub struct CategorySchema {
    pub slug: String,
    /// Built-in form sections, in render order.
    pub form_fields: Vec<FormFieldKey>,
    /// Card sections under the title, in order.
    pub card_fields: Vec<CardFieldKey>,
    /// Lowercased extensions without the dot.
    pub accepted_extensions: Vec<String>,
    /// Every field, built-in and value, in form order.
    pub field_defs: Vec<Field>,
}

/// Every category, in sidebar order.
pub fn all_schemas() -> &'static [&'static Spec] {
    category::ALL
}

/// `schemaLabel`: the category's label, else the raw slug, else empty.
pub fn schema_label(slug: Option<&str>) -> String {
    slug.map(|s| {
        category::by_slug(s)
            .map(|c| c.label.to_owned())
            .unwrap_or_else(|| s.to_owned())
    })
    .unwrap_or_default()
}

/// One prompt step: `{ step, label }`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PromptStepEntry {
    /// `PromptStep`: `filename`, `content`, `cover_pick`, `filename_folder`.
    pub step: String,
    pub label: String,
}

/// `promptStepsFor`: the category's prompt steps in order; unknown slugs
/// have none.
pub fn prompt_steps_for(slug: Option<&str>) -> Vec<PromptStepEntry> {
    slug.and_then(category::by_slug)
        .map(|c| {
            c.prompt_steps()
                .map(|s| PromptStepEntry {
                    step: s.key.to_owned(),
                    label: s.label.to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the category has `step`. Drives what is not a backend node,
/// such as the import review's VNDB panel. Unknown slugs answer false.
pub fn schema_has_step(slug: Option<&str>, step: &str) -> bool {
    slug.and_then(category::by_slug)
        .is_some_and(|c| c.has_step(step))
}

/// `toCategorySchema`.
pub fn to_category_schema(spec: &Spec) -> CategorySchema {
    CategorySchema {
        slug: spec.slug.to_owned(),
        form_fields: spec
            .fields
            .iter()
            .filter_map(|f| match f.kind {
                FieldKind::Builtin(b) => Some(b),
                FieldKind::Value { .. } => None,
            })
            .collect(),
        card_fields: spec
            .fields
            .iter()
            .filter(|f| f.on_card)
            .filter_map(CardFieldKey::of)
            .collect(),
        accepted_extensions: spec.extensions.iter().map(|e| (*e).to_owned()).collect(),
        field_defs: spec.fields.to_vec(),
    }
}

/// `coerceSchemaSlug`: a known slug as is, anything else the first one.
pub fn coerce_schema_slug(raw: Option<&str>) -> String {
    raw.and_then(category::by_slug)
        .unwrap_or(category::ALL[0])
        .slug
        .to_owned()
}

/// `schemaBySlug`: the category, or the first one for an unknown slug.
pub fn schema_by_slug(slug: Option<&str>) -> CategorySchema {
    to_category_schema(slug.and_then(category::by_slug).unwrap_or(category::ALL[0]))
}

/// `defaultSchema`.
pub fn default_schema() -> CategorySchema {
    to_category_schema(category::ALL[0])
}

/// `schemaForCategory`: the category's schema, the default without one.
pub fn schema_for_category(category: Option<&Category>) -> CategorySchema {
    match category {
        None => default_schema(),
        Some(c) => schema_by_slug(Some(&c.schema_slug)),
    }
}

/// `schemaForCategoryId`.
pub fn schema_for_category_id(category_id: Option<i64>, categories: &[Category]) -> CategorySchema {
    let Some(id) = category_id else {
        return default_schema();
    };
    schema_for_category(categories.iter().find(|c| c.id == id))
}

/// The lowercased text after the last `.` (the whole name without one), as
/// TS's `split('.').pop()` read it.
fn extension_of(path: &str) -> String {
    path.rsplit('.').next().unwrap_or("").to_lowercase()
}

/// `schemaForPath`: the first category whose extensions include the
/// path's, else `None`.
pub fn schema_for_path(path: Option<&str>) -> Option<CategorySchema> {
    let ext = extension_of(path.unwrap_or(""));
    category::ALL
        .iter()
        .find(|c| c.extensions.contains(&ext.as_str()))
        .map(|c| to_category_schema(c))
}

/// The category a picked or dropped folder imports into on its own: the
/// first that imports folders.
pub fn folder_schema() -> CategorySchema {
    let spec = category::ALL
        .iter()
        .find(|c| c.folders != category::Folders::Walk)
        .unwrap_or(&category::ALL[0]);
    to_category_schema(spec)
}

/// Every extension some category routes to, in category order, each once.
pub fn importable_extensions() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for ext in category::ALL.iter().flat_map(|c| c.extensions.iter()) {
        if !out.contains(ext) {
            out.push(ext);
        }
    }
    out
}

/// `isImportable`: whether any category accepts the path's extension.
pub fn is_importable(path: Option<&str>) -> bool {
    schema_for_path(path).is_some()
}

/// `defaultCategoryIdForSchema`: the category row of the slug.
pub fn default_category_id_for_schema(slug: &str, categories: &[Category]) -> Option<i64> {
    categories
        .iter()
        .find(|c| coerce_schema_slug(Some(&c.schema_slug)) == slug)
        .map(|c| c.id)
}

/// A filterable value field: `{ key, label }`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CustomFilterField {
    pub key: String,
    pub label: String,
}

/// `customSortOptions` / `customFilterFields` (`FileListHeaderConnected`):
/// the value fields of the selected category (of every category when none
/// is selected) that are sortable, as `field:<key>` sort options, and
/// filterable, each key once.
pub fn custom_sort_and_filter_fields(
    categories: &[Category],
    selected_category_id: Option<i64>,
) -> (Vec<(SortKey, String)>, Vec<CustomFilterField>) {
    let selected = selected_category_id
        .and_then(|id| categories.iter().find(|c| c.id == id))
        .map(|c| category::for_slug(&c.schema_slug));
    sort_and_filter_fields(
        category::ALL
            .iter()
            .filter(|c| selected.is_none_or(|s| s == **c))
            .flat_map(|c| c.fields.iter()),
    )
}

fn sort_and_filter_fields<'a>(
    fields: impl Iterator<Item = &'a Field>,
) -> (Vec<(SortKey, String)>, Vec<CustomFilterField>) {
    let mut sort_options: Vec<(SortKey, String)> = Vec::new();
    let mut filter_fields: Vec<CustomFilterField> = Vec::new();
    for f in fields {
        let FieldKind::Value {
            sortable,
            filterable,
            ..
        } = f.kind
        else {
            continue;
        };
        let sort_key = SortKey::Field(f.key.to_owned());
        if sortable && !sort_options.iter().any(|(k, _)| *k == sort_key) {
            sort_options.push((sort_key, f.label.to_owned()));
        }
        if filterable && !filter_fields.iter().any(|x| x.key == f.key) {
            filter_fields.push(CustomFilterField {
                key: f.key.to_owned(),
                label: f.label.to_owned(),
            });
        }
    }
    (sort_options, filter_fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use biblio_core::category::{ValueType, field};

    fn category(id: i64, slug: &str) -> Category {
        Category {
            id,
            name: format!("c{id}"),
            schema_slug: slug.into(),
            view_config: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn projects_the_code_defined_categories() {
        assert_eq!(all_schemas().len(), 3);
        assert_eq!(schema_label(Some("comic")), "Comic");
        assert_eq!(schema_label(Some("unknown")), "unknown");
        assert_eq!(schema_label(None), "");
        let novel = schema_by_slug(Some("novel"));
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
            prompt_steps_for(Some("comic"))
                .iter()
                .map(|s| s.step.as_str())
                .collect::<Vec<_>>(),
            ["filename", "cover_pick", "filename_folder"]
        );
        assert!(prompt_steps_for(Some("nope")).is_empty());
    }

    #[test]
    fn vndb_is_a_galgame_step_without_a_prompt() {
        assert!(schema_has_step(Some("galgame"), "vndb"));
        assert!(!schema_has_step(Some("comic"), "vndb"));
        assert!(!schema_has_step(Some("nope"), "vndb"));
        assert!(!schema_has_step(None, "vndb"));
        assert_eq!(
            prompt_steps_for(Some("galgame"))
                .iter()
                .map(|s| s.step.as_str())
                .collect::<Vec<_>>(),
            ["filename"]
        );
    }

    #[test]
    fn routes_paths_by_extension_in_category_order() {
        assert_eq!(schema_for_path(Some("/a/B.TXT")).unwrap().slug, "novel");
        // zip is in comic and galgame: comic wins.
        assert_eq!(schema_for_path(Some("x.zip")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(Some("x.cb7")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(Some("x.cbt")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(Some("x.tar")).unwrap().slug, "comic");
        assert_eq!(schema_for_path(Some("x.7z")).unwrap().slug, "galgame");
        assert!(is_importable(Some("x.cb7")));
        assert!(!is_importable(Some("x.pdf")));
        assert!(!is_importable(None));
        assert!(is_importable(Some("txt")));
        assert_eq!(folder_schema().slug, "comic");
        assert_eq!(
            importable_extensions(),
            ["txt", "cbz", "zip", "cbr", "rar", "cb7", "cbt", "tar", "7z"]
        );
    }

    #[test]
    fn unknown_slugs_coerce_to_the_first_category() {
        assert_eq!(coerce_schema_slug(Some("comic")), "comic");
        assert_eq!(coerce_schema_slug(Some("gone")), "novel");
        assert_eq!(coerce_schema_slug(None), "novel");
        assert_eq!(schema_by_slug(Some("gone")).slug, "novel");
        assert_eq!(schema_for_category(None).slug, "novel");
        let cats = [category(1, "comic"), category(2, "gone")];
        assert_eq!(schema_for_category_id(Some(1), &cats).slug, "comic");
        assert_eq!(schema_for_category_id(Some(9), &cats).slug, "novel");
        assert_eq!(default_category_id_for_schema("comic", &cats), Some(1));
        assert_eq!(default_category_id_for_schema("novel", &cats), Some(2));
        assert_eq!(default_category_id_for_schema("galgame", &cats), None);
    }

    #[test]
    fn collects_sortable_and_filterable_value_fields() {
        const fn value(key: &'static str, sortable: bool, filterable: bool) -> Field {
            Field {
                key,
                label: key,
                kind: FieldKind::Value {
                    ty: ValueType::Rating,
                    sortable,
                    filterable,
                },
                on_card: false,
            }
        }
        let fields = [
            field::TAGS,
            value("notes", false, true),
            value("rating", true, true),
            value("rating", true, true),
        ];
        let (sorts, filters) = sort_and_filter_fields(fields.iter());
        assert_eq!(
            sorts,
            [(SortKey::Field("rating".into()), "rating".to_owned())]
        );
        assert_eq!(
            filters.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            ["notes", "rating"]
        );
        // The built-in categories carry no value fields.
        let cats = [category(1, "novel")];
        let (sorts, filters) = custom_sort_and_filter_fields(&cats, Some(1));
        assert!(sorts.is_empty() && filters.is_empty());
    }
}
