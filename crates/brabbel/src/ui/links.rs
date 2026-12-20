//! Opening `mumble://` links (ADR 0017).

use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::Command;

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

impl App {
    /// Connects to the server of a `mumble://` link and joins its channel.
    pub fn open_link(self: &Rc<Self>, uri: &str) {
        let link = match mumble_link::parse(uri) {
            Ok(link) => link,
            Err(err) => {
                dialogs::error_dialog(&self.window, "Cannot Open Link", &err.to_string());
                return;
            }
        };
        let target = link_entry(&link);
        let key = target.key();

        let current = self
            .conn
            .borrow()
            .as_ref()
            .map(|conn| (conn.entry.clone(), conn.own.is_some()));
        match current {
            Some((entry, synced)) if entry.key() == key => {
                if synced {
                    self.join_path(&link.channel);
                } else {
                    // Joined when the connection is up.
                    self.set_pending_join(&key, &link.channel);
                }
            }
            Some((entry, _)) => {
                let dialog = adw::AlertDialog::builder()
                    .heading("Switch Server?")
                    .body(format!(
                        "You will leave “{}” and connect to “{}”.",
                        entry.name,
                        self.saved_index(&key)
                            .and_then(|i| self.config.borrow().servers.get(i).cloned())
                            .map_or(target.name.clone(), |e| e.name)
                    ))
                    .close_response("cancel")
                    .default_response("switch")
                    .build();
                dialog.add_responses(&[("cancel", "Cancel"), ("switch", "Switch")]);
                dialog.set_response_appearance("switch", adw::ResponseAppearance::Suggested);
                let weak = Rc::downgrade(self);
                dialog.connect_response(None, move |_, response| {
                    if response == "switch"
                        && let Some(app) = weak.upgrade()
                    {
                        app.connect_link(link.clone());
                    }
                });
                dialog.present(Some(&self.window));
            }
            None => self.connect_link(link),
        }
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
