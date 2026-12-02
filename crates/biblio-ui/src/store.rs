//! App-wide state: v0.10.0's `appStore` (categories, the selected
//! category, whether Settings is open), `schemaStore`, and the route the
//! TanStack router held. One store per window, made by the root.

use crate::runtime::{Backend, backend};
use biblio_core::commands::{
    Category, category::category_list, schemas::SchemaDefinition, schemas::schema_list,
};
use nsh_core::prelude::*;

/// The pages of the sidebar (v0.10.0's routes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// `/`: the library of the selected category.
    Library,
    Categories,
    Schemas,
    Tags,
    Authors,
    Cleanup,
    Prompts,
}

/// The window's state. `Copy`: views capture it as they do a signal.
#[derive(Clone, Copy)]
pub struct AppState {
    pub categories: Signal<Vec<Category>>,
    pub selected_category_id: Signal<Option<i64>>,
    pub settings_open: Signal<bool>,
    pub route: Signal<Route>,
    /// Bumped by every sidebar navigation, so following a link to the
    /// current page opens it afresh, as a router link did.
    pub visit: Signal<u64>,
    pub schemas: Signal<Vec<SchemaDefinition>>,
    /// Whether `categories` has loaded once (the Library's "No categories
    /// yet" waits for it).
    pub categories_loaded: Signal<bool>,
    backend: Backend,
}

impl AppState {
    /// Makes the store; read the library from context, so call it while
    /// building under [`crate::runtime::with_library`].
    pub fn new() -> Self {
        Self {
            categories: signal_with(Vec::new(), SignalEquals::Never),
            selected_category_id: signal(None),
            settings_open: signal(false),
            route: signal(Route::Library),
            visit: signal(0),
            schemas: signal_with(Vec::new(), SignalEquals::Never),
            categories_loaded: signal(false),
            backend: backend(),
        }
    }

    /// `loadCategories`: reloads the list and snaps the selection to a
    /// category that still exists (the first one, or none).
    pub fn load_categories(self) {
        self.backend.run(
            category_list,
            move |categories: Vec<Category>| {
                let selected = self.selected_category_id.get_untracked();
                let next = if categories.is_empty() {
                    None
                } else if categories.iter().any(|c| Some(c.id) == selected) {
                    selected
                } else {
                    Some(categories[0].id)
                };
                batch(|| {
                    self.categories.set(categories);
                    self.selected_category_id.set(next);
                    self.categories_loaded.set(true);
                });
            },
            |error| log::error!("category_list failed: {error}"),
        );
    }

    /// `loadSchemas`.
    pub fn load_schemas(self) {
        self.backend.run(
            schema_list,
            move |schemas: Vec<SchemaDefinition>| self.schemas.set(schemas),
            |error| log::error!("schema_list failed: {error}"),
        );
    }

    /// The selected category (tracked where it is read).
    pub fn selected_category(self) -> Option<Category> {
        let id = self.selected_category_id.get()?;
        self.categories
            .with(|all| all.iter().find(|c| c.id == id).cloned())
    }

    /// Picks a category from the sidebar: selects it and shows the
    /// Library (`handleCategorySelect`).
    pub fn select_category(self, id: i64) {
        batch(|| {
            self.selected_category_id.set(Some(id));
            self.route.set(Route::Library);
        });
    }

    /// Opens a management page.
    pub fn navigate(self, route: Route) {
        batch(|| {
            self.route.set(route);
            self.visit.update(|n| *n += 1);
        });
    }

    /// Opens or closes Settings.
    pub fn set_settings_open(self, open: bool) {
        self.settings_open.set(open);
    }
}

/// The window's store. Read it while building a view.
pub fn app() -> AppState {
    use_context::<AppState>().expect("the shell provides the app state")
}
