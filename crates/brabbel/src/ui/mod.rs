//! The application window and the controller that connects the session,
//! the audio engine and the widgets (ADR 0010).

mod audio_restart;
mod avatar;
mod background;
mod channel_info;
mod chat;
mod devices;
mod dialogs;
mod identicon;
mod identity;
mod links;
mod preferences;
mod push_to_talk;
mod reconnect;
mod server_list;
mod session;
mod tree;
mod tree_rows;
mod user_card;
mod user_prefs;

pub use links::{LinkOrigin, OPEN_IN_APP_LINK};

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use brabbel_audio::devices::DeviceKind;
use brabbel_audio::{AudioControls, AudioEngine, AudioEvent, TransmitMode};
use brabbel_session::{
    Command, ConnectConfig, Event, Identity, IncomingAudio, RejectType, ServerModel, SessionError,
    SessionHandle, TextTarget,
};
use gtk::{gio, glib};

use crate::html::to_plain_text;
use crate::notify::{Presence, presence_change};
use crate::store::{Config, ServerEntry, Store, UserPrefs};
use audio_restart::AudioRestart;
use push_to_talk::{PortalEvent, PushToTalkPortal};
use reconnect::Retry;
use server_list::{ServerAction, ServerListPage};
use session::{SessionAction, SessionPage};
use user_card::UserCardInfo;
use user_prefs::{UserPrefsBook, effective_gain};

const METER_INTERVAL: Duration = Duration::from_millis(33);
const SAVE_DELAY: Duration = Duration::from_secs(1);

pub const STYLE: &str = include_str!("style.css");

/// One server connection, from the first attempt to the disconnect.
struct Connection {
    index: usize,
    entry: ServerEntry,
    password: Option<String>,
    handle: SessionHandle,
    audio_in: crossbeam_channel::Receiver<IncomingAudio>,
    engine: Option<AudioEngine>,
    model: ServerModel,
    own: Option<u32>,
    talking: HashSet<u32>,
    muted: bool,
    deafened: bool,
    udp: bool,
    latency_ms: Option<f32>,
    tree_dirty: bool,
    /// Channel descriptions by description hash.
    descriptions: HashMap<Vec<u8>, String>,
    /// Channels whose description was requested and has not arrived yet.
    description_requests: HashSet<u32>,
    /// Users whose comment was requested and has not arrived yet.
    comment_requests: HashSet<u32>,
    connected_at: Option<Instant>,
    /// The reconnect backoff this connection came back with, if it did.
    backoff: Option<reconnect::Backoff>,
    /// Set while a new engine is to be started after PipeWire was lost or
    /// the engine could not start.
    audio_restart: Option<AudioRestart>,
}

impl Connection {
    fn own_user(&self) -> Option<&brabbel_session::User> {
        self.own.and_then(|s| self.model.users.get(&s))
    }

    fn own_channel(&self) -> Option<u32> {
        self.own_user().map(|u| u.channel_id)
    }

    fn user_name(&self, session: u32) -> String {
        self.model
            .users
            .get(&session)
            .map(|u| u.name.clone())
            .unwrap_or_else(|| format!("User {session}"))
    }
}

pub struct App {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    nav: adw::NavigationView,
    servers: RefCell<ServerListPage>,
    session: Rc<SessionPage>,
    store: Store,
    config: RefCell<Config>,
    user_prefs: RefCell<UserPrefsBook>,
    identity: RefCell<Option<Identity>>,
    runtime: tokio::runtime::Handle,
    controls: Arc<AudioControls>,
    /// Bound on first use of push-to-talk, then kept for the app's lifetime.
    push_to_talk: RefCell<Option<PushToTalkPortal>>,
    conn: RefCell<Option<Connection>>,
    /// Set from a lost connection until it is back or given up (ADR 0015).
    retry: RefCell<Option<Retry>>,
    generation: Cell<u64>,
    save_pending: Cell<bool>,
    background: RefCell<background::Background>,
    devices: devices::Devices,
    /// The channel a `mumble://` link asked for (ADR 0017).
    pending_join: RefCell<Option<links::PendingJoin>>,
}

impl App {
    pub fn new(app: &adw::Application, runtime: tokio::runtime::Handle, store: Store) -> Rc<Self> {
        let config = store.load_config();
        let controls = Arc::new(AudioControls::default());
        controls.set_threshold_db(config.audio.threshold_db);
        controls.set_noise_suppression(config.audio.noise_suppression);
        controls.set_agc(config.audio.agc);
        controls.set_agc_max_gain_db(config.audio.agc_max_gain_db);
        controls.set_transmit_mode(transmit_mode(config.audio.push_to_talk));
        let user_prefs = RefCell::new(UserPrefsBook::new(&config.user_prefs));
        let identity = match store.load_or_create_identity() {
            Ok(identity) => Some(identity),
            Err(err) => {
                tracing::error!("no client certificate: {err}");
                None
            }
        };

        let this = Rc::new_cyclic(|weak: &Weak<App>| {
            let session = SessionPage::new({
                let weak = weak.clone();
                move |action| {
                    if let Some(app) = weak.upgrade() {
                        app.on_session_action(action);
                    }
                }
            });
            let servers = ServerListPage::new();
            let nav = adw::NavigationView::new();
            nav.add(&servers.page);
            let toasts = adw::ToastOverlay::new();
            toasts.set_child(Some(&nav));
            let window = adw::ApplicationWindow::builder()
                .application(app)
                .title("brabbel")
                .default_width(1000)
                .default_height(680)
                // Tiling compositors ignore the minimum size and cut off what
                // does not fit, the message entry first, so keep it small.
                .width_request(280)
                .height_request(210)
                .content(&toasts)
                .build();
            let breakpoint = adw::Breakpoint::new(
                adw::BreakpointCondition::parse("max-width: 640sp").expect("valid condition"),
            );
            breakpoint.add_setter(&session.split, "collapsed", Some(&true.to_value()));
            window.add_breakpoint(breakpoint);

            App {
                window,
                toasts,
                nav,
                servers: RefCell::new(servers),
                session,
                store,
                config: RefCell::new(config),
                user_prefs,
                identity: RefCell::new(identity),
                runtime,
                controls,
                push_to_talk: RefCell::new(None),
                conn: RefCell::new(None),
                retry: RefCell::new(None),
                generation: Cell::new(0),
                save_pending: Cell::new(false),
                background: RefCell::default(),
                devices: devices::Devices::default(),
                pending_join: RefCell::new(None),
            }
        });
        this.setup();
        this
    }

    pub fn present(self: &Rc<Self>) {
        self.window.present();
        if self.config.borrow().audio.push_to_talk {
            self.start_push_to_talk();
        }
        if self.identity.borrow().is_none() {
            self.toast("Could not load or create your certificate; connecting without one");
        }
    }

    fn setup(self: &Rc<Self>) {
        let add = gio::SimpleAction::new("add-server", None);
        let weak = Rc::downgrade(self);
        add.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.add_server();
            }
        });
        self.window.add_action(&add);

        let about = gio::SimpleAction::new("about", None);
        let window = self.window.clone();
        about.connect_activate(move |_, _| dialogs::about_dialog(&window));
        self.window.add_action(&about);

        let preferences = gio::SimpleAction::new("preferences", None);
        let weak = Rc::downgrade(self);
        preferences.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.open_preferences();
            }
        });
        self.window.add_action(&preferences);
        let register = gio::SimpleAction::new("register", None);
        let weak = Rc::downgrade(self);
        register.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.confirm_register();
            }
        });
        self.window.add_action(&register);
        self.install_link_actions();
        if let Some(application) = self.window.application() {
            application.set_accels_for_action("win.preferences", &["<Control>comma"]);
        }
        self.servers
            .borrow()
            .add_button
            .set_action_name(Some("win.add-server"));
        self.refresh_servers();

        let weak = Rc::downgrade(self);
        self.nav.connect_popped(move |_, page| {
            if page.tag().as_deref() == Some("session")
                && let Some(app) = weak.upgrade()
            {
                app.disconnect();
            }
        });

        self.setup_background();
        self.watch_network();
        // Connecting to PipeWire may take a moment; don't hold up the window.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(app) = weak.upgrade() {
                app.start_devices();
            }
        });

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(METER_INTERVAL, move || match weak.upgrade() {
            Some(app) => {
                app.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    fn toast(&self, text: &str) {
        // Texts can contain server-controlled names, so never markup.
        self.toasts
            .add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    // Server list

    fn refresh_servers(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let servers = self.config.borrow().servers.clone();
        self.servers
            .borrow_mut()
            .set_servers(&servers, move |action| {
                if let Some(app) = weak.upgrade() {
                    app.on_server_action(action);
                }
            });
    }

    fn add_server(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        dialogs::server_dialog(&self.window, None, move |entry| {
            if let Some(app) = weak.upgrade() {
                app.config.borrow_mut().servers.push(entry);
                app.save_config();
                app.refresh_servers();
            }
        });
    }

    fn on_server_action(self: &Rc<Self>, action: ServerAction) {
        match action {
            ServerAction::Connect(index) => {
                self.pending_join.borrow_mut().take();
                self.connect(index, None);
            }
            ServerAction::Edit(index) => {
                let Some(existing) = self.config.borrow().servers.get(index).cloned() else {
                    return;
                };
                let weak = Rc::downgrade(self);
                dialogs::server_dialog(&self.window, Some(&existing), move |entry| {
                    if let Some(app) = weak.upgrade() {
                        if let Some(slot) = app.config.borrow_mut().servers.get_mut(index) {
                            *slot = entry;
                        }
                        app.save_config();
                        app.refresh_servers();
                    }
                });
            }
            ServerAction::Remove(index) => {
                let Some(entry) = self.config.borrow().servers.get(index).cloned() else {
                    return;
                };
                let dialog = adw::AlertDialog::builder()
                    .heading("Remove Server?")
                    .body(format!("“{}” will be removed from your list.", entry.name))
                    .close_response("cancel")
                    .default_response("cancel")
                    .build();
                dialog.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
                dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                let weak = Rc::downgrade(self);
                dialog.connect_response(None, move |_, response| {
                    if response == "remove"
                        && let Some(app) = weak.upgrade()
                    {
                        let mut config = app.config.borrow_mut();
                        if config.servers.get(index) == Some(&entry) {
                            config.servers.remove(index);
                        }
                        drop(config);
                        app.save_config();
                        app.refresh_servers();
                    }
                });
                dialog.present(Some(&self.window));
            }
        }
    }

    fn save_config(&self) {
        self.save_pending.set(false);
        if let Err(err) = self.store.save_config(&self.config.borrow()) {
            tracing::error!("saving the configuration failed: {err}");
            self.toast("Could not save settings");
        }
    }

    fn save_config_later(self: &Rc<Self>) {
        if self.save_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SAVE_DELAY, move || {
            if let Some(app) = weak.upgrade()
                && app.save_pending.get()
            {
                app.save_config();
            }
        });
    }

    // Connection lifecycle

    fn connect(self: &Rc<Self>, index: usize, password: Option<String>) {
        tracing::debug!(index, "connecting");
        let Some(entry) = self.config.borrow().servers.get(index).cloned() else {
            return;
        };
        self.disconnect();

        self.controls.set_muted(false);
        self.controls.set_deafened(false);
        self.controls.set_loopback(false);
        let audio = self.config.borrow().audio.clone();
        let filter = self.config.borrow().tree_filter;
        self.session.reset(&entry, &audio, filter);
        self.servers.borrow().set_connecting(Some(index));
        self.start_session(index, entry, password);
    }

    /// Starts a session for the server at `index` and routes its events in a
    /// new generation, which it returns.
    fn start_session(
        self: &Rc<Self>,
        index: usize,
        entry: ServerEntry,
        password: Option<String>,
    ) -> u64 {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);

        let mut config = ConnectConfig::new(entry.host.clone(), entry.port, entry.username.clone());
        config.password = password.clone();
        config.identity = self.identity.borrow().clone();
        config.pinned_fingerprint = self.store.pinned_fingerprint(&entry);
        let session = brabbel_session::start(config, &self.runtime);
        self.forget_session_prefs();

        *self.conn.borrow_mut() = Some(Connection {
            index,
            entry,
            password,
            handle: session.handle,
            audio_in: session.audio,
            engine: None,
            model: ServerModel::default(),
            own: None,
            talking: HashSet::new(),
            muted: false,
            deafened: false,
            udp: false,
            latency_ms: None,
            tree_dirty: true,
            descriptions: HashMap::new(),
            description_requests: HashSet::new(),
            comment_requests: HashSet::new(),
            connected_at: None,
            backoff: None,
            audio_restart: None,
        });

        let mut events = session.events;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Some(event) = events.recv().await {
                let Some(app) = weak.upgrade() else { break };
                if app.generation.get() != generation {
                    break;
                }
                app.on_event(event);
            }
        });
        generation
    }

    /// Ends the current connection, if any. Safe to call repeatedly.
    fn disconnect(&self) {
        // Events of the old session are ignored from now on.
        self.generation.set(self.generation.get() + 1);
        self.end_reconnect();
        self.session.close_channel_info();
        self.session.close_user_card();
        self.forget_session_prefs();
        if let Some(conn) = self.conn.borrow_mut().take() {
            conn.handle.send(Command::Disconnect);
            // Dropping the engine stops the audio threads.
            drop(conn.engine);
        }
        self.servers.borrow().set_connecting(None);
        self.refresh_register_menu();
        self.end_background();
        if self.nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("session") {
            self.nav.pop_to_tag("servers");
        }
    }

    fn on_event(self: &Rc<Self>, event: Event) {
        tracing::debug!(?event, "session event");
        match event {
            Event::Connected {
                own_session,
                welcome_text,
                ..
            } => self.on_connected(own_session, &welcome_text),
            Event::ChannelUpdated(channel) => self.on_channel_updated(channel),
            Event::ChannelRemoved(id) => {
                if let Some(conn) = self.conn.borrow_mut().as_mut() {
                    conn.model.remove_channel(id);
                    conn.tree_dirty = true;
                }
            }
            Event::UserUpdated(user) => self.on_user_updated(user),
            Event::UserRemoved { session, reason } => {
                let mut conn_ref = self.conn.borrow_mut();
                let Some(conn) = conn_ref.as_mut() else {
                    return;
                };
                let own_channel = conn.own_channel();
                if let Some(user) = conn.model.remove_user(session) {
                    conn.talking.remove(&session);
                    conn.comment_requests.remove(&session);
                    let hidden = self.user_prefs.borrow().get(&user).hide_messages;
                    self.user_prefs.borrow_mut().forget_session(session);
                    self.controls.set_user_gain(session, 1.0);
                    if self.session.is_user_card_open(session) {
                        self.session.close_user_card();
                    }
                    conn.tree_dirty = true;
                    if own_channel == Some(user.channel_id) {
                        let suffix = reason
                            .filter(|r| !r.is_empty())
                            .map(|r| format!(" ({})", to_plain_text(&r)))
                            .unwrap_or_default();
                        self.session
                            .chat
                            .add_notice(&format!("{} disconnected{suffix}", user.name));
                    }
                    self.session.chat.user_left(session, &user.name);
                    drop(conn_ref);
                    if let Some(presence) =
                        presence_change(Some(user.channel_id), None, own_channel)
                        && !hidden
                    {
                        self.announce_presence(presence, &user.name, user.channel_id);
                    }
                }
            }
            Event::TextMessage {
                actor,
                direct,
                message,
                ..
            } => {
                if self.sender_hidden(actor) {
                    return;
                }
                let found = self
                    .conn
                    .borrow()
                    .as_ref()
                    .map(|c| (actor.map(|a| c.user_name(a)), c.own_channel()));
                let Some((sender, own_channel)) = found else {
                    return;
                };
                match (actor, sender, direct) {
                    (Some(actor), Some(name), true) => {
                        self.session
                            .chat
                            .add_private_message(actor, &name, &name, &message, false);
                        self.notify_message(&name, &message, TextTarget::User(actor), true);
                    }
                    (_, sender, _) => {
                        self.session
                            .chat
                            .add_channel_message(sender.as_deref(), &message, false);
                        if let Some(channel) = own_channel {
                            let sender = sender.as_deref().unwrap_or("Server");
                            self.notify_message(
                                sender,
                                &message,
                                TextTarget::Channel(channel),
                                false,
                            );
                        }
                    }
                }
            }
            Event::PermissionDenied(text) => self.toast(&text),
            Event::Transport { udp } => {
                if let Some(conn) = self.conn.borrow_mut().as_mut() {
                    conn.udp = udp;
                }
                self.update_status();
            }
            Event::Latency { tcp_ms, udp_ms } => {
                if let Some(conn) = self.conn.borrow_mut().as_mut() {
                    conn.latency_ms = udp_ms.or(tcp_ms);
                }
                self.update_status();
            }
            Event::ServerConfig {
                max_message_length,
                image_message_length,
                allow_html,
            } => self.session.chat.set_limits(chat::Limits {
                text: max_message_length.map(|l| l as usize),
                image: image_message_length.map(|l| l as usize),
                html: allow_html,
            }),
            Event::Disconnected(result) => self.on_disconnected(result),
        }
    }

    fn on_connected(self: &Rc<Self>, own_session: u32, welcome_text: &str) {
        let mut conn_ref = self.conn.borrow_mut();
        let Some(conn) = conn_ref.as_mut() else {
            return;
        };
        conn.own = Some(own_session);
        conn.connected_at = Some(Instant::now());
        conn.tree_dirty = true;
        let (targets, missing) = self.device_targets();
        match AudioEngine::start(
            conn.handle.clone(),
            conn.audio_in.clone(),
            self.controls.clone(),
            targets,
        ) {
            Ok(engine) => conn.engine = Some(engine),
            Err(err) => {
                tracing::error!("audio unavailable: {err}");
                self.toast(&format!("Audio unavailable: {err}"));
                conn.audio_restart = Some(AudioRestart::after_failed_start(Instant::now()));
            }
        }
        let started = conn.engine.is_some();
        drop(conn_ref);
        if started {
            self.notify_missing_devices(&missing);
        }

        self.servers.borrow().set_connecting(None);
        let retry = self.retry.borrow_mut().take();
        if let Some(retry) = retry {
            // The page and the chat, welcome included, stayed.
            self.finish_reconnect(retry);
            self.withdraw_private_notifications();
        } else {
            self.nav.push(&self.session.page);
            if !to_plain_text(welcome_text).is_empty() {
                self.session
                    .chat
                    .add_channel_message(None, welcome_text, false);
            }
        }
        self.finish_pending_join();
        self.update_status();
        self.update_channel_title();
        self.refresh_register_menu();
        self.start_tray();
    }

    fn on_channel_updated(&self, channel: brabbel_session::Channel) {
        let id = channel.id;
        let (arrived, changed) = {
            let mut conn = self.conn.borrow_mut();
            let Some(conn) = conn.as_mut() else { return };
            if let Some(hash) = &channel.description_hash
                && !channel.description.is_empty()
                && conn.descriptions.get(hash) != Some(&channel.description)
            {
                conn.descriptions
                    .insert(hash.clone(), channel.description.clone());
            }
            let arrived = (!channel.description_pending() && conn.description_requests.remove(&id))
                .then(|| channel.description.clone());
            let changed = conn.model.channels.get(&id).is_some_and(|old| {
                old.description_hash != channel.description_hash
                    || old.description != channel.description
            });
            conn.model.channels.insert(id, channel);
            conn.tree_dirty = true;
            (arrived, changed)
        };
        if let Some(description) = arrived {
            self.session.update_channel_info(id, &description);
        } else if changed && self.session.is_channel_info_open(id) {
            self.request_channel_description(id);
        }
        self.update_channel_title();
    }

    /// Gives the info card of channel `id` its description: from the model or
    /// the cache, or else asks the server for it once.
    fn request_channel_description(&self, id: u32) {
        let description = {
            let mut conn = self.conn.borrow_mut();
            let Some(conn) = conn.as_mut() else { return };
            let Some(channel) = conn.model.channels.get(&id) else {
                return;
            };
            let cached = channel
                .description_hash
                .as_ref()
                .and_then(|hash| conn.descriptions.get(hash));
            if let Some(description) = cached {
                Some(description.clone())
            } else if !channel.description_pending() {
                Some(channel.description.clone())
            } else {
                if conn.description_requests.insert(id) {
                    conn.handle.send(Command::RequestBlob {
                        channels: vec![id],
                        users: Vec::new(),
                    });
                }
                None
            }
        };
        if let Some(description) = description {
            self.session.update_channel_info(id, &description);
        }
    }

    fn on_user_updated(&self, user: brabbel_session::User) {
        let mut conn_ref = self.conn.borrow_mut();
        let Some(conn) = conn_ref.as_mut() else {
            return;
        };
        let own_channel = conn.own_channel();
        let previous = conn.model.users.insert(user.session, user.clone());
        conn.tree_dirty = true;

        if Some(user.session) != conn.own {
            let gain = effective_gain(&self.user_prefs.borrow().get(&user));
            self.controls.set_user_gain(user.session, gain);
        }
        let comment_changed = previous
            .as_ref()
            .is_some_and(|p| p.comment_hash != user.comment_hash || p.comment != user.comment);
        let comment = if !user.comment_pending() && conn.comment_requests.remove(&user.session) {
            Some(user.comment.clone())
        } else if comment_changed && self.session.is_user_card_open(user.session) {
            comment_or_request(conn, &user)
        } else {
            None
        };
        if let Some(comment) = comment {
            self.session.update_user_comment(user.session, &comment);
        }

        if Some(user.session) == conn.own {
            conn.muted = user.self_mute;
            conn.deafened = user.self_deaf;
            let registered = previous
                .as_ref()
                .is_some_and(|p| p.user_id.is_none() && user.user_id.is_some());
            drop(conn_ref);
            self.session.set_self_state(user.self_mute, user.self_deaf);
            self.update_tray();
            self.refresh_register_menu();
            if registered {
                self.announce_registration(&user.name);
            }
            if previous.as_ref().map(|p| p.channel_id) != Some(user.channel_id) {
                self.update_channel_title();
            }
            return;
        }
        // Announce joins and leaves in the own channel once connected.
        if conn.own.is_none() {
            return;
        }
        let old_channel = previous.map(|p| p.channel_id);
        drop(conn_ref);
        let (Some(presence), Some(own_channel)) = (
            presence_change(old_channel, Some(user.channel_id), own_channel),
            own_channel,
        ) else {
            return;
        };
        let what = match presence {
            Presence::Joined if old_channel.is_none() => "connected",
            Presence::Joined => "joined the channel",
            Presence::Left => "left the channel",
        };
        self.session
            .chat
            .add_notice(&format!("{} {what}", user.name));
        if !self.user_prefs.borrow().get(&user).hide_messages {
            self.announce_presence(presence, &user.name, own_channel);
        }
    }

    fn on_disconnected(self: &Rc<Self>, result: Result<(), SessionError>) {
        let Some(mut conn) = self.conn.borrow_mut().take() else {
            return;
        };
        drop(conn.engine.take());
        self.refresh_register_menu();
        self.session.close_channel_info();
        self.session.close_user_card();
        self.forget_session_prefs();
        self.servers.borrow().set_connecting(None);
        if let Err(err) = &result
            && self.reconnects_after(&conn, err)
        {
            self.wait_for_reconnect(&conn);
            self.update_tray();
            return;
        }
        let reconnecting = self.retry.borrow().is_some();
        self.end_reconnect();
        self.end_background();
        if self.nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("session") {
            self.nav.pop_to_tag("servers");
        }
        self.surface_session_end(result.as_ref().err(), reconnecting, &conn.entry.name);
        let Err(err) = result else { return };

        let index = conn.index;
        match err {
            SessionError::UntrustedCertificate {
                fingerprint,
                pinned,
            } => {
                let weak = Rc::downgrade(self);
                let entry = conn.entry.clone();
                let password = conn.password.clone();
                dialogs::trust_dialog(
                    &self.window,
                    &conn.entry,
                    &fingerprint,
                    pinned.is_some(),
                    move || {
                        let Some(app) = weak.upgrade() else { return };
                        if let Err(err) = app.store.pin_fingerprint(&entry, &fingerprint) {
                            tracing::error!("could not save the server certificate: {err}");
                            app.toast("Could not save the server certificate");
                        }
                        app.connect(index, password.clone());
                    },
                );
            }
            SessionError::Rejected {
                kind: RejectType::WrongUserPw,
                ..
            } if conn.password.is_none() => self.explain_wrong_user_pw(index, &conn.entry.username),
            SessionError::Rejected {
                kind: kind @ (RejectType::WrongServerPw | RejectType::WrongUserPw),
                reason,
            } => {
                let message = if conn.password.is_some() {
                    format!("The password was not accepted. {}", to_plain_text(&reason))
                } else if kind == RejectType::WrongServerPw {
                    "This server requires a password.".to_string()
                } else {
                    format!("The account “{}” requires a password.", conn.entry.username)
                };
                let weak = Rc::downgrade(self);
                dialogs::password_dialog(&self.window, &message, move |password| {
                    if let Some(app) = weak.upgrade() {
                        app.connect(index, Some(password));
                    }
                });
            }
            SessionError::Rejected { reason, .. } => self.toast(&to_plain_text(&reason)),
            other => self.toast(&other.to_string()),
        }
    }

    fn update_status(&self) {
        let conn = self.conn.borrow();
        let Some(conn) = conn.as_ref() else { return };
        let transport = if conn.udp { "UDP" } else { "TCP" };
        let status = match conn.latency_ms {
            Some(ms) => format!("{transport} · {ms:.0} ms"),
            None => transport.to_string(),
        };
        self.session.set_status(&status);
    }

    fn update_channel_title(&self) {
        {
            let conn = self.conn.borrow();
            let Some(conn) = conn.as_ref() else { return };
            if let Some(channel) = conn
                .own_channel()
                .and_then(|id| conn.model.channels.get(&id))
            {
                self.session.set_channel(channel.id, channel_name(channel));
            }
        }
        self.update_tray();
    }

    /// Ends the per-session settings: gains in the mixer and the settings of
    /// users without a certificate.
    fn forget_session_prefs(&self) {
        self.controls.clear_user_gains();
        self.user_prefs.borrow_mut().clear_session();
    }

    /// Whether the user who sent a message has chat messages hidden.
    fn sender_hidden(&self, actor: Option<u32>) -> bool {
        let conn = self.conn.borrow();
        actor
            .and_then(|a| conn.as_ref()?.model.users.get(&a))
            .is_some_and(|user| self.user_prefs.borrow().get(user).hide_messages)
    }

    fn open_user_card(&self, session: u32) {
        let info = {
            let mut conn = self.conn.borrow_mut();
            let Some(conn) = conn.as_mut() else { return };
            let Some(user) = conn.model.users.get(&session).cloned() else {
                return;
            };
            let channel = conn.model.channels.get(&user.channel_id);
            UserCardInfo {
                session,
                name: user.name.clone(),
                registered: user.user_id.is_some(),
                has_certificate: user.hash.is_some(),
                channel: channel
                    .map(|c| channel_name(c).to_string())
                    .unwrap_or_default(),
                own: conn.own == Some(session),
                prefs: self.user_prefs.borrow().get(&user),
                comment: comment_or_request(conn, &user),
            }
        };
        self.session.show_user_card(info);
    }

    fn set_user_prefs(self: &Rc<Self>, session: u32, prefs: UserPrefs) {
        let user = {
            let conn = self.conn.borrow();
            conn.as_ref()
                .and_then(|c| c.model.users.get(&session).cloned())
        };
        let Some(user) = user else { return };
        self.controls.set_user_gain(session, effective_gain(&prefs));
        let indicator =
            |p: &UserPrefs| ((p.volume * 100.0).round() as i32, p.muted, p.hide_messages);
        let before = indicator(&self.user_prefs.borrow().get(&user));
        let changed = before != indicator(&prefs);
        let persisted = self.user_prefs.borrow_mut().set(&user, prefs);
        if let Some((hash, prefs)) = persisted {
            self.config.borrow_mut().set_user_prefs(&hash, prefs);
            self.save_config_later();
        }
        if changed {
            self.mark_tree_dirty();
        }
    }

    // Session view actions

    fn on_session_action(self: &Rc<Self>, action: SessionAction) {
        match action {
            SessionAction::JoinChannel(id) => self.send(Command::JoinChannel(id)),
            SessionAction::SendText { target, html } => self.send_text(target, html),
            SessionAction::OpenPrivateChat(session) => {
                let name = {
                    let conn = self.conn.borrow();
                    conn.as_ref()
                        .filter(|c| c.own != Some(session))
                        .and_then(|c| c.model.users.get(&session))
                        .map(|u| u.name.clone())
                };
                if let Some(name) = name {
                    self.session.chat.open_private(session, &name);
                }
            }
            SessionAction::ConversationSelected(target) => {
                if self.window.is_active() {
                    self.withdraw_conversation(target);
                }
            }
            SessionAction::OpenUserCard(session) => self.open_user_card(session),
            SessionAction::SetUserPrefs { session, prefs } => self.set_user_prefs(session, prefs),
            SessionAction::ShowError(text) => self.toast(&text),
            SessionAction::SetMute(muted) => {
                self.controls.set_muted(muted);
                if !muted {
                    self.controls.set_deafened(false);
                }
                self.send(Command::SetSelfMute(muted));
                // The mute button is only off-able while deafened, which undeafens.
                self.session.set_self_state(muted, false);
            }
            SessionAction::SetDeaf(deafened) => {
                self.controls.set_deafened(deafened);
                self.controls.set_muted(deafened);
                if deafened {
                    self.send(Command::SetSelfDeaf(true));
                } else {
                    // Unmuting also undeafens.
                    self.send(Command::SetSelfMute(false));
                }
                self.session.set_self_state(deafened, deafened);
            }
            SessionAction::SetThreshold(db) => {
                self.controls.set_threshold_db(db);
                self.config.borrow_mut().audio.threshold_db = db;
                self.save_config_later();
            }
            SessionAction::SetNoiseSuppression(on) => {
                self.controls.set_noise_suppression(on);
                self.config.borrow_mut().audio.noise_suppression = on;
                self.save_config_later();
            }
            SessionAction::SetAgc(on) => {
                self.controls.set_agc(on);
                self.config.borrow_mut().audio.agc = on;
                self.save_config_later();
            }
            SessionAction::SetAgcMaxGain(db) => {
                self.controls.set_agc_max_gain_db(db);
                self.config.borrow_mut().audio.agc_max_gain_db = db;
                self.save_config_later();
            }
            SessionAction::SetLoopback(on) => self.controls.set_loopback(on),
            SessionAction::SetPushToTalk(on) => {
                self.controls.set_transmit_mode(transmit_mode(on));
                self.set_talk_pressed(false);
                self.config.borrow_mut().audio.push_to_talk = on;
                self.save_config_later();
                if on {
                    self.start_push_to_talk();
                }
            }
            SessionAction::TalkPressed(pressed) => self.set_talk_pressed(pressed),
            SessionAction::OpenDevices => {
                preferences::show_page(&self.window, self, "audio");
            }
            SessionAction::ConfigureShortcut => {
                if let Some(portal) = self.push_to_talk.borrow().as_ref() {
                    portal.configure();
                }
            }
            SessionAction::RequestChannelBlob(id) => self.request_channel_description(id),
            SessionAction::SetTreeFilter(filter) => {
                self.config.borrow_mut().tree_filter = filter;
                self.save_config_later();
                self.mark_tree_dirty();
            }
            SessionAction::ToggleChannel(_) | SessionAction::Unfold(_) => self.mark_tree_dirty(),
            SessionAction::ReconnectNow => self.reconnect_now(),
            SessionAction::Disconnect | SessionAction::CancelReconnect => self.disconnect(),
        }
    }

    fn mark_tree_dirty(&self) {
        if let Some(conn) = self.conn.borrow_mut().as_mut() {
            conn.tree_dirty = true;
        }
    }

    fn send_text(&self, target: TextTarget, html: String) {
        // The recipient of a private message must still be connected.
        let lookup = {
            let conn = self.conn.borrow();
            // Waiting to reconnect, or an attempt not through yet.
            let Some(conn) = conn.as_ref().filter(|c| c.own.is_some()) else {
                self.toast("Not connected");
                return;
            };
            let Some(own) = conn.own_user() else { return };
            match target {
                TextTarget::User(session) => conn
                    .model
                    .users
                    .get(&session)
                    .map(|user| (own.name.clone(), Some((session, user.name.clone())))),
                TextTarget::Channel(_) => Some((own.name.clone(), None)),
            }
        };
        let Some((own_name, recipient)) = lookup else {
            self.toast("This user is no longer on the server");
            return;
        };
        self.send(Command::SendText {
            target,
            html: html.clone(),
        });
        match recipient {
            Some((session, name)) => self
                .session
                .chat
                .add_private_message(session, &name, &own_name, &html, true),
            None => self
                .session
                .chat
                .add_channel_message(Some(&own_name), &html, true),
        }
    }

    // Push-to-talk

    fn start_push_to_talk(self: &Rc<Self>) {
        if self.push_to_talk.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let portal =
            PushToTalkPortal::start(self.window.upcast_ref(), crate::APP_ID, move |event| {
                if let Some(app) = weak.upgrade() {
                    app.on_portal_event(event);
                }
            });
        *self.push_to_talk.borrow_mut() = Some(portal);
    }

    fn on_portal_event(&self, event: PortalEvent) {
        match event {
            PortalEvent::State(state) => self.session.set_shortcut_state(&state),
            PortalEvent::Pressed(pressed) => {
                if self.config.borrow().audio.push_to_talk {
                    self.set_talk_pressed(pressed);
                }
            }
        }
    }

    /// Turns off the level meter, the transmit indicator and the talking
    /// indicators of `talking`, for when no engine reports them.
    fn clear_audio_indicators(&self, talking: &HashSet<u32>) {
        for session in talking {
            self.session.set_talking(*session, false);
        }
        self.session.set_level(-96.0);
        self.session.set_transmitting(false);
    }

    fn set_talk_pressed(&self, pressed: bool) {
        self.controls.set_talk_pressed(pressed);
        self.session.set_talk_active(pressed);
    }

    fn send(&self, command: Command) {
        if let Some(conn) = self.conn.borrow().as_ref() {
            conn.handle.send(command);
        }
    }

    /// Starts a new engine for `conn` if one is due after PipeWire was lost
    /// or the engine could not start.
    /// The engine state the user set lives in `controls`, so it carries over.
    fn restart_audio(&self, conn: &mut Connection, now: Instant) {
        let Some(restart) = conn.audio_restart.as_mut().filter(|r| r.due(now)) else {
            return;
        };
        // Voice that queued up meanwhile is stale.
        while conn.audio_in.try_recv().is_ok() {}
        let (targets, missing) = self.device_targets();
        match AudioEngine::start(
            conn.handle.clone(),
            conn.audio_in.clone(),
            self.controls.clone(),
            targets,
        ) {
            Ok(engine) => {
                tracing::info!("audio is back");
                conn.engine = Some(engine);
                conn.audio_restart = None;
                // Device notices are dropped while no engine runs.
                self.notify_missing_devices(&missing);
            }
            Err(err) => {
                tracing::debug!("audio not back yet: {err}");
                // The attempt may have blocked for a while.
                if restart.failed(Instant::now()) {
                    self.toast("Audio unavailable");
                }
            }
        }
    }

    /// Runs at 30 Hz: level meter, talking indicators, coalesced tree rebuilds.
    fn tick(&self) {
        let mut conn_ref = self.conn.borrow_mut();
        let Some(conn) = conn_ref.as_mut() else {
            return;
        };
        let mut lost = false;
        let mut transmit_changed = false;
        if let Some(engine) = &conn.engine {
            self.session.set_level(engine.meter.level_db());
            for event in engine.events.try_iter() {
                let (session, talking) = match event {
                    AudioEvent::Talking(change) => (Some(change.session), change.talking),
                    AudioEvent::Transmitting(on) => {
                        self.session.set_transmitting(on);
                        transmit_changed = true;
                        (conn.own, on)
                    }
                    AudioEvent::TargetFailed(kind) => {
                        tracing::warn!("{kind:?} device unavailable, using the default");
                        self.toast(&format!(
                            "Could not use {}; using the system default",
                            self.device_label(kind)
                        ));
                        continue;
                    }
                    AudioEvent::StreamFailed(kind) => {
                        tracing::warn!("{kind:?} audio stream could not be connected");
                        self.toast(match kind {
                            DeviceKind::Input => "Microphone unavailable",
                            DeviceKind::Output => "Output unavailable",
                        });
                        continue;
                    }
                    AudioEvent::Disconnected => {
                        lost = true;
                        continue;
                    }
                };
                let Some(session) = session else { continue };
                if talking {
                    conn.talking.insert(session);
                } else {
                    conn.talking.remove(&session);
                }
                self.session.set_talking(session, talking);
            }
        }
        let now = Instant::now();
        if lost {
            tracing::warn!("lost PipeWire, restarting audio");
            conn.engine = None;
            self.clear_audio_indicators(&conn.talking);
            conn.talking.clear();
            conn.audio_restart = Some(AudioRestart::new(now));
        }
        self.restart_audio(conn, now);
        if conn.tree_dirty && conn.model.channels.contains_key(&0) {
            conn.tree_dirty = false;
            let filter = self.config.borrow().tree_filter;
            self.session.rebuild_tree(
                &conn.model,
                conn.own,
                &conn.talking,
                filter,
                &self.user_prefs.borrow(),
            );
        }
        drop(conn_ref);
        if transmit_changed || lost {
            self.update_tray();
        }
    }
}

/// The comment of `user` if the model has it; otherwise asks the server once
/// and returns `None`.
fn comment_or_request(conn: &mut Connection, user: &brabbel_session::User) -> Option<String> {
    if !user.comment_pending() {
        return Some(user.comment.clone());
    }
    if conn.comment_requests.insert(user.session) {
        conn.handle.send(Command::RequestBlob {
            channels: Vec::new(),
            users: vec![user.session],
        });
    }
    None
}

/// The name a channel is shown with; the root channel often has none.
fn channel_name(channel: &brabbel_session::Channel) -> &str {
    if channel.name.is_empty() && channel.parent.is_none() {
        "Root"
    } else {
        &channel.name
    }
}

fn transmit_mode(push_to_talk: bool) -> TransmitMode {
    if push_to_talk {
        TransmitMode::PushToTalk
    } else {
        TransmitMode::VoiceActivation
    }
}

#[cfg(test)]
mod tests {
    use brabbel_session::Channel;

    use super::channel_name;

    #[test]
    fn only_the_root_channel_is_named_root() {
        let root = Channel::default();
        assert_eq!(channel_name(&root), "Root");
        let unnamed = Channel {
            id: 3,
            parent: Some(0),
            ..Channel::default()
        };
        assert_eq!(channel_name(&unnamed), "");
        let named = Channel {
            name: "Lobby".into(),
            ..Channel::default()
        };
        assert_eq!(channel_name(&named), "Lobby");
    }
}
