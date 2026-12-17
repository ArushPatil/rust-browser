//! Step 2 of the Rust browser: a window you can browse with. Servo draws pages by default;
//! sites on `sites/webview2-sites.txt` open in the system webview (WebView2 or WebKit),
//! and any tab can switch engines from the toolbar.
//!
//! Run: `cargo run -p browser --release [address]`.

mod address;
mod app;
mod keys;
mod menu;
mod rules;
mod tabs;
mod ui;

use anyhow::Result;
use winit::event_loop::EventLoop;

/// The default log filter. Servo logs every CSS rule it can't parse and every icon it can't
/// decode, which buries the browser's own messages; those go quiet unless asked for with
/// `RUST_LOG`. Webrender's "missing optimized shader" lines are expected on Windows (it only
/// ships optimized shaders for GLES) and harmless.
const LOG_FILTER: &str = "info,script::dom::window=warn,net::image_cache=error,\
    script::event_loop::document_loader=error,webrender::device::gl=error,\
    webrender::shade=error,style=warn";

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER)).init();
    let start = std::env::args().nth(1).map(|text| address::parse(&text));
    engine_servo::install_crypto_provider();

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(start, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    app.finish()
}
