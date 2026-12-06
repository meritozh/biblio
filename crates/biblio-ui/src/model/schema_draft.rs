//! `src/lib/schemaDraft.ts` (with the payload types of `schemaBridge.ts`):
//! the schema editor's draft and its conversion to and from the backend's
//! `schema_admin` request types.

use biblio_core::commands::{
    schema_admin::{SchemaFieldInput, SchemaStepInput, SchemaUpsertPayload},
    schemas::{SchemaDefinition, SchemaFieldRow},
};
use serde_json::Value;

use super::category_schema::accepted_extensions;

/// `FieldDraft`: one editable field row. `is_new` marks rows added in this
/// session; removing them needs no data-loss warning.
#[derive(Clone, PartialEq, Debug)]
pub struct FieldDraft {
    pub field_key: String,
    pub semantic: Option<String>,
    pub field_type: String,
    pub label: String,
    /// Enum options as comma-separated text (TS `optionsText`); `None` for
    /// rows without options.
    pub options_text: Option<String>,
    pub form_visible: bool,
    pub card_visible: bool,
    pub sortable: bool,
    pub filterable: bool,
    pub required: bool,
    pub is_new: bool,
}

/// `StepDraft`.
#[derive(Clone, PartialEq, Debug)]
pub struct StepDraft {
    pub step_key: String,
    pub label: String,
    pub enabled: bool,
}

/// `SchemaDraft`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SchemaDraft {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub description: String,
    /// Comma-separated extensions (TS `extensionsText`).
    pub extensions_text: String,
    pub pipeline_template: String,
    pub fields: Vec<FieldDraft>,
    pub steps: Vec<StepDraft>,
}

/// `CUSTOM_FIELD_TYPES`: `(value, label)`.
pub const CUSTOM_FIELD_TYPES: [(&str, &str); 6] = [
    ("text", "Text"),
    ("number", "Number"),
    ("rating", "Rating"),
    ("date", "Date"),
    ("enum", "Enum"),
    ("bool", "Boolean"),
];

/// `TEMPLATES`: `(value, label)`.
pub const TEMPLATES: [(&str, &str); 3] = [
    ("novel", "Novel pipeline"),
    ("comic", "Comic pipeline"),
    ("galgame", "Galgame pipeline"),
];

/// JS `Array.prototype.join`'s text for one element.
fn join_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `fieldToDraft`.
pub fn field_to_draft(field: &SchemaFieldRow) -> FieldDraft {
    let options_text =
        field.options.as_deref().filter(|o| !o.is_empty()).and_then(
            |raw| match serde_json::from_str::<Value>(raw) {
                Ok(Value::Array(items)) => {
                    Some(items.iter().map(join_text).collect::<Vec<_>>().join(", "))
                }
                Ok(_) => None,
                Err(_) => Some(raw.to_owned()),
            },
        );
    FieldDraft {
        field_key: field.field_key.clone(),
        semantic: field.semantic.clone(),
        field_type: field.field_type.clone(),
        label: field.label.clone(),
        options_text,
        form_visible: field.form_visible,
        card_visible: field.card_visible,
        sortable: field.sortable,
        filterable: field.filterable,
        required: field.required,
        is_new: false,
    }
}

fn steps_of(def: &SchemaDefinition) -> Vec<StepDraft> {
    def.pipeline_steps
        .iter()
        .map(|s| StepDraft {
            step_key: s.step_key.clone(),
            label: s.label.clone(),
            enabled: s.enabled,
        })
        .collect()
}

/// `draftFromDefinition`.
pub fn draft_from_definition(def: &SchemaDefinition) -> SchemaDraft {
    SchemaDraft {
        id: def.schema.id.clone(),
        name: def.schema.name.clone(),
        icon: def.schema.icon.clone().unwrap_or_default(),
        description: def.schema.description.clone().unwrap_or_default(),
        extensions_text: accepted_extensions(def).join(", "),
        pipeline_template: def.schema.pipeline_template.clone(),
        fields: def.fields.iter().map(field_to_draft).collect(),
        steps: steps_of(def),
    }
}

/// `draftForTemplate`: a new schema's draft, with the template's built-in
/// (semantic) fields and its steps.
pub fn draft_for_template(template: &str, schemas: &[SchemaDefinition]) -> SchemaDraft {
    let tpl = schemas.iter().find(|d| d.schema.id == template);
    SchemaDraft {
        pipeline_template: template.to_owned(),
        fields: tpl
            .map(|t| {
                t.fields
                    .iter()
                    .filter(|f| f.semantic.is_some())
                    .map(field_to_draft)
                    .collect()
            })
            .unwrap_or_default(),
        steps: tpl.map(steps_of).unwrap_or_default(),
        ..SchemaDraft::default()
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `draftToPayload`: the `schema_create` / `schema_update` payload. Enum
/// options become a JSON array; other types send no options.
pub fn draft_to_payload(draft: &SchemaDraft) -> SchemaUpsertPayload {
    SchemaUpsertPayload {
        name: draft.name.trim().to_owned(),
        icon: non_empty(&draft.icon),
        description: non_empty(&draft.description),
        accepted_extensions: split_list(&draft.extensions_text),
        pipeline_template: draft.pipeline_template.clone(),
        fields: draft
            .fields
            .iter()
            .enumerate()
            .map(|(index, f)| SchemaFieldInput {
                field_key: f.field_key.clone(),
                semantic: f.semantic.clone(),
                field_type: f.field_type.clone(),
                label: f.label.trim().to_owned(),
                options: (f.field_type == "enum").then(|| {
                    serde_json::to_string(&split_list(f.options_text.as_deref().unwrap_or("")))
                        .unwrap_or_else(|_| "[]".into())
                }),
                form_visible: f.form_visible,
                card_visible: f.card_visible,
                sortable: f.sortable,
                filterable: f.filterable,
                required: f.required,
                order_index: index as i64,
            })
            .collect(),
    }
}

/// The `schema_steps_update` input the schemas page sends after a save:
/// the draft's steps with their position as `order_index`.
pub fn draft_steps_to_inputs(draft: &SchemaDraft) -> Vec<SchemaStepInput> {
    draft
        .steps
        .iter()
        .enumerate()
        .map(|(index, s)| SchemaStepInput {
            step_key: s.step_key.clone(),
            label: s.label.clone(),
            enabled: s.enabled,
            order_index: index as i64,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::category_schema::builtin_fallback;

    fn custom_field(options: Option<&str>, field_type: &str) -> SchemaFieldRow {
        SchemaFieldRow {
            id: 1,
            schema_id: "s".into(),
            field_key: "mood".into(),
            semantic: None,
            field_type: field_type.into(),
            label: "Mood".into(),
            options: options.map(str::to_owned),
            form_visible: true,
            card_visible: false,
            sortable: true,
            filterable: false,
            required: false,
            order_index: 0,
        }
    }

    #[test]
    fn options_text_reads_json_arrays_and_keeps_raw_text() {
        let d = field_to_draft(&custom_field(Some(r#"["calm","wild",3,null]"#), "enum"));
        assert_eq!(d.options_text.as_deref(), Some("calm, wild, 3, "));
        let d = field_to_draft(&custom_field(Some("a,b"), "enum"));
        assert_eq!(d.options_text.as_deref(), Some("a,b"));
        assert_eq!(
            field_to_draft(&custom_field(Some(r#"{"x":1}"#), "enum")).options_text,
            None
        );
        assert_eq!(
            field_to_draft(&custom_field(None, "text")).options_text,
            None
        );
        assert!(!d.is_new);
    }

    #[test]
    fn draft_round_trips_a_definition() {
        let def = &builtin_fallback()[1];
        let draft = draft_from_definition(def);
        assert_eq!(draft.id, "comic");
        assert_eq!(draft.extensions_text, "cbz, zip, cbr, rar, cb7, cbt, tar");
        assert_eq!(draft.icon, "");
        assert_eq!(draft.steps.len(), 3);

        let payload = draft_to_payload(&draft);
        assert_eq!(
            payload.accepted_extensions,
            ["cbz", "zip", "cbr", "rar", "cb7", "cbt", "tar"]
        );
        assert_eq!(payload.icon, None);
        assert_eq!(payload.fields.len(), def.fields.len());
        assert_eq!(
            payload
                .fields
                .iter()
                .map(|f| f.order_index)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert!(payload.fields.iter().all(|f| f.options.is_none()));
    }

    #[test]
    fn template_draft_copies_only_semantic_fields() {
        let mut schemas = builtin_fallback().to_vec();
        schemas[0].fields.push(custom_field(None, "text"));
        let draft = draft_for_template("novel", &schemas);
        assert_eq!(draft.id, "");
        assert_eq!(draft.pipeline_template, "novel");
        assert_eq!(draft.fields.len(), 5);
        assert_eq!(draft.steps.len(), 2);
        let empty = draft_for_template("gone", &schemas);
        assert!(empty.fields.is_empty() && empty.steps.is_empty());
    }

    #[test]
    fn payload_trims_and_serializes_enum_options() {
        let mut draft = SchemaDraft {
            id: "x".into(),
            name: "  Manga ".into(),
            icon: " ".into(),
            description: " Long ".into(),
            extensions_text: " cbz, ,mobi ".into(),
            pipeline_template: "comic".into(),
            ..SchemaDraft::default()
        };
        let mut field = field_to_draft(&custom_field(None, "enum"));
        field.options_text = Some(" a , ,b ".into());
        field.label = " Mood ".into();
        draft.fields.push(field);
        draft.steps.push(StepDraft {
            step_key: "filename".into(),
            label: "Filename extraction".into(),
            enabled: false,
        });
        let p = draft_to_payload(&draft);
        assert_eq!(p.name, "Manga");
        assert_eq!(p.icon, None);
        assert_eq!(p.description.as_deref(), Some("Long"));
        assert_eq!(p.accepted_extensions, ["cbz", "mobi"]);
        assert_eq!(p.fields[0].options.as_deref(), Some(r#"["a","b"]"#));
        assert_eq!(p.fields[0].label, "Mood");
        let steps = draft_steps_to_inputs(&draft);
        assert_eq!((steps[0].order_index, steps[0].enabled), (0, false));
    }
}
