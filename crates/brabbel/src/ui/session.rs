//! The connected view: channel tree with voice bar on the left, chat on the right.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::{Channel, ServerModel, TreeEntry, User};
use gtk::glib;

use super::push_to_talk::ShortcutState;
use crate::store::AudioSettings;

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
    SetPushToTalk(bool),
    /// The on-screen talk button was pressed or released.
    TalkPressed(bool),
    ConfigureShortcut,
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
    talk: gtk::Button,
    mute: gtk::ToggleButton,
    deaf: gtk::ToggleButton,
    audio: AudioSettingsView,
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
            talk,
            mute,
            deaf,
            audio,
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
    pub fn reset(&self, server_name: &str, audio: &AudioSettings) {
        self.page.set_title(server_name);
        self.title.set_title(server_name);
        self.title.set_subtitle("Connecting…");
        self.chat.remove_all();
        self.tree.remove_all();
        self.user_icons.borrow_mut().clear();
        self.entry.set_text("");
        self.updating.set(true);
        self.audio
            .threshold
            .set_value(f64::from(audio.threshold_db));
        self.audio
            .noise_suppression
            .set_active(audio.noise_suppression);
        self.audio.loopback.set_active(false);
        self.updating.set(false);
        self.set_push_to_talk(audio.push_to_talk);
        self.set_talk_active(false);
        self.set_self_state(false, false);
        self.set_level(-96.0);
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
        for entry in model.tree() {
            match entry {
                TreeEntry::Channel {
                    channel,
                    depth,
                    user_count,
                } => self.add_channel(channel, depth, user_count),
                TreeEntry::User { user, depth } => {
                    let icon = self.add_user(user, depth, own, talking);
                    icons.insert(user.session, icon);
                }
            }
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

    fn add_channel(&self, channel: &Channel, depth: usize, user_count: usize) {
        let row_box = gtk::Box::builder()
            .spacing(8)
            .margin_start(indent(depth))
            .build();
        row_box.append(&gtk::Image::from_icon_name("folder-symbolic"));
        let name = gtk::Label::builder()
            .label(if channel.name.is_empty() && channel.id == 0 {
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
        if user_count > 0 {
            row_box.append(
                &gtk::Label::builder()
                    .label(user_count.to_string())
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
        }
        let row = gtk::ListBoxRow::builder()
            .child(&row_box)
            .name(format!("channel-{}", channel.id))
            .tooltip_text("Click to join")
            .build();
        self.tree.append(&row);
    }

    fn add_user(
        &self,
        user: &User,
        depth: usize,
        own: Option<u32>,
        talking: &HashSet<u32>,
    ) -> gtk::Image {
        let row_box = gtk::Box::builder()
            .spacing(8)
            .margin_start(indent(depth))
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
        icon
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

/// Left margin for a tree row, capped so absurdly deep trees stay usable.
fn indent(depth: usize) -> i32 {
    INDENT * depth.min(12) as i32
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
    loopback: adw::SwitchRow,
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
            loopback,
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
}
