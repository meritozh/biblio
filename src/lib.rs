//! The app's crate as `nsh.json` names it (`"rust": "."`): the UI set
//! `nsh run` and `nsh package` build the app from, with its root component
//! ([`App`], `nsh.json` `"root"`) and the fonts it ships.

pub use biblio_ui::App;
use nsh_core::prelude::*;

#[native_module("biblio/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.assets(biblio_ui::assets());
}
