//! Opening `mumble://` links (ADR 0017).

use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::Command;
use gtk::{gio, glib};

use super::{App, dialogs};
use crate::mumble_link::{self, MumbleLink};
use crate::store::ServerEntry;

/// A channel to join once the connection to a server is up.
#[derive(Debug, Clone)]
pub(super) struct PendingJoin {
    /// [`ServerEntry::key`] of the server.
    pub server: String,
    pub channel: Vec<String>,
}

/// Where a link was clicked. Links from outside the app (desktop handler,
/// command line, D-Bus) ask before they connect or move the user; links in
/// brabbel's own chat, channel descriptions and comments do not (ADR 0017).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkOrigin {
    External,
    InApp,
}

/// The window's action group for links clicked inside the app. It is
/// inserted on the window rather than added as `win.` or `app.` action,
/// because GTK exports those over D-Bus, where other programs could use
/// them to skip the confirmation.
const LINK_ACTIONS: &str = "links";

/// The action that labels activate for an in-app `mumble://` link.
pub const OPEN_IN_APP_LINK: &str = "links.open";

impl App {
    pub(super) fn install_link_actions(self: &Rc<Self>) {
        let open = gio::SimpleAction::new("open", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        open.connect_activate(move |_, param| {
            if let (Some(app), Some(uri)) = (weak.upgrade(), param.and_then(|p| p.str())) {
                app.open_link(uri, LinkOrigin::InApp);
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&open);
        self.window.insert_action_group(LINK_ACTIONS, Some(&group));
    }

    /// Connects to the server of a `mumble://` link and joins its channel.
    pub fn open_link(self: &Rc<Self>, uri: &str, origin: LinkOrigin) {
        let link = match mumble_link::parse(uri) {
            Ok(link) => link,
            Err(err) => {
                dialogs::error_dialog(&self.window, "Cannot Open Link", &err.to_string());
                return;
            }
        };
        let target = link_entry(&link);
        let key = target.key();
        // Names shown in dialogs come from the saved list where possible:
        // a link's title is chosen by whoever wrote the link.
        let saved_name = self
            .saved_index(&key)
            .and_then(|i| self.config.borrow().servers.get(i).map(|e| e.name.clone()));
        let current = self.conn.borrow().as_ref().map(|conn| conn.entry.clone());
        let step = next_step(
            origin,
            current.as_ref().map(ServerEntry::key).as_deref(),
            self.is_in_channel(&link.channel),
            &key,
            !link.channel.is_empty(),
            saved_name.is_some(),
        );
        let path = link.channel.join("/");
        match step {
            Step::Stay => {}
            Step::Join { confirm: false } => self.join_on_current(&key, &link.channel),
            Step::Join { confirm: true } => {
                let server = current.map(|entry| entry.name).unwrap_or_default();
                let body = format!("Join “{path}” on “{server}”?");
                self.confirm_link("Join Channel?", &body, "Join", move |app| {
                    app.join_on_current(&key, &link.channel);
                });
            }
            Step::Switch => {
                // An unknown server then opens the add dialog, which asks
                // again with the full address.
                let body = format!(
                    "You will leave “{}” and connect to “{}”.",
                    current.map(|entry| entry.name).unwrap_or_default(),
                    saved_name.unwrap_or(target.host)
                );
                self.confirm_link("Switch Server?", &body, "Switch", move |app| {
                    app.connect_link(link.clone());
                });
            }
            Step::Connect { confirm: true } => {
                let name = saved_name.unwrap_or_default();
                let body = if link.channel.is_empty() {
                    format!("Connect to “{name}”?")
                } else {
                    format!("Connect to “{name}” and join “{path}”?")
                };
                self.confirm_link("Connect to Server?", &body, "Connect", move |app| {
                    app.connect_link(link.clone());
                });
            }
            Step::Connect { confirm: false } | Step::AddServer => self.connect_link(link),
        }
    }

    /// Asks before a link connects or moves the user; `on_accept` runs on
    /// the accepting response.
    fn confirm_link(
        self: &Rc<Self>,
        heading: &str,
        body: &str,
        accept: &str,
        on_accept: impl Fn(&Rc<App>) + 'static,
    ) {
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .close_response("cancel")
            .default_response("accept")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("accept", accept)]);
        dialog.set_response_appearance("accept", adw::ResponseAppearance::Suggested);
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "accept"
                && let Some(app) = weak.upgrade()
            {
                on_accept(&app);
            }
        });
        dialog.present(Some(&self.window));
    }

    /// Joins `channel` if the current connection is still to `server`:
    /// at once when it is up, otherwise once it is.
    fn join_on_current(&self, server: &str, channel: &[String]) {
        let synced = match self.conn.borrow().as_ref() {
            Some(conn) if conn.entry.key() == server => conn.own.is_some(),
            _ => return,
        };
        if synced {
            self.join_path(channel);
        } else {
            self.set_pending_join(server, channel);
        }
    }

    /// Whether the user is in the channel at `path` already.
    fn is_in_channel(&self, path: &[String]) -> bool {
        let conn = self.conn.borrow();
        conn.as_ref().is_some_and(|conn| {
            conn.own_channel().is_some()
                && mumble_link::find_channel(&conn.model.channels, path) == conn.own_channel()
        })
    }

    /// Connects to a saved server, or offers to save an unknown one first.
    fn connect_link(self: &Rc<Self>, link: MumbleLink) {
        let target = link_entry(&link);
        let key = target.key();
        if let Some(index) = self.saved_index(&key) {
            self.set_pending_join(&key, &link.channel);
            self.connect(index, link.password);
            return;
        }
        let weak = Rc::downgrade(self);
        dialogs::server_dialog_for_link(&self.window, &target, move |entry| {
            let Some(app) = weak.upgrade() else { return };
            let key = entry.key();
            let index = {
                let mut config = app.config.borrow_mut();
                config.servers.push(entry);
                config.servers.len() - 1
            };
            app.save_config();
            app.refresh_servers();
            app.set_pending_join(&key, &link.channel);
            app.connect(index, link.password.clone());
        });
    }

    /// The index of the saved server with this [`ServerEntry::key`].
    fn saved_index(&self, key: &str) -> Option<usize> {
        self.config
            .borrow()
            .servers
            .iter()
            .position(|entry| entry.key() == key)
    }

    fn set_pending_join(&self, server: &str, channel: &[String]) {
        *self.pending_join.borrow_mut() = (!channel.is_empty()).then(|| PendingJoin {
            server: server.to_string(),
            channel: channel.to_vec(),
        });
    }

    /// Joins the channel a link asked for, once the connection to its server
    /// is up.
    pub(super) fn finish_pending_join(&self) {
        let Some(pending) = self.pending_join.borrow_mut().take() else {
            return;
        };
        let matches = self
            .conn
            .borrow()
            .as_ref()
            .is_some_and(|conn| conn.entry.key() == pending.server);
        if matches {
            self.join_path(&pending.channel);
        }
    }

    fn join_path(&self, path: &[String]) {
        if path.is_empty() {
            return;
        }
        let conn = self.conn.borrow();
        let Some(conn) = conn.as_ref() else { return };
        match mumble_link::find_channel(&conn.model.channels, path) {
            Some(id) if conn.own_channel() == Some(id) => {}
            Some(id) => conn.handle.send(Command::JoinChannel(id)),
            None => {
                self.toast(&format!("There is no channel “{}”", path.join("/")));
            }
        }
    }
}

/// What opening a link does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The user is where the link points already.
    Stay,
    /// Join a channel on the current server.
    Join { confirm: bool },
    /// Leave the current server for another; always asks.
    Switch,
    /// Connect to a saved server.
    Connect { confirm: bool },
    /// Offer to save an unknown server; the add dialog asks.
    AddServer,
}

/// Decides what a link does. `current` is the key of the server the user is
/// connected to, `in_channel` whether they are in the linked channel already.
fn next_step(
    origin: LinkOrigin,
    current: Option<&str>,
    in_channel: bool,
    link_server: &str,
    has_channel: bool,
    saved: bool,
) -> Step {
    let confirm = origin == LinkOrigin::External;
    match current {
        Some(server) if server == link_server => {
            if has_channel && !in_channel {
                Step::Join { confirm }
            } else {
                Step::Stay
            }
        }
        Some(_) => Step::Switch,
        None if saved => Step::Connect { confirm },
        None => Step::AddServer,
    }
}

/// The server entry a link describes, for matching and for the add dialog.
fn link_entry(link: &MumbleLink) -> ServerEntry {
    ServerEntry {
        name: link.title.clone().unwrap_or_else(|| link.host.clone()),
        host: link.host.clone(),
        port: link.port,
        username: link
            .username
            .clone()
            .unwrap_or_else(|| gtk::glib::user_name().to_string_lossy().into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::LinkOrigin::{External, InApp};
    use super::*;

    const HERE: &str = "here:64738";
    const THERE: &str = "there:64738";

    #[test]
    fn external_links_ask_before_connecting_to_a_saved_server() {
        assert_eq!(
            next_step(External, None, false, HERE, true, true),
            Step::Connect { confirm: true }
        );
        assert_eq!(
            next_step(InApp, None, false, HERE, true, true),
            Step::Connect { confirm: false }
        );
    }

    #[test]
    fn external_links_ask_before_moving_to_another_channel() {
        assert_eq!(
            next_step(External, Some(HERE), false, HERE, true, true),
            Step::Join { confirm: true }
        );
        assert_eq!(
            next_step(InApp, Some(HERE), false, HERE, true, true),
            Step::Join { confirm: false }
        );
    }

    #[test]
    fn links_to_where_the_user_is_do_nothing() {
        for origin in [External, InApp] {
            assert_eq!(
                next_step(origin, Some(HERE), true, HERE, true, true),
                Step::Stay
            );
            assert_eq!(
                next_step(origin, Some(HERE), false, HERE, false, true),
                Step::Stay
            );
        }
    }

    #[test]
    fn leaving_a_server_always_asks() {
        for origin in [External, InApp] {
            for saved in [true, false] {
                assert_eq!(
                    next_step(origin, Some(HERE), false, THERE, true, saved),
                    Step::Switch
                );
            }
        }
    }

    #[test]
    fn unknown_servers_go_through_the_add_dialog() {
        for origin in [External, InApp] {
            assert_eq!(
                next_step(origin, None, false, THERE, true, false),
                Step::AddServer
            );
        }
    }
}
