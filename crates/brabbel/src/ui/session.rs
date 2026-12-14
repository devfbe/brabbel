//! The connected view: channel tree with voice bar on the left, chat on the right.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::{ServerModel, User};
use gtk::glib;

/// Indentation per tree level in pixels.
const INDENT: i32 = 18;
/// Mapping from the sensitivity slider (dB) to the level bar (0..1).
const METER_FLOOR_DB: f64 = -80.0;

/// Something the user did in the session view.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionAction {
    JoinChannel(u32),
    SendText(String),
    SetMute(bool),
    SetDeaf(bool),
    SetThreshold(f32),
    SetNoiseSuppression(bool),
    SetLoopback(bool),
    Disconnect,
}

pub struct SessionPage {
    pub page: adw::NavigationPage,
    pub split: adw::OverlaySplitView,
    title: adw::WindowTitle,
    chat_title: adw::WindowTitle,
    tree: gtk::ListBox,
    chat: gtk::ListBox,
    chat_scroll: gtk::ScrolledWindow,
    entry: gtk::Entry,
    level: gtk::LevelBar,
    settings_level: gtk::LevelBar,
    transmit_icon: gtk::Image,
    mute: gtk::ToggleButton,
    deaf: gtk::ToggleButton,
    threshold: gtk::Scale,
    noise_suppression: adw::SwitchRow,
    loopback: adw::SwitchRow,
    /// Status icons of user rows, for in-place talking updates.
    user_icons: RefCell<HashMap<u32, gtk::Image>>,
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

        let tree = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .selection_mode(gtk::SelectionMode::None)
            .build();
        let tree_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&tree)
            .build();

        let transmit_icon = gtk::Image::builder()
            .icon_name("audio-input-microphone-symbolic")
            .css_classes(["status"])
            .tooltip_text("Microphone")
            .build();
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

        let (settings_box, threshold, settings_level, noise_suppression, loopback) =
            audio_settings();
        let popover = gtk::Popover::builder().child(&settings_box).build();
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
        voice_bar.append(&transmit_icon);
        voice_bar.append(&level);
        voice_bar.append(&mute);
        voice_bar.append(&deaf);
        voice_bar.append(&settings);

        let sidebar = adw::ToolbarView::new();
        sidebar.add_top_bar(&sidebar_header);
        sidebar.set_content(Some(&tree_scroll));
        sidebar.add_bottom_bar(&voice_bar);

        // Content: chat.
        let chat_title = adw::WindowTitle::new("Chat", "");
        let chat_header = adw::HeaderBar::builder().title_widget(&chat_title).build();
        let show_sidebar = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Channels")
            .build();
        chat_header.pack_start(&show_sidebar);

        let chat = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["background"])
            .valign(gtk::Align::End)
            .build();
        let chat_clamp = adw::Clamp::builder().maximum_size(800).child(&chat).build();
        let chat_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&chat_clamp)
            .build();

        let entry = gtk::Entry::builder()
            .placeholder_text("Message")
            .hexpand(true)
            .build();
        let send = gtk::Button::builder()
            .icon_name("mail-send-symbolic")
            .tooltip_text("Send")
            .css_classes(["suggested-action", "circular"])
            .build();
        let entry_box = gtk::Box::builder()
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        entry_box.append(&entry);
        entry_box.append(&send);
        let entry_clamp = adw::Clamp::builder()
            .maximum_size(800)
            .child(&entry_box)
            .build();

        let content = adw::ToolbarView::new();
        content.add_top_bar(&chat_header);
        content.set_content(Some(&chat_scroll));
        content.add_bottom_bar(&entry_clamp);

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

        let this = Rc::new(Self {
            page,
            split: split.clone(),
            title,
            chat_title,
            tree,
            chat,
            chat_scroll,
            entry,
            level,
            settings_level,
            transmit_icon,
            mute,
            deaf,
            threshold,
            noise_suppression,
            loopback,
            user_icons: RefCell::new(HashMap::new()),
            updating,
        });
        this.connect_signals(on_action, &disconnect, &send, &split);
        this
    }

    fn connect_signals(
        &self,
        on_action: impl Fn(SessionAction) + Clone + 'static,
        disconnect: &gtk::Button,
        send: &gtk::Button,
        split: &adw::OverlaySplitView,
    ) {
        let action = on_action.clone();
        disconnect.connect_clicked(move |_| action(SessionAction::Disconnect));

        let action = on_action.clone();
        let split_view = split.clone();
        self.tree.connect_row_activated(move |_, row| {
            if let Some(id) = row.widget_name().strip_prefix("channel-")
                && let Ok(id) = id.parse()
            {
                action(SessionAction::JoinChannel(id));
                if split_view.is_collapsed() {
                    split_view.set_show_sidebar(false);
                }
            }
        });

        let submit = {
            let action = on_action.clone();
            let entry = self.entry.clone();
            move || {
                let text = entry.text().trim().to_string();
                if !text.is_empty() {
                    action(SessionAction::SendText(text));
                    entry.set_text("");
                }
            }
        };
        let submit_clone = submit.clone();
        self.entry.connect_activate(move |_| submit_clone());
        send.connect_clicked(move |_| submit());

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
        self.threshold.connect_value_changed(move |scale| {
            action(SessionAction::SetThreshold(scale.value() as f32));
        });
        let action = on_action.clone();
        self.noise_suppression.connect_active_notify(move |row| {
            action(SessionAction::SetNoiseSuppression(row.is_active()))
        });
        let action = on_action;
        self.loopback
            .connect_active_notify(move |row| action(SessionAction::SetLoopback(row.is_active())));
    }

    /// Resets the page for a new connection.
    pub fn reset(&self, server_name: &str, threshold_db: f32, noise_suppression: bool) {
        self.page.set_title(server_name);
        self.title.set_title(server_name);
        self.title.set_subtitle("Connecting…");
        self.chat.remove_all();
        self.tree.remove_all();
        self.user_icons.borrow_mut().clear();
        self.entry.set_text("");
        self.threshold.set_value(f64::from(threshold_db));
        self.noise_suppression.set_active(noise_suppression);
        self.loopback.set_active(false);
        self.set_self_state(false, false);
        self.set_level(-96.0, threshold_db);
        self.set_transmitting(false);
    }

    pub fn set_status(&self, status: &str) {
        self.title.set_subtitle(status);
    }

    pub fn set_channel_name(&self, name: &str) {
        self.chat_title.set_subtitle(name);
        self.entry
            .set_placeholder_text(Some(&format!("Message {name}")));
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
        if muted || deafened {
            self.transmit_icon.add_css_class("muted");
            self.transmit_icon
                .set_icon_name(Some("microphone-disabled-symbolic"));
        } else {
            self.transmit_icon.remove_css_class("muted");
            self.transmit_icon
                .set_icon_name(Some("audio-input-microphone-symbolic"));
        }
    }

    pub fn set_level(&self, level_db: f32, threshold_db: f32) {
        let value = meter_value(f64::from(level_db));
        for bar in [&self.level, &self.settings_level] {
            bar.set_value(value);
            if level_db < threshold_db {
                bar.add_css_class("below-threshold");
            } else {
                bar.remove_css_class("below-threshold");
            }
        }
    }

    pub fn set_transmitting(&self, transmitting: bool) {
        if transmitting {
            self.transmit_icon.add_css_class("transmitting");
        } else {
            self.transmit_icon.remove_css_class("transmitting");
        }
    }

    pub fn set_talking(&self, session: u32, talking: bool) {
        if let Some(icon) = self.user_icons.borrow().get(&session) {
            if talking {
                icon.add_css_class("talking");
            } else {
                icon.remove_css_class("talking");
            }
        }
    }

    /// Rebuilds the channel tree.
    pub fn rebuild_tree(&self, model: &ServerModel, own: Option<u32>, talking: &HashSet<u32>) {
        let scroll = self
            .tree
            .parent()
            .and_then(|p| p.parent())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|s| s.vadjustment().value());

        self.tree.remove_all();
        let mut icons = self.user_icons.borrow_mut();
        icons.clear();
        if model.channels.contains_key(&0) {
            self.add_channel(model, 0, 0, own, talking, &mut icons);
        }
        drop(icons);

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

    fn add_channel(
        &self,
        model: &ServerModel,
        id: u32,
        depth: i32,
        own: Option<u32>,
        talking: &HashSet<u32>,
        icons: &mut HashMap<u32, gtk::Image>,
    ) {
        let Some(channel) = model.channels.get(&id) else {
            return;
        };
        let users = model.users_in(id);
        let row_box = gtk::Box::builder()
            .spacing(8)
            .margin_start(depth * INDENT)
            .build();
        row_box.append(&gtk::Image::from_icon_name("folder-symbolic"));
        let name = gtk::Label::builder()
            .label(if channel.name.is_empty() && id == 0 {
                "Root"
            } else {
                &channel.name
            })
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["channel-name"])
            .build();
        row_box.append(&name);
        if !users.is_empty() {
            row_box.append(
                &gtk::Label::builder()
                    .label(users.len().to_string())
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
        }
        let row = gtk::ListBoxRow::builder()
            .child(&row_box)
            .name(format!("channel-{id}"))
            .tooltip_text("Click to join")
            .build();
        self.tree.append(&row);

        for user in users {
            self.add_user(user, depth + 1, own, talking, icons);
        }
        for child in model.children_of(id) {
            if child.id != id {
                self.add_channel(model, child.id, depth + 1, own, talking, icons);
            }
        }
    }

    fn add_user(
        &self,
        user: &User,
        depth: i32,
        own: Option<u32>,
        talking: &HashSet<u32>,
        icons: &mut HashMap<u32, gtk::Image>,
    ) {
        let row_box = gtk::Box::builder()
            .spacing(8)
            .margin_start(depth * INDENT)
            .build();
        let icon = gtk::Image::builder()
            .icon_name("avatar-default-symbolic")
            .css_classes(["status"])
            .build();
        if talking.contains(&user.session) {
            icon.add_css_class("talking");
        }
        row_box.append(&icon);
        let name = gtk::Label::builder()
            .label(&user.name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        if Some(user.session) == own {
            name.add_css_class("own-user");
        }
        row_box.append(&name);

        let badge = |icon_name: &str, tooltip: &str| {
            let image = gtk::Image::builder()
                .icon_name(icon_name)
                .tooltip_text(tooltip)
                .css_classes(["dim-label"])
                .build();
            row_box.append(&image);
        };
        if user.deaf {
            badge("audio-volume-muted-symbolic", "Deafened by server");
        } else if user.self_deaf {
            badge("audio-volume-muted-symbolic", "Deafened");
        }
        if user.mute || user.suppress {
            badge("microphone-disabled-symbolic", "Muted by server");
        } else if user.self_mute {
            badge("microphone-disabled-symbolic", "Muted");
        }
        if user.recording {
            badge("media-record-symbolic", "Recording");
        }

        let row = gtk::ListBoxRow::builder()
            .child(&row_box)
            .activatable(false)
            .name(format!("user-{}", user.session))
            .build();
        self.tree.append(&row);
        icons.insert(user.session, icon);
    }

    /// Appends a chat message. `sender` is `None` for system messages.
    pub fn add_message(&self, sender: Option<&str>, text: &str) {
        let row_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .css_classes(["chat-row"])
            .build();
        let time = glib::DateTime::now_local()
            .and_then(|t| t.format("%H:%M"))
            .map(|t| t.to_string())
            .unwrap_or_default();
        let header = gtk::Box::builder().spacing(8).build();
        let sender_label = gtk::Label::builder()
            .label(sender.unwrap_or("Server"))
            .xalign(0.0)
            .css_classes(["chat-sender"])
            .build();
        if sender.is_none() {
            sender_label.add_css_class("dim-label");
        }
        header.append(&sender_label);
        header.append(
            &gtk::Label::builder()
                .label(time)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        let body = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .build();
        if sender.is_none() {
            body.add_css_class("chat-system");
        }
        row_box.append(&header);
        row_box.append(&body);
        let row = gtk::ListBoxRow::builder()
            .child(&row_box)
            .activatable(false)
            .focusable(false)
            .build();
        self.chat.append(&row);

        // Keep the newest message in view once GTK has measured the new row.
        let adjustment = self.chat_scroll.vadjustment();
        glib::idle_add_local_once(move || {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }
}

/// Maps dBFS to the 0..1 range of the level bars.
fn meter_value(db: f64) -> f64 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// The audio settings popover content.
fn audio_settings() -> (
    gtk::Box,
    gtk::Scale,
    gtk::LevelBar,
    adw::SwitchRow,
    adw::SwitchRow,
) {
    let heading = gtk::Label::builder()
        .label("Voice Activation")
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let explanation = gtk::Label::builder()
        .label("You are heard when the green bar passes the slider.")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(36)
        .css_classes(["dim-label", "caption"])
        .build();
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
    let threshold = gtk::Scale::with_range(gtk::Orientation::Horizontal, METER_FLOOR_DB, 0.0, 1.0);
    threshold.set_draw_value(false);
    threshold.set_tooltip_text(Some("Sensitivity"));
    threshold.add_mark(-60.0, gtk::PositionType::Bottom, Some("Sensitive"));
    threshold.add_mark(-30.0, gtk::PositionType::Bottom, Some("Loud only"));

    let noise_suppression = adw::SwitchRow::builder()
        .title("Noise Suppression")
        .active(true)
        .build();
    let loopback = adw::SwitchRow::builder()
        .title("Hear Yourself")
        .subtitle("The server echoes your voice back")
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&noise_suppression);
    list.append(&loopback);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .width_request(320)
        .build();
    content.append(&heading);
    content.append(&explanation);
    content.append(&level);
    content.append(&threshold);
    content.append(&list);
    (content, threshold, level, noise_suppression, loopback)
}

#[cfg(test)]
mod tests {
    #[test]
    fn meter_mapping() {
        assert_eq!(super::meter_value(-96.0), 0.0);
        assert_eq!(super::meter_value(-40.0), 0.5);
        assert_eq!(super::meter_value(3.0), 1.0);
    }
}
