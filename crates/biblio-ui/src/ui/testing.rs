use super::Palette;
use nsh_core::{
    element::Root,
    platform::{Environment, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Props)]
struct TestWindowProps {
    content: Option<Renderer<bool>>,
}

#[component]
fn TestWindow(props: TestWindowProps) -> impl IntoElement {
    provide_context(Palette(signal(false)));
    props
        .content
        .expect("test window content")
        .render("control", true)
        .w_full()
        .h_full()
}

/// Starts a headless macOS engine at 1200×800 with only the element `build`
/// returns, under the Porcelain palette.
pub(crate) fn mount(build: impl Fn() -> AnyElement + Send + Sync + 'static) -> Headless {
    let build = Arc::new(build);
    let root = Root::new::<TestWindow>(move || {
        let build = build.clone();
        TestWindowProps {
            content: Some(Renderer::new(move |_: &bool| build())),
        }
    })
    .app_id(crate::APP_ID);
    Headless::start(EngineConfig {
        environment: Environment {
            os: Os::MacOs,
            ..Default::default()
        },
        viewport: size(px(1200.), px(800.)),
        ..EngineConfig::new(root)
    })
    .expect("start the headless test window")
}
