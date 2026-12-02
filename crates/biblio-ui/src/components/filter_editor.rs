//! v0.10.0's `FilterEditor`: rows of field / operator / value conditions,
//! live or buffered until Apply.

use crate::model::{category_schema::CustomFilterField, filters::Condition};
use biblio_core::commands::{Author, Tag};
use nsh_core::prelude::*;
use std::rc::Rc;

/// What a [`filter_editor`] edits and offers (`FilterEditorProps`).
#[derive(Clone)]
pub struct FilterEditorProps {
    /// The conditions shown (tracked).
    pub conditions: Rc<dyn Fn() -> Vec<Condition>>,
    /// Receives the next conditions: on every edit, or on Apply when
    /// `buffer_until_apply`.
    pub on_conditions_change: Rc<dyn Fn(Vec<Condition>)>,
    pub tags: Rc<dyn Fn() -> Vec<Tag>>,
    pub authors: Rc<dyn Fn() -> Vec<Author>>,
    /// Filterable custom fields of the current schema; none hides
    /// "Custom field".
    pub custom_fields: Rc<dyn Fn() -> Vec<CustomFilterField>>,
    pub buffer_until_apply: bool,
    /// Called on Apply or Cancel in buffered mode.
    pub on_close: Option<Rc<dyn Fn()>>,
}

/// The editor. Not ported yet: shows nothing.
pub fn filter_editor(props: FilterEditorProps) -> AnyElement {
    let _ = props;
    view().into_element()
}
