//! `TokenSearchBar.tsx`'s combobox logic, with no view: what each key,
//! edit, hover and press does to the bar and what its owner must do after
//! (set the conditions, commit the free text, replace the text).
//!
//! Keyboard model (the fixes after `0efe9b9` on main):
//!
//! - No highlighted row (`highlight == None`): Enter commits the free text
//!   and keeps it in the box.
//! - ArrowUp / ArrowDown or the pointer move the highlight onto a row;
//!   Enter then accepts it.
//! - A value row becomes a filter chip. The typed text stays in the box
//!   and is committed with the chip, so the list refreshes with both.
//! - A field row opens that field's values without clearing the box.
//!   Characters typed after that narrow the values; the keyword itself
//!   does not, until the user deletes into it.
//! - Tab accepts a row only after an arrow or the pointer chose it;
//!   otherwise it leaves the combobox.
//! - Keyword aliases (`star`, `tag`) stay searchable phrases unless the
//!   user navigates the list, clicks a row or tabs onto it.
//! - Backspace in an empty box drops the pending field, else the last
//!   chip; Escape drops the pending field and closes the list.

use super::filters::{Condition, Field, make_id};
use super::search_tokens::{
    SearchSuggestion, SuggestionPage, progress_contains_condition, suggest_field_values_page,
    suggest_search_list_page,
};
use biblio_core::commands::{Author, Tag};

/// Number of suggestion rows revealed per page in the dropdown.
pub const SUGGESTION_PAGE_SIZE: usize = 50;

/// The keys the bar handles itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchKey {
    Enter,
    Backspace,
    Escape,
    ArrowDown,
    ArrowUp,
    Tab,
}

/// What the bar's owner does after an event, in order.
#[derive(Clone, PartialEq, Debug)]
pub enum SearchEffect {
    /// The conditions are now these (`onConditionsChange`).
    SetConditions(Vec<Condition>),
    /// Search this text now (`onFreeTextCommit`).
    Commit(String),
    /// The box holds this text now (`onFreeTextChange`).
    SetText(String),
}

/// What the bar reads from its owner.
#[derive(Clone, Copy)]
pub struct SearchInputs<'a> {
    pub text: &'a str,
    pub conditions: &'a [Condition],
    pub tags: &'a [Tag],
    pub authors: &'a [Author],
}

/// The bar's own state.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TokenSearch {
    /// The suggestion list is open.
    pub open: bool,
    /// The highlighted row; `None` makes Enter search the typed text.
    pub highlight: Option<usize>,
    /// An arrow key or the pointer put the highlight where it is, so Tab
    /// may accept it.
    pub highlight_chosen: bool,
    /// The field whose values the list shows.
    pub pending_field: Option<Field>,
    /// The box's text when the pending field opened: only what is typed
    /// after it narrows the values, until the user deletes into it.
    field_prefix: Option<String>,
    prefix_released: bool,
    /// Additional pages revealed beyond the initial [`SUGGESTION_PAGE_SIZE`].
    extra_pages: usize,
}

/// `valueQueryAfterField`: the text that narrows a field's values. While
/// the user is still extending the original keyword (`tag` → `tags`), only
/// the suffix counts; once they delete into it, the whole text does.
fn value_query_after_field(prefix: &str, text: &str, released: bool) -> String {
    if released {
        return text.trim().to_owned();
    }
    if text == prefix || text.trim() == prefix.trim() {
        return String::new();
    }
    match text.strip_prefix(prefix) {
        Some(rest) => rest.trim_start().to_owned(),
        None => text.trim().to_owned(),
    }
}

impl TokenSearch {
    fn visible_limit(&self) -> usize {
        self.extra_pages
            .saturating_add(1)
            .saturating_mul(SUGGESTION_PAGE_SIZE)
    }

    fn reset_paging(&mut self) {
        self.extra_pages = 0;
    }

    /// The current page of rows (none while closed) and whether more exist.
    pub fn suggestion_page(&self, i: SearchInputs) -> SuggestionPage {
        if !self.open {
            return SuggestionPage::default();
        }
        let limit = self.visible_limit();
        match self.pending_field {
            Some(field) => suggest_field_values_page(
                field,
                &self.value_query(i.text),
                i.tags,
                i.authors,
                limit,
            ),
            None => suggest_search_list_page(i.text, i.tags, i.authors, limit),
        }
    }

    /// The rows of the list (none while it is closed).
    pub fn suggestions(&self, i: SearchInputs) -> Vec<SearchSuggestion> {
        self.suggestion_page(i).rows
    }

    /// Appends the next page of suggestions when more remain.
    pub fn load_more(&mut self, i: SearchInputs) -> bool {
        if self.suggestion_page(i).has_more {
            self.extra_pages = self.extra_pages.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn value_query(&self, text: &str) -> String {
        value_query_after_field(
            self.field_prefix.as_deref().unwrap_or(""),
            text,
            self.prefix_released,
        )
    }

    /// Keeps the highlight on a row when the list shrank under it.
    pub fn clamp(&mut self, len: usize) {
        if self.highlight.is_some_and(|h| h >= len) {
            self.highlight = len.checked_sub(1);
        }
    }

    /// The highlighted row, clamped to `len` rows.
    pub fn highlighted(&self, len: usize) -> Option<usize> {
        let mut s = self.clone();
        s.clamp(len);
        s.highlight
    }

    /// The input took the focus.
    pub fn focus(&mut self) {
        if !self.open {
            self.reset_paging();
        }
        self.open = true;
    }

    /// A press outside the bar and its list.
    pub fn press_outside(&mut self) {
        self.open = false;
        self.reset_paging();
    }

    /// The user edited the text: typing abandons the highlighted row, so
    /// Enter searches the phrase.
    pub fn text_changed(&mut self, text: &str) {
        self.highlight = None;
        self.highlight_chosen = false;
        self.open = true;
        self.reset_paging();
        if let Some(prefix) = &self.field_prefix
            && !self.prefix_released
            && !text.starts_with(prefix.as_str())
        {
            self.prefix_released = true;
        }
    }

    /// The pointer is over row `index`.
    pub fn hover(&mut self, index: usize) {
        self.highlight = Some(index);
        self.highlight_chosen = true;
    }

    fn reset_highlight(&mut self) {
        self.highlight = None;
        self.highlight_chosen = false;
    }

    fn leave_field(&mut self) {
        self.pending_field = None;
        self.field_prefix = None;
        self.prefix_released = false;
        self.reset_paging();
    }

    fn close(&mut self) {
        self.open = false;
        self.reset_highlight();
        self.reset_paging();
    }

    fn add_condition(&mut self, condition: &Condition, i: SearchInputs) -> Vec<SearchEffect> {
        let mut next = i.conditions.to_vec();
        next.push(Condition {
            id: make_id(),
            ..condition.clone()
        });
        self.leave_field();
        self.close();
        // The typed text stays; it is committed with the chip so the list
        // refreshes with both.
        vec![
            SearchEffect::SetConditions(next),
            SearchEffect::Commit(i.text.to_owned()),
        ]
    }

    /// A row was pressed (or accepted from the keyboard).
    pub fn choose(&mut self, suggestion: &SearchSuggestion, i: SearchInputs) -> Vec<SearchEffect> {
        match suggestion {
            SearchSuggestion::Field(f) => {
                // Opens the values without clearing the box; the bare
                // keyword does not filter them.
                self.pending_field = Some(f.field);
                self.field_prefix = Some(i.text.to_owned());
                self.prefix_released = false;
                self.open = true;
                self.reset_highlight();
                self.reset_paging();
                Vec::new()
            }
            SearchSuggestion::Value(v) => self.add_condition(&v.condition, i),
        }
    }

    fn accept_highlight(&mut self, i: SearchInputs) -> Option<Vec<SearchEffect>> {
        let rows = self.suggestion_page(i).rows;
        let row = rows.get(self.highlighted(rows.len())?)?.clone();
        Some(self.choose(&row, i))
    }

    /// Whether Tab accepts a row now (else it moves the focus on).
    pub fn takes_tab(&self, i: SearchInputs) -> bool {
        let len = self.suggestion_page(i).rows.len();
        self.open && self.highlight_chosen && self.highlighted(len).is_some()
    }

    /// A key in the input: `None` leaves it to the platform (Tab moves the
    /// focus, Backspace edits).
    pub fn key(&mut self, key: SearchKey, i: SearchInputs) -> Option<Vec<SearchEffect>> {
        let page = self.suggestion_page(i);
        let len = page.rows.len();
        self.clamp(len);
        match key {
            SearchKey::Backspace if i.text.is_empty() => {
                if self.pending_field.is_some() {
                    self.leave_field();
                    self.close();
                    return Some(Vec::new());
                }
                let (_, kept) = i.conditions.split_last()?;
                Some(vec![SearchEffect::SetConditions(kept.to_vec())])
            }
            SearchKey::Backspace => None,
            SearchKey::Escape => {
                self.leave_field();
                self.close();
                Some(Vec::new())
            }
            SearchKey::ArrowDown | SearchKey::ArrowUp if len > 0 => {
                self.open = true;
                self.highlight_chosen = true;
                self.highlight = Some(match (key, self.highlight) {
                    (SearchKey::ArrowDown, None) => 0,
                    (SearchKey::ArrowDown, Some(h)) if h + 1 == len => {
                        if page.has_more {
                            self.extra_pages = self.extra_pages.saturating_add(1);
                            h + 1
                        } else {
                            0
                        }
                    }
                    (SearchKey::ArrowDown, Some(h)) => h + 1,
                    (_, None) => len - 1,
                    (_, Some(h)) => (h + len - 1) % len,
                });
                Some(Vec::new())
            }
            SearchKey::ArrowDown | SearchKey::ArrowUp => None,
            SearchKey::Tab if self.takes_tab(i) => self.accept_highlight(i),
            SearchKey::Tab => None,
            SearchKey::Enter => Some(self.enter(i)),
        }
    }

    fn enter(&mut self, i: SearchInputs) -> Vec<SearchEffect> {
        if let Some(field) = self.pending_field {
            // Only a row the user arrowed to or hovered; never the first
            // one just because the values opened.
            if let Some(effects) = self.accept_highlight(i) {
                return effects;
            }
            if field == Field::Progress
                && let Some(condition) = progress_contains_condition(&self.value_query(i.text))
            {
                return self.add_condition(&condition, i);
            }
            return Vec::new();
        }
        if let Some(effects) = self.accept_highlight(i) {
            return effects;
        }
        self.close();
        vec![SearchEffect::Commit(i.text.to_owned())]
    }

    /// The clear button: text, chips and the pending field all go.
    pub fn clear(&mut self) -> Vec<SearchEffect> {
        self.leave_field();
        self.close();
        vec![
            SearchEffect::SetText(String::new()),
            SearchEffect::Commit(String::new()),
            SearchEffect::SetConditions(Vec::new()),
        ]
    }

    /// A chip's remove button.
    pub fn remove(&self, id: &str, i: SearchInputs) -> Vec<SearchEffect> {
        let kept = i.conditions.iter().filter(|c| c.id != id).cloned();
        vec![SearchEffect::SetConditions(kept.collect())]
    }

    /// What the empty input shows.
    pub fn placeholder(&self, has_conditions: bool, default: &str) -> String {
        match self.pending_field {
            Some(Field::Progress) => "Type progress text…".into(),
            Some(field) => format!("Choose {}…", field.as_str().replacen('_', " ", 1)),
            None if has_conditions => "Add filter or search…".into(),
            None => default.into(),
        }
    }

    /// The pending field's chip.
    pub fn pending_label(&self) -> Option<&'static str> {
        self.pending_field.map(|field| match field {
            Field::LocalCache => "Cached",
            Field::FileStatus => "Status",
            Field::StorageKind => "Storage",
            other => other.label(),
        })
    }

    /// Whether the clear button shows.
    pub fn shows_clear(&self, i: SearchInputs) -> bool {
        !i.text.is_empty() || !i.conditions.is_empty() || self.pending_field.is_some()
    }
}

#[cfg(test)]
mod tests {
    //! `TokenSearchBar.test.tsx`, on the logic.

    use super::*;
    use crate::model::filters::{ConditionValue, Op};

    fn tags() -> Vec<Tag> {
        vec![Tag {
            id: 1,
            name: "sci-fi".into(),
            color: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        }]
    }

    fn authors() -> Vec<Author> {
        vec![Author {
            id: 10,
            name: "村上春树".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        }]
    }

    /// The test's `Harness`: the owner's text and conditions, and what the
    /// bar asked of it.
    #[derive(Default)]
    struct Harness {
        bar: TokenSearch,
        text: String,
        conditions: Vec<Condition>,
        tags: Vec<Tag>,
        authors: Vec<Author>,
        commits: Vec<String>,
        condition_changes: Vec<Vec<Condition>>,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                tags: tags(),
                authors: authors(),
                ..Self::default()
            }
        }

        fn run(&mut self, effects: Vec<SearchEffect>) {
            for effect in effects {
                match effect {
                    SearchEffect::SetConditions(next) => {
                        self.conditions = next.clone();
                        self.condition_changes.push(next);
                    }
                    SearchEffect::Commit(text) => self.commits.push(text),
                    SearchEffect::SetText(text) => self.text = text,
                }
            }
        }

        fn inputs(&self) -> SearchInputs<'_> {
            SearchInputs {
                text: &self.text,
                conditions: &self.conditions,
                tags: &self.tags,
                authors: &self.authors,
            }
        }

        fn focus(&mut self) {
            self.bar.focus();
        }

        fn change(&mut self, text: &str) {
            self.text = text.into();
            self.bar.text_changed(text);
        }

        fn key(&mut self, key: SearchKey) -> bool {
            let mut bar = self.bar.clone();
            let effects = bar.key(key, self.inputs());
            self.bar = bar;
            let handled = effects.is_some();
            self.run(effects.unwrap_or_default());
            handled
        }

        fn rows(&self) -> Vec<SearchSuggestion> {
            self.bar.suggestions(self.inputs())
        }

        fn row(&self, label: &str) -> (usize, SearchSuggestion) {
            self.rows()
                .into_iter()
                .enumerate()
                .find(|(_, r)| r.label() == label)
                .unwrap_or_else(|| panic!("no row {label:?} in {:?}", self.rows()))
        }

        fn click(&mut self, label: &str) {
            let (_, row) = self.row(label);
            let mut bar = self.bar.clone();
            let effects = bar.choose(&row, self.inputs());
            self.bar = bar;
            self.run(effects);
        }

        fn load_more(&mut self) -> bool {
            let mut bar = self.bar.clone();
            let loaded = bar.load_more(self.inputs());
            self.bar = bar;
            loaded
        }

        fn hover(&mut self, label: &str) {
            let (index, _) = self.row(label);
            self.bar.hover(index);
        }

        fn shows(&self, label: &str) -> bool {
            self.rows().iter().any(|r| r.label() == label)
        }

        fn last(&self) -> &[Condition] {
            self.condition_changes.last().expect("conditions changed")
        }

        /// Type `tag`, arrow to the Tags row and press Enter.
        fn open_tags(&mut self) {
            self.focus();
            self.change("tag");
            self.key(SearchKey::ArrowDown);
            self.key(SearchKey::Enter);
        }
    }

    fn is_tag(c: &Condition, id: i64) -> bool {
        c.field == Field::Tags && c.op == Op::Includes && c.tag_id == Some(id)
    }

    #[test]
    fn turns_a_clicked_field_suggestion_and_value_into_a_condition_chip() {
        let mut h = Harness::new();
        h.focus();
        h.change("tag");
        h.click("Tags");
        h.click("sci-fi");
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], 1));
        assert!(!h.last()[0].id.is_empty());
        assert_eq!(h.text, "tag");
    }

    #[test]
    fn keeps_alias_words_as_free_text_phrases_on_space_and_enter() {
        let mut h = Harness::new();
        h.focus();
        h.change("star");
        h.change("star ");
        h.change("star wars");
        h.key(SearchKey::Enter);
        assert_eq!(h.commits, ["star wars"]);
        assert!(h.condition_changes.is_empty());
        assert_eq!(h.text, "star wars");
    }

    #[test]
    fn selects_the_arrow_highlighted_field_with_enter_and_keeps_a_pending_chip() {
        let mut h = Harness::new();
        h.open_tags();
        assert_eq!(h.bar.pending_label(), Some("Tags"));
        assert_eq!(h.text, "tag");
        assert!(!h.commits.contains(&String::new()));
        assert!(h.condition_changes.is_empty());
    }

    #[test]
    fn keeps_arrow_highlight_across_new_lists_then_accepts_with_enter() {
        let mut h = Harness::new();
        h.focus();
        h.change("tag");
        h.key(SearchKey::ArrowDown);
        // A parent re-render hands over equal but new tag and author lists.
        h.tags = tags();
        h.authors = authors();
        h.key(SearchKey::Enter);
        assert_eq!(h.bar.pending_label(), Some("Tags"));
        assert!(h.condition_changes.is_empty());

        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], 1));
        assert_eq!(h.text, "tag");
    }

    #[test]
    fn accepts_a_value_with_enter_after_arrow_selecting_a_field_token() {
        let mut h = Harness::new();
        h.open_tags();
        assert_eq!(h.text, "tag");
        // A second Enter does not invent a value.
        h.key(SearchKey::Enter);
        assert!(h.condition_changes.is_empty());

        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], 1));
        assert_eq!(h.text, "tag");
        assert_eq!(h.commits, ["tag"]);
        assert_eq!(h.bar.pending_field, None);
    }

    #[test]
    fn does_not_apply_the_first_value_when_tab_follows_a_field_pick() {
        let mut h = Harness::new();
        h.open_tags();
        assert!(!h.key(SearchKey::Tab), "Tab leaves the combobox");
        assert!(h.condition_changes.is_empty());
        assert_eq!(h.bar.pending_label(), Some("Tags"));
    }

    #[test]
    fn tab_applies_a_value_only_after_the_user_arrows_to_it() {
        let mut h = Harness::new();
        h.open_tags();
        h.key(SearchKey::ArrowDown);
        assert!(h.key(SearchKey::Tab));
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], 1));
    }

    #[test]
    fn applies_an_arrow_highlighted_value_with_one_enter_and_searches() {
        let mut h = Harness::new();
        h.focus();
        h.change("sci");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], 1));
        assert_eq!(h.commits, ["sci"]);
        assert_eq!(h.text, "sci");
    }

    #[test]
    fn accepts_a_hovered_value_suggestion_with_enter() {
        let mut h = Harness::new();
        h.focus();
        h.change("fav");
        h.hover("Favorited");
        h.key(SearchKey::Enter);
        let c = &h.last()[0];
        assert_eq!(
            (c.field, c.op, c.value.clone()),
            (Field::Favorite, Op::Is, Some(ConditionValue::Bool(true)))
        );
        assert_eq!(h.text, "fav");
    }

    #[test]
    fn does_not_turn_the_leftover_progress_keyword_into_a_filter() {
        let mut h = Harness::new();
        h.focus();
        h.change("progress");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        h.key(SearchKey::Enter);
        assert!(h.condition_changes.is_empty());
        assert_eq!(h.text, "progress");
    }

    #[test]
    fn uses_only_text_typed_after_the_field_keyword_to_filter_values_and_progress() {
        let mut h = Harness::new();
        h.open_tags();
        // The next keystroke used to search for all of "tags".
        h.change("tags");
        assert!(h.shows("sci-fi"));

        h.key(SearchKey::Escape);
        h.change("progress");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        h.change("progress完结");
        h.key(SearchKey::Enter);
        let c = &h.last()[0];
        assert_eq!(h.last().len(), 1);
        assert_eq!(
            (c.field, c.op, c.text.as_deref()),
            (Field::Progress, Op::Contains, Some("完结"))
        );
    }

    #[test]
    fn keeps_a_rewritten_value_that_starts_like_the_discarded_keyword() {
        let mut h = Harness::new();
        h.open_tags();
        // Delete into the keyword, then type a query that starts with it.
        h.change("");
        h.change("tags");
        assert!(!h.shows("sci-fi"));

        h.key(SearchKey::Escape);
        h.change("progress");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        h.change("");
        h.change("progress");
        h.key(SearchKey::Enter);
        let c = &h.last()[0];
        assert_eq!(
            (c.field, c.op, c.text.as_deref()),
            (Field::Progress, Op::Contains, Some("progress"))
        );
    }

    #[test]
    fn cancels_a_pending_field_token_with_escape_and_keeps_the_typed_text() {
        let mut h = Harness::new();
        h.focus();
        h.change("tag");
        h.click("Tags");
        assert!(h.shows("sci-fi"));
        h.key(SearchKey::Escape);
        assert!(!h.shows("sci-fi"));
        assert_eq!(h.bar.pending_field, None);
        assert_eq!(h.text, "tag");
    }

    #[test]
    fn clears_free_text_and_conditions_together() {
        let mut h = Harness::new();
        h.focus();
        h.change("tag");
        h.click("Tags");
        h.click("sci-fi");
        let effects = h.bar.clear();
        h.run(effects);
        assert_eq!(h.commits.last().map(String::as_str), Some(""));
        assert!(h.conditions.is_empty());
        assert_eq!(h.text, "");
    }

    #[test]
    fn backspace_in_an_empty_box_drops_the_pending_field_then_the_last_chip() {
        let mut h = Harness::new();
        h.focus();
        h.change("sci");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        assert_eq!(h.conditions.len(), 1);
        assert!(!h.key(SearchKey::Backspace), "text left: Backspace edits");
        h.change("");
        h.change("tag");
        h.key(SearchKey::ArrowDown);
        h.key(SearchKey::Enter);
        h.change("");
        assert!(h.key(SearchKey::Backspace));
        assert_eq!(h.bar.pending_field, None);
        assert_eq!(h.conditions.len(), 1);
        assert!(h.key(SearchKey::Backspace));
        assert!(h.conditions.is_empty());
    }

    #[test]
    fn arrows_wrap_and_placeholders_follow_the_state() {
        let mut h = Harness::new();
        h.focus();
        h.change("");
        let len = h.rows().len();
        assert_eq!(len, 7);
        h.key(SearchKey::ArrowUp);
        assert_eq!(h.bar.highlight, Some(len - 1));
        h.key(SearchKey::ArrowDown);
        assert_eq!(h.bar.highlight, Some(0));
        assert_eq!(h.bar.placeholder(false, "Search"), "Search");
        assert_eq!(h.bar.placeholder(true, "Search"), "Add filter or search…");
        h.click("Status");
        assert_eq!(h.bar.placeholder(true, "Search"), "Choose file status…");
        assert_eq!(h.bar.pending_label(), Some("Status"));
    }

    fn many_tags(count: usize) -> Vec<Tag> {
        (1..=count)
            .map(|n| Tag {
                id: n as i64,
                name: format!("Tag {n:03}"),
                color: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    fn many_authors(count: usize) -> Vec<Author> {
        (1..=count)
            .map(|n| Author {
                id: n as i64,
                name: format!("Author {n:03}"),
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    #[test]
    fn loads_more_pages_for_tags_and_authors_and_resets_on_edit_escape_or_field_pick() {
        let total = SUGGESTION_PAGE_SIZE * 2 + 15;
        let mut h = Harness {
            tags: many_tags(total),
            authors: many_authors(total),
            ..Harness::default()
        };

        h.focus();
        h.click("Tags");
        let page1 = h.bar.suggestion_page(h.inputs());
        assert_eq!(page1.rows.len(), SUGGESTION_PAGE_SIZE);
        assert!(page1.has_more);

        assert!(h.load_more());
        let page2 = h.bar.suggestion_page(h.inputs());
        assert_eq!(page2.rows.len(), SUGGESTION_PAGE_SIZE * 2);
        assert!(page2.has_more);

        assert!(h.load_more());
        let page3 = h.bar.suggestion_page(h.inputs());
        assert_eq!(page3.rows.len(), total);
        assert!(!page3.has_more);
        assert!(!h.load_more());

        // Editing text resets paging back to page 1.
        h.change("Tag");
        assert_eq!(
            h.bar.suggestion_page(h.inputs()).rows.len(),
            SUGGESTION_PAGE_SIZE
        );

        // Escape resets paging and closes; picking Authors starts on page 1.
        h.key(SearchKey::Escape);
        h.change("");
        h.click("Authors");
        let author_page1 = h.bar.suggestion_page(h.inputs());
        assert_eq!(author_page1.rows.len(), SUGGESTION_PAGE_SIZE);
        assert!(author_page1.has_more);
        assert!(h.load_more());
        assert_eq!(
            h.bar.suggestion_page(h.inputs()).rows.len(),
            SUGGESTION_PAGE_SIZE * 2
        );
    }

    #[test]
    fn arrow_down_past_page_end_expands_next_page_and_enter_selects() {
        let total = SUGGESTION_PAGE_SIZE + 5;
        let mut h = Harness {
            tags: many_tags(total),
            ..Harness::default()
        };

        h.focus();
        h.click("Tags");
        for _ in 0..SUGGESTION_PAGE_SIZE {
            assert!(h.key(SearchKey::ArrowDown));
        }
        assert_eq!(h.bar.highlight, Some(SUGGESTION_PAGE_SIZE - 1));

        // One more ArrowDown crosses into page 2.
        assert!(h.key(SearchKey::ArrowDown));
        assert_eq!(h.bar.highlight, Some(SUGGESTION_PAGE_SIZE));
        let page2 = h.bar.suggestion_page(h.inputs());
        assert_eq!(page2.rows.len(), total);
        assert!(!page2.has_more);

        assert!(h.key(SearchKey::Enter));
        assert_eq!(h.last().len(), 1);
        assert!(is_tag(&h.last()[0], (SUGGESTION_PAGE_SIZE + 1) as i64));
    }
}
