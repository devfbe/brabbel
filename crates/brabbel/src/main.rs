//! brabbel: a Mumble client for the Linux desktop.

mod html;
mod image;
mod notify;
mod rich_text;
mod store;
mod tray;
mod ui;

use adw::prelude::*;
use gtk::glib;

pub const APP_ID: &str = "io.github.devfbe.Brabbel";

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("brabbel-net")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("could not start the network runtime: {err}");
            return glib::ExitCode::FAILURE;
        }
    };

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(ui::STYLE);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            // Running from the source tree, the icons are not installed yet.
            #[cfg(debug_assertions)]
            gtk::IconTheme::for_display(&display)
                .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
        }
        gtk::Window::set_default_icon_name(APP_ID);
    });
    let handle = runtime.handle().clone();
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let window = ui::App::new(app, handle.clone(), store::Store::xdg());
        window.present();
        // The window keeps itself alive through its signal handlers' weak
        // references only, so hold one strong reference for the app's lifetime.
        std::mem::forget(window);
    });
    app.run()
}
