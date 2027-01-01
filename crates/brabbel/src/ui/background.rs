//! The tray icon, desktop notifications and running with the window closed
//! (ADR 0013).

use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use brabbel_audio::Cue;
use brabbel_session::{SessionError, TextTarget};
use gtk::{gio, glib};

use super::session::SessionAction;
use super::{App, channel_name};
use crate::html::to_plain_text;
use crate::notify::{
    NotifyKind, Presence, body_for_server, conversation_id, escapes_bodies, mentions,
    notification_body, notifies_message, parse_target, session_end_text, should_notify,
    target_param, uses_freedesktop_backend,
};
use crate::tray::{Tray, TrayEvent, TrayState};

const SESSION_ENDED_ID: &str = "session-ended";

#[derive(Default)]
pub struct Background {
    tray: Option<Tray>,
    /// What the tray shows, so unchanged states are not sent again.
    tray_state: Option<TrayState>,
    /// A watcher shows the tray icon, so the window can be brought back.
    tray_available: bool,
    /// Held while the window is hidden and a session runs.
    hold: Option<gio::ApplicationHoldGuard>,
    /// Private messages or mentions arrived while the window was not active.
    attention: bool,
    /// Whether GLib sends notifications to a freedesktop server, which may
    /// read the body as markup; `None` until that is known.
    freedesktop_backend: Option<bool>,
    /// Conversation notifications on screen, by notification id.
    shown: HashMap<String, TextTarget>,
}

impl App {
    pub(super) fn setup_background(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(app) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if app.runs_in_background() {
                app.hide_to_background();
                return glib::Propagation::Stop;
            }
            app.disconnect();
            app.save_config();
            glib::Propagation::Proceed
        });

        let weak = Rc::downgrade(self);
        self.window.connect_visible_notify(move |window| {
            if window.is_visible()
                && let Some(app) = weak.upgrade()
            {
                app.background.borrow_mut().hold.take();
                app.clear_attention();
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            if window.is_active()
                && let Some(app) = weak.upgrade()
            {
                app.clear_attention();
                if let Some(target) = app.session.chat.selected_target() {
                    app.withdraw_conversation(target);
                }
            }
        });

        let quit = gio::SimpleAction::new("quit", None);
        let weak = Rc::downgrade(self);
        quit.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
        });
        if let Some(application) = self.window.application() {
            application.add_action(&quit);
            application.set_accels_for_action("app.quit", &["<Control>q"]);
        }
        self.find_notification_backend();
    }

    /// Learns once, without blocking, whether notification bodies need
    /// escaping.
    fn find_notification_backend(self: &Rc<Self>) {
        let forced = std::env::var("GNOTIFICATION_BACKEND").ok();
        // GLib's portal check outside a sandbox: the variable starts with "1".
        let portal = crate::sandboxed()
            || std::env::var("GIO_USE_PORTALS").is_ok_and(|v| v.starts_with('1'));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let gtk_server = gtk_notifications_owned().await;
            if let Some(app) = weak.upgrade() {
                app.background.borrow_mut().freedesktop_backend = Some(uses_freedesktop_backend(
                    forced.as_deref(),
                    portal,
                    gtk_server,
                ));
            }
        });
    }

    /// Whether closing the window keeps the session running: connected or
    /// waiting to reconnect, with "keep running" on and a tray icon shown.
    fn runs_in_background(&self) -> bool {
        close_hides(
            self.config.borrow().notifications.keep_running,
            self.session_alive(),
            self.background.borrow().tray_available,
        )
    }

    /// Connected, or waiting to reconnect.
    fn session_alive(&self) -> bool {
        self.retry.borrow().is_some()
            || self.conn.borrow().as_ref().is_some_and(|c| c.own.is_some())
    }

    fn hide_to_background(&self) {
        {
            let mut background = self.background.borrow_mut();
            if background.hold.is_none()
                && let Some(application) = self.window.application()
            {
                background.hold = Some(application.hold());
            }
        }
        self.window.set_visible(false);
    }

    /// Disconnects, saves and quits, even with the window hidden.
    fn quit(&self) {
        self.disconnect();
        self.save_config();
        if let Some(application) = self.window.application() {
            application.quit();
        }
    }

    /// Presents the window with the conversation of an
    /// `app.open-conversation` parameter; unknown targets only present it.
    pub fn open_conversation(&self, param: &str) {
        self.window.present();
        let Some(target) = parse_target(param) else {
            return;
        };
        if !self.session_alive() {
            return;
        }
        self.session.chat.select(target);
        if self.session.split.is_collapsed() {
            self.session.split.set_show_sidebar(false);
        }
    }

    // Tray

    fn tray_state(&self) -> Option<TrayState> {
        let attention = self.background.borrow().attention;
        if let Some(retry) = self.retry.borrow().as_ref() {
            return Some(TrayState {
                header: "Reconnecting …".to_string(),
                muted: retry.muted || retry.deafened,
                deafened: retry.deafened,
                transmitting: false,
                reconnecting: true,
                attention,
            });
        }
        let conn = self.conn.borrow();
        let conn = conn.as_ref().filter(|c| c.own.is_some())?;
        let header = match conn
            .own_channel()
            .and_then(|id| conn.model.channels.get(&id))
        {
            Some(channel) => format!("{} · {}", conn.entry.name, channel_name(channel)),
            None => conn.entry.name.clone(),
        };
        Some(TrayState {
            header,
            muted: conn.muted || conn.deafened,
            deafened: conn.deafened,
            transmitting: conn.own.is_some_and(|own| conn.talking.contains(&own)),
            reconnecting: false,
            attention,
        })
    }

    /// Shows the tray once connected; a reconnected session keeps its tray.
    pub(super) fn start_tray(self: &Rc<Self>) {
        if self.background.borrow().tray.is_some() {
            self.update_tray();
            return;
        }
        let Some(state) = self.tray_state() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let tray = Tray::start(state.clone(), move |event| {
            if let Some(app) = weak.upgrade() {
                app.on_tray_event(event);
            }
        });
        let mut background = self.background.borrow_mut();
        background.tray = Some(tray);
        background.tray_state = Some(state);
    }

    /// Brings the tray up to date, or removes it without a session.
    pub(super) fn update_tray(&self) {
        let state = self.tray_state();
        let mut background = self.background.borrow_mut();
        let Some(state) = state else {
            background.tray = None;
            background.tray_state = None;
            background.tray_available = false;
            return;
        };
        if background.tray_state.as_ref() == Some(&state) {
            return;
        }
        if let Some(tray) = &background.tray {
            tray.update(state.clone());
            background.tray_state = Some(state);
        }
    }

    fn on_tray_event(self: &Rc<Self>, event: TrayEvent) {
        // Events can still arrive from a tray that was just removed.
        if self.background.borrow().tray.is_none() {
            return;
        }
        let connected = self.retry.borrow().is_none() && self.session_alive();
        let tray_available = self.background.borrow().tray_available;
        match event {
            TrayEvent::ToggleWindow
                if self.window.is_visible() && can_hide(self.session_alive(), tray_available) =>
            {
                self.hide_to_background();
            }
            TrayEvent::ToggleWindow | TrayEvent::Show => self.window.present(),
            TrayEvent::SetMuted(muted) if connected => {
                self.on_session_action(SessionAction::SetMute(muted));
            }
            TrayEvent::SetDeafened(deafened) if connected => {
                self.on_session_action(SessionAction::SetDeaf(deafened));
            }
            // While reconnecting, the change applies once the session is back.
            TrayEvent::SetMuted(_) | TrayEvent::SetDeafened(_) => self.change_retry_state(event),
            TrayEvent::Disconnect => {
                self.disconnect();
                self.window.present();
            }
            TrayEvent::Quit => self.quit(),
            TrayEvent::Available(available) => {
                self.background.borrow_mut().tray_available = available;
                // Nothing else would bring a hidden window back.
                if !available && !self.window.is_visible() {
                    self.window.present();
                }
            }
        }
    }

    fn change_retry_state(&self, event: TrayEvent) {
        let state = {
            let mut retry = self.retry.borrow_mut();
            let Some(retry) = retry.as_mut() else { return };
            match event {
                TrayEvent::SetMuted(muted) => retry.set_muted(muted),
                TrayEvent::SetDeafened(deafened) => retry.set_deafened(deafened),
                _ => return,
            }
            (retry.muted || retry.deafened, retry.deafened)
        };
        self.session.set_self_state(state.0, state.1);
        self.update_tray();
    }

    fn clear_attention(&self) {
        if std::mem::take(&mut self.background.borrow_mut().attention) {
            self.update_tray();
        }
    }

    /// Removes the tray and the notifications of a session that ended for
    /// good. The hold goes once the window is shown again.
    pub(super) fn end_background(&self) {
        {
            let mut background = self.background.borrow_mut();
            background.tray = None;
            background.tray_state = None;
            background.tray_available = false;
            background.attention = false;
        }
        self.withdraw_where(|_| true);
    }

    /// For a session that ended for good: shows the window again if it was
    /// hidden, with a notification for a kick, a ban or a stopped reconnect.
    pub(super) fn surface_session_end(
        &self,
        error: Option<&SessionError>,
        reconnecting: bool,
        server: &str,
    ) {
        if self.window.is_visible() {
            return;
        }
        self.window.present();
        let text = error.and_then(|e| session_end_text(e, reconnecting));
        if let Some(text) = text
            && should_notify(
                &self.config.borrow().notifications,
                false,
                NotifyKind::SessionEnded,
            )
        {
            self.send_notification(
                SESSION_ENDED_ID,
                &format!("Disconnected from {server}"),
                &text,
                None,
            );
        }
    }

    // Notifications

    /// Notifies about a received message, if the settings ask for it, and
    /// flags the tray for private messages and mentions.
    pub(super) fn notify_message(
        &self,
        sender: &str,
        html: &str,
        target: TextTarget,
        private: bool,
    ) {
        let (own_name, channel) = {
            let conn = self.conn.borrow();
            let Some(conn) = conn.as_ref() else { return };
            let channel = match target {
                TextTarget::Channel(id) => conn
                    .model
                    .channels
                    .get(&id)
                    .map(|c| channel_name(c).to_string()),
                TextTarget::User(_) => None,
            };
            (
                conn.own_user().map(|u| u.name.clone()).unwrap_or_default(),
                channel,
            )
        };
        let mentioned = !private && mentions(&to_plain_text(html), &own_name);
        let active = self.window.is_active();
        if (private || mentioned) && !active {
            self.background.borrow_mut().attention = true;
            self.update_tray();
        }
        if !notifies_message(
            &self.config.borrow().notifications,
            active,
            private,
            mentioned,
        ) {
            return;
        }
        let title = match channel {
            Some(channel) => format!("{sender} in {channel}"),
            None => sender.to_string(),
        };
        self.send_notification(
            &conversation_id(target),
            &title,
            &notification_body(html),
            Some(target),
        );
    }

    /// Plays the sound for someone entering or leaving the own channel and
    /// notifies about it, as far as the settings ask for either.
    pub(super) fn announce_presence(&self, presence: Presence, name: &str, channel_id: u32) {
        let (cue, kind, verb) = match presence {
            Presence::Joined => (Cue::Joined, NotifyKind::Join, "joined"),
            Presence::Left => (Cue::Left, NotifyKind::Leave, "left"),
        };
        if self.config.borrow().notifications.channel_sounds {
            self.controls.play_cue(cue);
        }
        if !should_notify(
            &self.config.borrow().notifications,
            self.window.is_active(),
            kind,
        ) {
            return;
        }
        let channel = {
            let conn = self.conn.borrow();
            let Some(conn) = conn.as_ref() else { return };
            conn.model
                .channels
                .get(&channel_id)
                .map(|c| channel_name(c).to_string())
                .unwrap_or_default()
        };
        self.send_notification(
            &format!("presence-{channel_id}"),
            &format!("{name} {verb} {channel}"),
            "",
            Some(TextTarget::Channel(channel_id)),
        );
    }

    /// Sends a notification whose texts are plain text; clicking it opens
    /// `target`, or just the window.
    fn send_notification(&self, id: &str, title: &str, body: &str, target: Option<TextTarget>) {
        let Some(application) = self.window.application() else {
            return;
        };
        let notification = gio::Notification::new(title);
        if !body.is_empty() {
            // The portal and GNOME Shell take the body as plain text;
            // freedesktop servers may read it as markup.
            if escapes_bodies(self.background.borrow().freedesktop_backend) {
                notification.set_body(Some(&body_for_server(body)));
            } else {
                notification.set_body(Some(body));
            }
        }
        if let Some(target) = target {
            notification.set_default_action_and_target_value(
                "app.open-conversation",
                Some(&target_param(target).to_variant()),
            );
            self.background
                .borrow_mut()
                .shown
                .insert(id.to_string(), target);
        }
        application.send_notification(Some(id), &notification);
    }

    /// Withdraws the notifications of a conversation; any channel stands
    /// for the channel conversation.
    pub(super) fn withdraw_conversation(&self, target: TextTarget) {
        self.withdraw_where(|shown| match (shown, target) {
            (TextTarget::Channel(_), TextTarget::Channel(_)) => true,
            (shown, target) => shown == target,
        });
    }

    /// Withdraws the private conversation notifications, whose sessions
    /// mean other users after a reconnect.
    pub(super) fn withdraw_private_notifications(&self) {
        self.withdraw_where(|shown| matches!(shown, TextTarget::User(_)));
    }

    fn withdraw_where(&self, matches: impl Fn(TextTarget) -> bool) {
        let ids: Vec<String> = {
            let mut background = self.background.borrow_mut();
            let ids = background
                .shown
                .iter()
                .filter(|(_, target)| matches(**target))
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                background.shown.remove(id);
            }
            ids
        };
        let Some(application) = self.window.application() else {
            return;
        };
        for id in ids {
            application.withdraw_notification(&id);
        }
    }
}

/// Whether `org.gtk.Notifications` has an owner on the session bus, which
/// makes GLib use its GTK backend.
async fn gtk_notifications_owned() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    bus.call_future(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&("org.gtk.Notifications",).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("valid type")),
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
    .is_some_and(|(owned,)| owned)
}

/// Whether the window may go away while the session runs on: only the tray
/// icon brings it back.
fn can_hide(session_alive: bool, tray_available: bool) -> bool {
    session_alive && tray_available
}

/// Whether closing the window hides it. Otherwise closing disconnects and
/// quits.
fn close_hides(keep_running: bool, session_alive: bool, tray_available: bool) -> bool {
    keep_running && can_hide(session_alive, tray_available)
}

#[cfg(test)]
mod tests {
    use super::{can_hide, close_hides};

    #[test]
    fn closing_hides_only_with_a_session_and_a_tray_icon() {
        assert!(close_hides(true, true, true));
        // Without a tray icon nothing would bring the window back.
        assert!(!close_hides(true, true, false));
        assert!(!close_hides(true, false, true));
        assert!(!close_hides(false, true, true));
        assert!(!close_hides(false, false, false));
    }

    #[test]
    fn the_tray_hides_the_window_only_while_its_icon_is_shown() {
        assert!(can_hide(true, true));
        assert!(!can_hide(true, false));
        assert!(!can_hide(false, true));
    }
}
