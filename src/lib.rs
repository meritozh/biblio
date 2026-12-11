//! The app's crate as `nsh.json` names it (`"rust": "."`): the UI set
//! `nsh run` and `nsh package` build the app from, with its root component
//! ([`App`], `nsh.json` `"root"`) and the fonts it ships.

pub use biblio_ui::App;
use nsh_core::prelude::*;

#[native_module("biblio/native")]
fn native(registry: &mut Registry) {
    // Registers TextView and NSH's built-in Sparkle-style update prompt window
    // (`nsh_base::updater_prompt::install`) for `prompt_for_update`.
    nsh_base::parts::text_view(registry);
    registry.register::<App>();
    registry.assets(biblio_ui::assets());
}
