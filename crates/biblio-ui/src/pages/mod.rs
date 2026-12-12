//! One module per v0.10.0 route.

mod authors;
mod cleanup;
mod library;
mod name_table;
mod prompts;
mod tags;

use crate::store::Route;
use nsh_core::prelude::*;

/// The page of `route`.
pub fn page(route: Route) -> AnyElement {
    match route {
        Route::Library => library::page(),
        Route::Tags => tags::page(),
        Route::Authors => authors::page(),
        Route::Cleanup => cleanup::page(),
        Route::Prompts => prompts::page(),
    }
}
