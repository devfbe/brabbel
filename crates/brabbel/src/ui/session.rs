//! The connected view: channel tree with voice bar on the left, chat on the right.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::ServerModel;
use gtk::{gio, glib};

use super::channel_info::{self, ChannelCard, ChannelInfo};
use super::chat::{ChatAction, ChatView};
use super::push_to_talk::ShortcutState;
use super::tree::{self, TreeView};
use super::tree_rows::{self, OnInfo, OnToggle, RowContext};
use super::user_card::{self, UserCard, UserCardInfo};
use super::user_prefs::UserPrefsBook;
use crate::store::{AudioSettings, ServerEntry, TreeFilter, UserPrefs};
use brabbel_session::TextTarget;

/// Mapping from the sensitivity slider (dB) to the level bar (0..1).
const METER_FLOOR_DB: f64 = -80.0;

/// Something the user did in the session view.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionAction {
    JoinChannel(u32),
    SendText {
        target: TextTarget,
        html: String,
    },
    OpenPrivateChat(u32),
    /// The chat shows the conversation with this target.
    ConversationSelected(TextTarget),
    /// A user row was clicked.
    OpenUserCard(u32),
    /// The user card changed the settings of a user.
    SetUserPrefs {
        session: u32,
        prefs: UserPrefs,
    },
    ShowError(String),
    SetMute(bool),
    SetDeaf(bool),
    SetThreshold(f32),
    SetNoiseSuppression(bool),
    SetAgc(bool),
    SetAgcMaxGain(f32),
    SetLoopback(bool),
    SetPushToTalk(bool),
    /// The on-screen talk button was pressed or released.
    TalkPressed(bool),
    ConfigureShortcut,
    /// "Devices…" in the audio popover.
    OpenDevices,
    /// The info card of a channel opened and needs its description.
    RequestChannelBlob(u32),
    SetTreeFilter(TreeFilter),
    /// The page recorded a new expansion state; the tree needs a rebuild.
    ToggleChannel(u32),
    /// The page recorded an unfolded run; the tree needs a rebuild.
    Unfold(u32),
    /// "Now" in the reconnect banner.
    ReconnectNow,
    /// "Cancel" in the reconnect banner.
    CancelReconnect,
    Disconnect,
}

pub struct SessionPage {
    pub page: adw::NavigationPage,
    pub split: adw::OverlaySplitView,
    title: adw::WindowTitle,
    tree: gtk::ListBox,
    all_channels: gtk::ToggleButton,
    with_people: gtk::ToggleButton,
    pub chat: Rc<ChatView>,
    level: gtk::LevelBar,
    talk: gtk::Button,
    mute: gtk::ToggleButton,
    deaf: gtk::ToggleButton,
    voice_bar: gtk::Box,
    audio: AudioSettingsView,
    reconnect: ReconnectBanner,
    /// Holds "Register on this server…" while it is offered.
    register_section: gio::Menu,
    /// Avatars of user rows, for in-place talking updates.
    user_avatars: RefCell<HashMap<u32, gtk::Widget>>,
    /// Manual expansion choices for this session, by channel id.
    expanded: Rc<RefCell<HashMap<u32, bool>>>,
    /// Runs of empty channels unfolded in this session.
    unfolded: Rc<RefCell<HashSet<u32>>>,
    /// Server host and port, for channel links.
    address: Rc<RefCell<(String, u16)>>,
    info_card: Rc<RefCell<Option<(u32, ChannelCard)>>>,
    user_card: RefCell<Option<UserCard>>,
    /// Hosts the cards, so they survive tree rebuilds.
    sidebar_body: gtk::Box,
    on_action: Rc<dyn Fn(SessionAction)>,
    on_toggle: OnToggle,
    on_info: OnInfo,
    /// Suppresses action callbacks while the page updates its own widgets.
    updating: Rc<std::cell::Cell<bool>>,
}

impl SessionPage {
    pub fn new(on_action: impl Fn(SessionAction) + Clone + 'static) -> Rc<Self> {
        let updating = Rc::new(std::cell::Cell::new(false));

        // Sidebar: channel tree and voice bar.
        let title = adw::WindowTitle::new("", "");
        let sidebar_header = adw::HeaderBar::builder().title_widget(&title).build();
        let disconnect = gtk::Button::builder()
            .icon_name("system-log-out-symbolic")
            .tooltip_text("Disconnect")
            .build();
        sidebar_header.pack_start(&disconnect);
        let register_section = gio::Menu::new();
        let preferences_section = gio::Menu::new();
        preferences_section.append(Some("Preferences"), Some("win.preferences"));
        preferences_section.append(Some("Quit"), Some("app.quit"));
        let session_menu = gio::Menu::new();
        session_menu.append_section(None, &register_section);
        session_menu.append_section(None, &preferences_section);
        sidebar_header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text("Main Menu")
                .menu_model(&session_menu)
                .build(),
        );

        let tree = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .selection_mode(gtk::SelectionMode::None)
            .build();
        // External: a very deep row is clipped instead of widening the sidebar.
        let tree_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vexpand(true)
            .child(&tree)
            .build();
        let all_channels = gtk::ToggleButton::builder()
            .label("All")
            .active(true)
            .build();
        let with_people = gtk::ToggleButton::builder()
            .label("With people")
            .group(&all_channels)
            .build();
        let filter = gtk::Box::builder()
            .homogeneous(true)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["linked"])
            .build();
        filter.append(&all_channels);
        filter.append(&with_people);
        // Also hosts the info cards, so they survive tree rebuilds.
        let sidebar_body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        sidebar_body.append(&filter);
        sidebar_body.append(&tree_scroll);

        let level = gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(1.0)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .css_classes(["voice-level"])
            .build();
        // Remove the default offsets so the bar keeps one colour.
        for name in ["low", "high", "full"] {
            level.remove_offset_value(Some(name));
        }
        let mute = gtk::ToggleButton::builder()
            .icon_name("microphone-sensitivity-high-symbolic")
            .tooltip_text("Mute")
            .css_classes(["flat", "circular"])
            .build();
        let deaf = gtk::ToggleButton::builder()
            .icon_name("audio-headphones-symbolic")
            .tooltip_text("Deafen")
            .css_classes(["flat", "circular"])
            .build();

        let talk = gtk::Button::builder()
            .icon_name("audio-input-microphone-symbolic")
            .tooltip_text("Hold to Talk")
            .css_classes(["circular", "talk-button"])
            .visible(false)
            .build();

        let audio = AudioSettingsView::new();
        let popover = gtk::Popover::builder().child(&audio.content).build();
        let settings = gtk::MenuButton::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text("Audio Settings")
            .popover(&popover)
            .css_classes(["flat", "circular"])
            .direction(gtk::ArrowType::Up)
            .build();

        let voice_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .css_classes(["voice-bar"])
            .build();
        voice_bar.append(&talk);
        voice_bar.append(&level);
        voice_bar.append(&mute);
        voice_bar.append(&deaf);
        voice_bar.append(&settings);

        let sidebar = adw::ToolbarView::new();
        sidebar.add_top_bar(&sidebar_header);
        sidebar.set_content(Some(&sidebar_body));
        sidebar.add_bottom_bar(&voice_bar);

        // Content: chat.
        let chat_title = adw::WindowTitle::new("Chat", "");
        let chat_header = adw::HeaderBar::builder().title_widget(&chat_title).build();
        let show_sidebar = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Channels")
            .build();
        chat_header.pack_start(&show_sidebar);

        let chat = ChatView::new(chat_title.clone(), {
            let on_action = on_action.clone();
            move |action| match action {
                ChatAction::Send { target, html } => {
                    on_action(SessionAction::SendText { target, html })
                }
                ChatAction::Error(text) => on_action(SessionAction::ShowError(text)),
                ChatAction::Selected(target) => {
                    on_action(SessionAction::ConversationSelected(target))
                }
            }
        });

        let reconnect = ReconnectBanner::new();
        let content = adw::ToolbarView::new();
        content.add_top_bar(&chat_header);
        content.add_top_bar(&reconnect.revealer);
        content.set_content(Some(&chat.widget));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar)
            .content(&content)
            .min_sidebar_width(260.0)
            .max_sidebar_width(360.0)
            .build();
        split
            .bind_property("collapsed", &show_sidebar, "visible")
            .sync_create()
            .build();
        split
            .bind_property("show-sidebar", &show_sidebar, "active")
            .sync_create()
            .bidirectional()
            .build();

        let page = adw::NavigationPage::builder()
            .title("Connected")
            .tag("session")
            .child(&split)
            .can_pop(false)
            .build();

        let expanded = Rc::new(RefCell::new(HashMap::new()));
        let on_toggle: OnToggle = {
            let expanded = expanded.clone();
            let action = on_action.clone();
            Rc::new(move |id, open| {
                expanded.borrow_mut().insert(id, open);
                action(SessionAction::ToggleChannel(id));
            })
        };
        let address = Rc::new(RefCell::new((String::new(), 0)));
        let info_card: Rc<RefCell<Option<(u32, ChannelCard)>>> = Rc::new(RefCell::new(None));
        let on_info: OnInfo = {
            let (address, info_card) = (address.clone(), info_card.clone());
            let action = on_action.clone();
            let sidebar_body = sidebar_body.clone();
            Rc::new(move |id, mut info: ChannelInfo, button: &gtk::Button| {
                let path: Vec<&str> = info.path.iter().map(String::as_str).collect();
                let (host, port) = &*address.borrow();
                info.link = crate::mumble_link::channel_link(host, *port, &path);
                if let Some((_, old)) = info_card.borrow_mut().take() {
                    old.close();
                }
                let join = action.clone();
                let card = channel_info::show(&sidebar_body, info, move || {
                    join(SessionAction::JoinChannel(id))
                });
                card.point_at(button);
                *info_card.borrow_mut() = Some((id, card));
                action(SessionAction::RequestChannelBlob(id));
            })
        };

        let this = Rc::new(Self {
            page,
            split: split.clone(),
            title,
            tree,
            all_channels,
            with_people,
            chat,
            level,
            talk,
            mute,
            deaf,
            voice_bar,
            audio,
            reconnect,
            register_section,
            user_avatars: RefCell::new(HashMap::new()),
            expanded,
            unfolded: Rc::new(RefCell::new(HashSet::new())),
            address,
            info_card,
            user_card: RefCell::new(None),
            sidebar_body,
            on_action: Rc::new(on_action.clone()),
            on_toggle,
            on_info,
            updating,
        });
        this.connect_signals(on_action, &disconnect, &split);
        this
    }

    fn connect_signals(
        &self,
        on_action: impl Fn(SessionAction) + Clone + 'static,
        disconnect: &gtk::Button,
        split: &adw::OverlaySplitView,
    ) {
        let action = on_action.clone();
        disconnect.connect_clicked(move |_| action(SessionAction::Disconnect));
        let action = on_action.clone();
        self.reconnect
            .now
            .connect_clicked(move |_| action(SessionAction::ReconnectNow));
        let action = on_action.clone();
        self.reconnect
            .cancel
            .connect_clicked(move |_| action(SessionAction::CancelReconnect));

        let action = on_action.clone();
        let split_view = split.clone();
        let unfolded = self.unfolded.clone();
        self.tree.connect_row_activated(move |_, row| {
            let name = row.widget_name();
            if let Some(first) = name.strip_prefix("folded-").and_then(|id| id.parse().ok()) {
                unfolded.borrow_mut().insert(first);
                action(SessionAction::Unfold(first));
                return;
            }
            if let Some(id) = name.strip_prefix("user-").and_then(|id| id.parse().ok()) {
                action(SessionAction::OpenUserCard(id));
                return;
            }
            if let Some(id) = name.strip_prefix("channel-").and_then(|id| id.parse().ok()) {
                action(SessionAction::JoinChannel(id));
                if split_view.is_collapsed() {
                    split_view.set_show_sidebar(false);
                }
            }
        });

        let action = on_action.clone();
        let updating = self.updating.clone();
        self.with_people.connect_toggled(move |button| {
            if !updating.get() {
                action(SessionAction::SetTreeFilter(if button.is_active() {
                    TreeFilter::WithPeople
                } else {
                    TreeFilter::All
                }));
            }
        });

        let toggles = [
            (
                &self.mute,
                SessionAction::SetMute as fn(bool) -> SessionAction,
            ),
            (&self.deaf, SessionAction::SetDeaf),
        ];
        for (button, make) in toggles {
            let action = on_action.clone();
            let updating = self.updating.clone();
            button.connect_toggled(move |b| {
                if !updating.get() {
                    action(make(b.is_active()));
                }
            });
        }

        let action = on_action.clone();
        let updating = self.updating.clone();
        self.audio.threshold.connect_value_changed(move |scale| {
            if !updating.get() {
                action(SessionAction::SetThreshold(scale.value() as f32));
            }
        });
        let action = on_action.clone();
        let updating = self.updating.clone();
        self.audio
            .noise_suppression
            .connect_active_notify(move |row| {
                if !updating.get() {
                    action(SessionAction::SetNoiseSuppression(row.is_active()));
                }
            });
        let action = on_action.clone();
        let updating = self.updating.clone();
        let max_gain_row = self.audio.agc_max_gain_row.clone();
        self.audio.agc.connect_active_notify(move |row| {
            max_gain_row.set_visible(row.is_active());
            if !updating.get() {
                action(SessionAction::SetAgc(row.is_active()));
            }
        });
        let action = on_action.clone();
        let updating = self.updating.clone();
        let value_label = self.audio.agc_max_gain_label.clone();
        self.audio.agc_max_gain.connect_value_changed(move |scale| {
            value_label.set_label(&format!("{} dB", scale.value().round()));
            if !updating.get() {
                action(SessionAction::SetAgcMaxGain(scale.value() as f32));
            }
        });
        let action = on_action.clone();
        let updating = self.updating.clone();
        self.audio.loopback.connect_active_notify(move |row| {
            if !updating.get() {
                action(SessionAction::SetLoopback(row.is_active()));
            }
        });

        let action = on_action.clone();
        let updating = self.updating.clone();
        let (talk, stack) = (self.talk.clone(), self.audio.mode_stack.clone());
        self.audio.push_to_talk.connect_toggled(move |button| {
            let on = button.is_active();
            show_mode(&talk, &stack, on);
            if !updating.get() {
                action(SessionAction::SetPushToTalk(on));
            }
        });
        let action = on_action.clone();
        self.audio.devices.connect_clicked(move |button| {
            if let Some(popover) = button
                .ancestor(gtk::Popover::static_type())
                .and_downcast::<gtk::Popover>()
            {
                popover.popdown();
            }
            action(SessionAction::OpenDevices);
        });
        let action = on_action.clone();
        self.audio
            .change_shortcut
            .connect_clicked(move |_| action(SessionAction::ConfigureShortcut));

        // Hold to talk: a click gesture sees press and release, a button's
        // clicked signal only the release.
        let gesture = gtk::GestureClick::new();
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let action = on_action.clone();
        gesture.connect_pressed(move |_, _, _, _| action(SessionAction::TalkPressed(true)));
        let action = on_action.clone();
        gesture.connect_released(move |_, _, _, _| action(SessionAction::TalkPressed(false)));
        let action = on_action;
        gesture.connect_cancel(move |_, _| action(SessionAction::TalkPressed(false)));
        self.talk.add_controller(gesture);
    }

    /// Resets the page for a new connection.
    pub fn reset(&self, server: &ServerEntry, audio: &AudioSettings, filter: TreeFilter) {
        self.page.set_title(&server.name);
        self.title.set_title(&server.name);
        self.title.set_subtitle("Connecting…");
        self.chat.reset();
        self.tree.remove_all();
        self.user_avatars.borrow_mut().clear();
        self.expanded.borrow_mut().clear();
        self.unfolded.borrow_mut().clear();
        *self.address.borrow_mut() = (server.host.clone(), server.port);
        self.close_channel_info();
        self.close_user_card();
        self.hide_reconnecting();
        self.updating.set(true);
        self.with_people
            .set_active(filter == TreeFilter::WithPeople);
        self.all_channels.set_active(filter == TreeFilter::All);
        self.audio
            .threshold
            .set_value(f64::from(audio.threshold_db));
        self.audio
            .noise_suppression
            .set_active(audio.noise_suppression);
        self.audio.agc.set_active(audio.agc);
        self.audio.agc_max_gain_row.set_visible(audio.agc);
        self.audio
            .agc_max_gain
            .set_value(f64::from(audio.agc_max_gain_db));
        self.audio.loopback.set_active(false);
        self.updating.set(false);
        self.set_push_to_talk(audio.push_to_talk);
        self.set_talk_active(false);
        self.set_self_state(false, false);
        self.set_level(-96.0);
        self.set_transmitting(false);
    }

    /// Shows the reconnect banner and greys out what needs a connection.
    /// `seconds` is the time to the next attempt, 0 while it runs.
    pub fn show_reconnecting(&self, seconds: u32, attempt: u32) {
        self.reconnect
            .label
            .set_label(&reconnect_text(seconds, attempt));
        self.reconnect.now.set_sensitive(seconds > 0);
        self.reconnect.revealer.set_reveal_child(true);
        self.set_status("Disconnected");
        self.set_connected_widgets_sensitive(false);
    }

    /// Shows or hides the menu entry to register on the server.
    pub fn set_register_available(&self, available: bool) {
        self.register_section.remove_all();
        if available {
            self.register_section
                .append(Some("Register on This Server…"), Some("win.register"));
        }
    }

    pub fn hide_reconnecting(&self) {
        self.reconnect.revealer.set_reveal_child(false);
        self.set_connected_widgets_sensitive(true);
    }

    /// The tree (and its cards), the voice controls and the composer.
    fn set_connected_widgets_sensitive(&self, sensitive: bool) {
        self.sidebar_body.set_sensitive(sensitive);
        self.voice_bar.set_sensitive(sensitive);
        self.chat.set_composer_sensitive(sensitive);
    }

    pub fn set_status(&self, status: &str) {
        self.title.set_subtitle(status);
    }

    pub fn set_channel(&self, id: u32, name: &str) {
        self.chat.set_channel(id, name);
    }

    pub fn set_self_state(&self, muted: bool, deafened: bool) {
        self.updating.set(true);
        self.mute.set_active(muted || deafened);
        self.deaf.set_active(deafened);
        self.updating.set(false);
        self.mute.set_icon_name(if muted || deafened {
            "microphone-disabled-symbolic"
        } else {
            "microphone-sensitivity-high-symbolic"
        });
        self.deaf.set_icon_name(if deafened {
            "audio-volume-muted-symbolic"
        } else {
            "audio-headphones-symbolic"
        });
    }

    pub fn set_level(&self, level_db: f32) {
        let value = meter_value(f64::from(level_db));
        self.level.set_value(value);
        self.audio.level.set_value(value);
    }

    pub fn set_transmitting(&self, transmitting: bool) {
        for bar in [&self.level, &self.audio.level] {
            if transmitting {
                bar.add_css_class("transmitting");
            } else {
                bar.remove_css_class("transmitting");
            }
        }
    }

    pub fn set_push_to_talk(&self, on: bool) {
        self.updating.set(true);
        self.audio.push_to_talk.set_active(on);
        self.audio.voice_activation.set_active(!on);
        self.updating.set(false);
        show_mode(&self.talk, &self.audio.mode_stack, on);
    }

    /// Highlights the talk button while the shortcut or the button is held.
    pub fn set_talk_active(&self, active: bool) {
        if active {
            self.talk.add_css_class("active");
        } else {
            self.talk.remove_css_class("active");
        }
    }

    pub fn set_shortcut_state(&self, state: &ShortcutState) {
        let (subtitle, configurable) = match state {
            ShortcutState::Connecting => ("Waiting for the desktop…".to_string(), false),
            ShortcutState::Bound {
                trigger: Some(trigger),
                configurable,
            } => (trigger.clone(), *configurable),
            ShortcutState::Bound {
                trigger: None,
                configurable,
            } => ("No key assigned yet".to_string(), *configurable),
            ShortcutState::Unavailable => (
                "Not supported by this desktop. Hold the talk button instead.".to_string(),
                false,
            ),
        };
        self.audio
            .shortcut
            .set_subtitle(&glib::markup_escape_text(&subtitle));
        self.audio.change_shortcut.set_visible(configurable);
    }

    pub fn set_talking(&self, session: u32, talking: bool) {
        if let Some(avatar) = self.user_avatars.borrow().get(&session) {
            if talking {
                avatar.add_css_class("talking");
            } else {
                avatar.remove_css_class("talking");
            }
        }
    }

    /// Refreshes the open info card of channel `id` with its description.
    pub fn update_channel_info(&self, id: u32, description: &str) {
        if self.is_channel_info_open(id)
            && let Some((_, card)) = self.info_card.borrow().as_ref()
        {
            card.set_description(description);
        }
    }

    pub fn is_channel_info_open(&self, id: u32) -> bool {
        self.info_card
            .borrow()
            .as_ref()
            .is_some_and(|(open, card)| *open == id && card.is_open())
    }

    pub fn close_channel_info(&self) {
        if let Some((_, card)) = self.info_card.borrow_mut().take() {
            card.close();
        }
    }

    /// Opens the card of a user, replacing any open card.
    pub fn show_user_card(&self, info: UserCardInfo) {
        self.close_user_card();
        let session = info.session;
        let (prefs_action, message_action) = (self.on_action.clone(), self.on_action.clone());
        let split = self.split.clone();
        let card = user_card::show(
            &self.sidebar_body,
            info,
            move |prefs| prefs_action(SessionAction::SetUserPrefs { session, prefs }),
            move || {
                if split.is_collapsed() {
                    split.set_show_sidebar(false);
                }
                message_action(SessionAction::OpenPrivateChat(session));
            },
        );
        self.point_user_card(&card);
        *self.user_card.borrow_mut() = Some(card);
    }

    /// Shows a comment that arrived in the open card of `session`.
    pub fn update_user_comment(&self, session: u32, comment: &str) {
        if let Some(card) = self.user_card.borrow().as_ref()
            && card.session() == session
            && card.is_open()
        {
            card.set_comment(comment);
        }
    }

    pub fn is_user_card_open(&self, session: u32) -> bool {
        self.user_card
            .borrow()
            .as_ref()
            .is_some_and(|card| card.session() == session && card.is_open())
    }

    pub fn close_user_card(&self) {
        if let Some(card) = self.user_card.borrow_mut().take() {
            card.close();
        }
    }

    /// Points a card at the row of its user, if the tree has one.
    fn point_user_card(&self, card: &UserCard) {
        let name = format!("user-{}", card.session());
        let mut child = self.tree.first_child();
        while let Some(row) = child {
            if row.widget_name() == name {
                card.point_at(&row);
                return;
            }
            child = row.next_sibling();
        }
    }

    /// Rebuilds the channel tree.
    pub fn rebuild_tree(
        &self,
        model: &ServerModel,
        own: Option<u32>,
        talking: &HashSet<u32>,
        filter: TreeFilter,
        prefs: &UserPrefsBook,
    ) {
        let scroll = self
            .tree
            .parent()
            .and_then(|p| p.parent())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|s| s.vadjustment().value());

        let rows = tree::layout(
            model,
            &TreeView {
                filter,
                own,
                expanded: &self.expanded.borrow(),
                unfolded: &self.unfolded.borrow(),
            },
        );
        let ctx = RowContext {
            model,
            own,
            talking,
            prefs,
            on_toggle: &self.on_toggle,
            on_info: &self.on_info,
        };
        self.tree.remove_all();
        let mut avatars = self.user_avatars.borrow_mut();
        avatars.clear();
        for row in &rows {
            let Some((widget, avatar)) = tree_rows::row_widget(row, &ctx) else {
                continue;
            };
            if let (tree::Row::User { session, .. }, Some(avatar)) = (row, avatar) {
                avatars.insert(*session, avatar);
            }
            self.tree.append(&widget);
        }
        drop(avatars);
        if let Some(card) = self.user_card.borrow().as_ref() {
            self.point_user_card(card);
        }

        if let Some(value) = scroll {
            let tree = self.tree.clone();
            glib::idle_add_local_once(move || {
                if let Some(scrolled) = tree
                    .parent()
                    .and_then(|p| p.parent())
                    .and_downcast::<gtk::ScrolledWindow>()
                {
                    scrolled.vadjustment().set_value(value);
                }
            });
        }
    }
}

fn reconnect_text(seconds: u32, attempt: u32) -> String {
    if seconds == 0 {
        format!("Connection lost. Reconnecting … (attempt {attempt})")
    } else {
        format!("Connection lost. Reconnecting in {seconds} s … (attempt {attempt})")
    }
}

/// A banner with two buttons; `adw::Banner` has room for only one.
struct ReconnectBanner {
    revealer: gtk::Revealer,
    label: gtk::Label,
    now: gtk::Button,
    cancel: gtk::Button,
}

impl ReconnectBanner {
    fn new() -> Self {
        let label = gtk::Label::builder()
            .hexpand(true)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let now = gtk::Button::builder()
            .label("Now")
            .valign(gtk::Align::Center)
            .build();
        let cancel = gtk::Button::builder()
            .label("Cancel")
            .valign(gtk::Align::Center)
            .build();
        let content = gtk::Box::builder()
            .spacing(6)
            .css_classes(["reconnect-banner"])
            .build();
        content.append(&label);
        content.append(&now);
        content.append(&cancel);
        let revealer = gtk::Revealer::builder()
            .child(&content)
            .reveal_child(false)
            .build();
        Self {
            revealer,
            label,
            now,
            cancel,
        }
    }
}

/// Maps dBFS to the 0..1 range of the level bars.
fn meter_value(db: f64) -> f64 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

fn show_mode(talk: &gtk::Button, stack: &gtk::Stack, push_to_talk: bool) {
    talk.set_visible(push_to_talk);
    stack.set_visible_child_name(if push_to_talk {
        "push-to-talk"
    } else {
        "voice-activation"
    });
}

/// The audio settings popover content.
struct AudioSettingsView {
    content: gtk::Box,
    voice_activation: gtk::ToggleButton,
    push_to_talk: gtk::ToggleButton,
    mode_stack: gtk::Stack,
    level: gtk::LevelBar,
    threshold: gtk::Scale,
    shortcut: adw::ActionRow,
    change_shortcut: gtk::Button,
    noise_suppression: adw::SwitchRow,
    agc: adw::SwitchRow,
    agc_max_gain_row: adw::ActionRow,
    agc_max_gain: gtk::Scale,
    agc_max_gain_label: gtk::Label,
    loopback: adw::SwitchRow,
    devices: gtk::Button,
}

impl AudioSettingsView {
    fn new() -> Self {
        let voice_activation = gtk::ToggleButton::builder()
            .label("Voice Activation")
            .active(true)
            .build();
        let push_to_talk = gtk::ToggleButton::builder()
            .label("Push to Talk")
            .group(&voice_activation)
            .build();
        let modes = gtk::Box::builder()
            .homogeneous(true)
            .css_classes(["linked"])
            .build();
        modes.append(&voice_activation);
        modes.append(&push_to_talk);

        let mode_stack = gtk::Stack::builder()
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();

        // Voice activation: level meter and sensitivity.
        let explanation = caption(
            "The bar turns green while others can hear you. Move the slider just above the level of background noise.",
        );
        let level = gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(1.0)
            .css_classes(["voice-level"])
            .margin_start(12)
            .margin_end(12)
            .build();
        for name in ["low", "high", "full"] {
            level.remove_offset_value(Some(name));
        }
        let threshold =
            gtk::Scale::with_range(gtk::Orientation::Horizontal, METER_FLOOR_DB, 0.0, 1.0);
        threshold.set_draw_value(false);
        threshold.set_tooltip_text(Some("Sensitivity"));
        threshold.add_mark(-60.0, gtk::PositionType::Bottom, Some("Sensitive"));
        threshold.add_mark(-30.0, gtk::PositionType::Bottom, Some("Loud only"));
        let voice = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        voice.append(&explanation);
        voice.append(&level);
        voice.append(&threshold);
        mode_stack.add_named(&voice, Some("voice-activation"));

        // Push to talk: the global shortcut.
        let change_shortcut = gtk::Button::builder()
            .label("Change…")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let shortcut = adw::ActionRow::builder()
            .title("Shortcut")
            .subtitle("Waiting for the desktop…")
            .build();
        shortcut.add_suffix(&change_shortcut);
        let shortcut_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        shortcut_list.append(&shortcut);
        let ptt = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        ptt.append(&caption(
            "Others hear you while you hold the shortcut, also when brabbel is in the background, or the talk button next to the level meter.",
        ));
        ptt.append(&shortcut_list);
        mode_stack.add_named(&ptt, Some("push-to-talk"));

        let noise_suppression = adw::SwitchRow::builder()
            .title("Noise Suppression")
            .active(true)
            .build();
        let agc = adw::SwitchRow::builder()
            .title("Automatic Gain")
            .subtitle("Raises a quiet microphone while you speak")
            .active(true)
            .build();
        let agc_max_gain = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 30.0, 1.0);
        agc_max_gain.set_digits(0);
        agc_max_gain.set_draw_value(false);
        agc_max_gain.set_value(20.0);
        agc_max_gain.set_hexpand(true);
        agc_max_gain.set_valign(gtk::Align::Center);
        agc_max_gain.set_width_request(120);
        let agc_max_gain_label = gtk::Label::builder()
            .label("20 dB")
            .width_chars(5)
            .xalign(1.0)
            .css_classes(["dim-label"])
            .build();
        let agc_max_gain_row = adw::ActionRow::builder()
            .title("Maximum Amplification")
            .build();
        agc_max_gain_row.add_suffix(&agc_max_gain);
        agc_max_gain_row.add_suffix(&agc_max_gain_label);
        let loopback = adw::SwitchRow::builder()
            .title("Hear Yourself")
            .subtitle("The server echoes your voice back")
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&noise_suppression);
        list.append(&agc);
        list.append(&agc_max_gain_row);
        list.append(&loopback);
        let devices = gtk::Button::builder()
            .label("Devices…")
            .halign(gtk::Align::End)
            .build();

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .width_request(340)
            .build();
        content.append(&modes);
        content.append(&mode_stack);
        content.append(&list);
        content.append(&devices);
        Self {
            content,
            voice_activation,
            push_to_talk,
            mode_stack,
            level,
            threshold,
            shortcut,
            change_shortcut,
            noise_suppression,
            agc,
            agc_max_gain_row,
            agc_max_gain,
            agc_max_gain_label,
            loopback,
            devices,
        }
    }
}

fn caption(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(38)
        .css_classes(["dim-label", "caption"])
        .build()
}

#[cfg(test)]
mod tests {
    #[test]
    fn meter_mapping() {
        assert_eq!(super::meter_value(-96.0), 0.0);
        assert_eq!(super::meter_value(-40.0), 0.5);
        assert_eq!(super::meter_value(3.0), 1.0);
    }

    #[test]
    fn reconnect_banner_text() {
        assert_eq!(
            super::reconnect_text(4, 3),
            "Connection lost. Reconnecting in 4 s … (attempt 3)"
        );
        assert_eq!(
            super::reconnect_text(0, 1),
            "Connection lost. Reconnecting … (attempt 1)"
        );
    }
}
