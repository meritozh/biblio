//! One module per v0.10.0 route.

mod library;
mod categories;
mod schemas;
mod tags;
mod authors;
mod cleanup;
mod prompts;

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
