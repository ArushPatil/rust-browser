//! Step 1 validation spike for the Rust browser. See the README for how to run it.

mod app;
mod cli;
mod keys;
mod results;
mod scenarios;

use anyhow::Result;
use winit::event_loop::EventLoop;

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let command = cli::parse(std::env::args().skip(1))?;
    engine_servo::install_crypto_provider();

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(command, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    app.finish()
}
