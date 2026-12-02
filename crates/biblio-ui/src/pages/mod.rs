//! One module per v0.10.0 route.

mod authors;
mod categories;
mod cleanup;
mod library;
mod name_table;
mod prompts;
mod schemas;
mod tags;

use crate::store::Route;
use nsh_core::prelude::*;

/// The page of `route`.
pub fn page(route: Route) -> AnyElement {
    match route {
        Route::Library => library::page(),
        Route::Categories => categories::page(),
        Route::Schemas => schemas::page(),
        Route::Tags => tags::page(),
        Route::Authors => authors::page(),
        Route::Cleanup => cleanup::page(),
        Route::Prompts => prompts::page(),
    }
}
