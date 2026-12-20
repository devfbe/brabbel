//! brabbel: a Mumble client for the Linux desktop.

mod html;
mod image;
mod mumble_link;
mod notify;
mod rich_text;
mod status_icon;
mod store;
mod tray;
mod ui;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;

pub const APP_ID: &str = "io.github.devfbe.Brabbel";

/// Whether the app runs in Flatpak.
pub fn sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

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

    let app = adw::Application::builder()
        .application_id(APP_ID)
        // `mumble://` links from the desktop file or the command line
        // (ADR 0017); a running instance receives them over D-Bus.
        .flags(gtk::gio::ApplicationFlags::HANDLES_OPEN)
        .build();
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
    // The window's controller, for app actions such as notification clicks.
    let ui_app: Rc<RefCell<Weak<ui::App>>> = Rc::default();
    let open_conversation =
        gtk::gio::SimpleAction::new("open-conversation", Some(glib::VariantTy::STRING));
    let (weak_app, ui) = (app.downgrade(), ui_app.clone());
    open_conversation.connect_activate(move |_, param| {
        let target = param.and_then(|p| p.str()).unwrap_or_default();
        match ui.borrow().upgrade() {
            Some(ui) => ui.open_conversation(target),
            // Clicked after a restart: there is no conversation to open.
            None => {
                if let Some(app) = weak_app.upgrade() {
                    app.activate();
                }
            }
        }
    });
    app.add_action(&open_conversation);

    let handle = runtime.handle().clone();
    let ui = ui_app.clone();
    app.connect_open(move |app, files, _hint| {
        app.activate();
        let Some(window) = ui.borrow().upgrade() else {
            return;
        };
        // One link at a time: each would replace the last connection.
        let uri = files
            .iter()
            .map(|file| file.uri().to_string())
            .rfind(|uri| mumble_link::is_mumble_link(uri));
        match uri {
            Some(uri) => window.open_link(&uri, ui::LinkOrigin::External),
            None => tracing::warn!("ignoring files that are not mumble:// links"),
        }
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let window = ui::App::new(app, handle.clone(), store::Store::xdg());
        *ui_app.borrow_mut() = Rc::downgrade(&window);
        window.present();
        // The window keeps itself alive through its signal handlers' weak
        // references only, so hold one strong reference for the app's lifetime.
        std::mem::forget(window);
    });
    app.run()
}
