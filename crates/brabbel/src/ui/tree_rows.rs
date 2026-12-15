//! Widgets for the rows of the channel tree laid out by [`super::tree`].

use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::{Channel, ServerModel, User};

use super::avatar;
use super::channel_info::ChannelInfo;
use super::tree::{Expand, Row};
use super::user_prefs::UserPrefsBook;

/// Indentation per tree level in pixels.
const INDENT: i32 = 14;
/// Size of avatars in the tree.
const AVATAR_SIZE: i32 = 20;
/// Size of icons and in-row buttons.
const ICON_SIZE: i32 = 16;
/// Spacing between the parts of a row.
const SPACING: i32 = 4;
/// Channel names keep at least this many characters before ellipsizing.
const MIN_NAME_CHARS: usize = 10;
/// Ships with brabbel: Adwaita has no chain icon.
const LINK_ICON: &str = "io.github.devfbe.Brabbel-channel-link-symbolic";

/// No crossed speech bubble in Adwaita; the crossed bell says the same.
const HIDDEN_ICON: &str = "notifications-disabled-symbolic";

/// Called when a channel's disclosure button is clicked: channel id, open now.
pub type OnToggle = Rc<dyn Fn(u32, bool)>;
/// Called when a channel's ℹ button is clicked.
pub type OnInfo = Rc<dyn Fn(u32, ChannelInfo, &gtk::Button)>;

pub struct RowContext<'a> {
    pub model: &'a ServerModel,
    pub own: Option<u32>,
    pub talking: &'a HashSet<u32>,
    pub prefs: &'a UserPrefsBook,
    pub on_toggle: &'a OnToggle,
    pub on_info: &'a OnInfo,
}

/// The widget for a layout row, and the avatar of a user row.
pub fn row_widget(row: &Row, ctx: &RowContext) -> Option<(gtk::ListBoxRow, Option<gtk::Widget>)> {
    match *row {
        Row::Channel {
            id,
            depth,
            people,
            own_here,
            state,
            hidden_channels,
            has_info,
            linked,
            limit,
        } => {
            let channel = ctx.model.channels.get(&id)?;
            let line = row_box(depth);
            line.append(&disclosure(id, state, ctx.on_toggle));
            line.append(
                &gtk::Image::builder()
                    .icon_name("folder-symbolic")
                    .pixel_size(ICON_SIZE)
                    .build(),
            );
            let name = channel_name(channel);
            line.append(
                &gtk::Label::builder()
                    .label(name)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(name.chars().count().min(MIN_NAME_CHARS) as i32)
                    .css_classes(["channel-name"])
                    .build(),
            );
            if state == Expand::Collapsed && hidden_channels > 0 {
                line.append(&dim_label(&match hidden_channels {
                    1 => "· 1 channel".to_string(),
                    n => format!("· {n} channels"),
                }));
            }
            if has_info {
                let info = channel_info(ctx.model, channel, people, limit);
                let button = small_button("help-about-symbolic", "Channel Info");
                let on_info = ctx.on_info.clone();
                button.connect_clicked(move |b| on_info(id, info.clone(), b));
                line.append(&button);
            }
            line.append(&gtk::Box::builder().hexpand(true).build());
            if linked {
                line.append(&icon(LINK_ICON, "Linked with other channels"));
            }
            if let Some((users, max)) = limit {
                line.append(&dim_label(&format!("{users}/{max}")));
            }
            if people > 0 {
                line.append(
                    &gtk::Label::builder()
                        .label(people.to_string())
                        .tooltip_text(if people == 1 {
                            "1 person".to_string()
                        } else {
                            format!("{people} people")
                        })
                        .valign(gtk::Align::Center)
                        .css_classes(["people-badge"])
                        .build(),
                );
            }
            let row = gtk::ListBoxRow::builder()
                .child(&line)
                .name(format!("channel-{id}"))
                .tooltip_text("Click to join")
                .build();
            if own_here {
                row.add_css_class("own-channel");
            }
            Some((row, None))
        }
        Row::User { session, depth } => {
            let user = ctx.model.users.get(&session)?;
            let (row, avatar) = user_row(user, depth, ctx);
            Some((row, Some(avatar)))
        }
        Row::Folded {
            first,
            count,
            depth,
        } => {
            let line = row_box(depth);
            line.append(
                &gtk::Image::builder()
                    .icon_name("pan-end-symbolic")
                    .pixel_size(ICON_SIZE)
                    .css_classes(["dim-label"])
                    .build(),
            );
            line.append(&dim_label(&format!("{count} empty channels")));
            let row = gtk::ListBoxRow::builder()
                .child(&line)
                .name(format!("folded-{first}"))
                .tooltip_text("Show these channels")
                .build();
            Some((row, None))
        }
    }
}

fn user_row(user: &User, depth: usize, ctx: &RowContext) -> (gtk::ListBoxRow, gtk::Widget) {
    // Members start under their channel's name: past its disclosure and icon.
    let line = row_box(depth.saturating_sub(1));
    line.set_margin_start(line.margin_start() + 2 * (ICON_SIZE + SPACING));
    let avatar = avatar::avatar(&user.name, AVATAR_SIZE);
    if ctx.talking.contains(&user.session) {
        avatar.add_css_class("talking");
    }
    line.append(&avatar);
    let is_own = ctx.own == Some(user.session);
    let name = gtk::Label::builder()
        .label(&user.name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if is_own {
        name.add_css_class("own-user");
    }
    line.append(&name);

    if user.self_mute && !(user.mute || user.suppress) {
        line.append(&icon("microphone-disabled-symbolic", "Muted"));
    }
    if user.self_deaf && !user.deaf {
        line.append(&icon("audio-volume-muted-symbolic", "Deafened"));
    }
    if user.mute || user.suppress {
        line.append(&icon("microphone-disabled-symbolic", "Muted by server"));
    }
    if user.deaf {
        line.append(&icon("audio-volume-muted-symbolic", "Deafened by server"));
    }
    if user.recording {
        line.append(&icon("media-record-symbolic", "Recording"));
    }
    let prefs = ctx.prefs.get(user);
    if prefs.muted {
        line.append(&icon("audio-volume-muted-symbolic", "Muted for you"));
    } else if (prefs.volume - 1.0).abs() > f32::EPSILON {
        line.append(&dim_label(&volume_text(prefs.volume)));
    }
    if prefs.hide_messages {
        line.append(&icon(HIDDEN_ICON, "Chat messages hidden"));
    }
    if !user.comment.is_empty() || user.comment_hash.is_some() {
        line.append(&icon("user-info-symbolic", "Has a comment"));
    }

    let row = gtk::ListBoxRow::builder()
        .child(&line)
        .name(format!("user-{}", user.session))
        .tooltip_text("Click for details")
        .build();
    (row, avatar)
}

/// The card facts of a channel; the description and link are filled in later.
fn channel_info(
    model: &ServerModel,
    channel: &Channel,
    people: usize,
    limit: Option<(usize, u32)>,
) -> ChannelInfo {
    let mut path = Vec::new();
    let mut current = Some(channel);
    // Bounded, in case a server sends a parent cycle.
    while let Some(c) = current.filter(|_| path.len() <= model.channels.len()) {
        let Some(parent) = c.parent else { break };
        path.push(c.name.clone());
        current = model.channels.get(&parent);
    }
    path.reverse();
    ChannelInfo {
        name: channel_name(channel).to_string(),
        path,
        people,
        links: channel
            .links
            .iter()
            .filter_map(|id| model.channels.get(id))
            .map(|c| channel_name(c).to_string())
            .collect(),
        limit,
        description: None,
        link: String::new(),
    }
}

fn channel_name(channel: &Channel) -> &str {
    if channel.name.is_empty() && channel.parent.is_none() {
        "Root"
    } else {
        &channel.name
    }
}

fn disclosure(id: u32, state: Expand, on_toggle: &OnToggle) -> gtk::Widget {
    let (icon_name, tooltip) = match state {
        Expand::Leaf => {
            return gtk::Box::builder()
                .width_request(ICON_SIZE)
                .build()
                .upcast();
        }
        Expand::Expanded => ("pan-down-symbolic", "Collapse"),
        Expand::Collapsed => ("pan-end-symbolic", "Expand"),
    };
    let button = small_button(icon_name, tooltip);
    let on_toggle = on_toggle.clone();
    let open = state == Expand::Collapsed;
    button.connect_clicked(move |_| on_toggle(id, open));
    button.upcast()
}

/// A flat button inside a row; clicking it never activates the row.
fn small_button(icon_name: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(
            &gtk::Image::builder()
                .icon_name(icon_name)
                .pixel_size(ICON_SIZE)
                .build(),
        )
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "tree-button"])
        .build()
}

fn icon(icon_name: &str, tooltip: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon_name)
        .tooltip_text(tooltip)
        .pixel_size(ICON_SIZE)
        .css_classes(["dim-label"])
        .build()
}

fn dim_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(["dim-label", "caption"])
        .build()
}

/// The tree text for a user's volume, e.g. `60 %`.
fn volume_text(volume: f32) -> String {
    format!("{:.0} %", volume * 100.0)
}

fn row_box(depth: usize) -> gtk::Box {
    gtk::Box::builder()
        .spacing(SPACING)
        .margin_start(indent(depth))
        .build()
}

/// Left margin for a tree row, capped so absurdly deep trees stay usable.
fn indent(depth: usize) -> i32 {
    INDENT * depth.min(12) as i32
}

#[cfg(test)]
mod tests {
    #[test]
    fn volume_is_shown_in_percent() {
        assert_eq!(super::volume_text(0.6), "60 %");
        assert_eq!(super::volume_text(2.0), "200 %");
    }
}
