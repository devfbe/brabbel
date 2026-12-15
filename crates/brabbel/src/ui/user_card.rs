//! The user card: comment and per-user settings of one user.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::avatar;
use super::channel_info::{
    MAX_PICTURES, append_blocks, clear, decode_pictures, dim_label, limit_pictures,
};
use crate::rich_text;
use crate::store::UserPrefs;

const CARD_WIDTH: i32 = 320;
const AVATAR_SIZE: i32 = 48;
/// Longer comments scroll.
const MAX_COMMENT_HEIGHT: i32 = 240;

/// What the card shows about a user.
#[derive(Debug, Clone, PartialEq)]
pub struct UserCardInfo {
    pub session: u32,
    pub name: String,
    /// The user is registered on the server.
    pub registered: bool,
    /// The user has a certificate, so the settings are remembered.
    pub has_certificate: bool,
    pub channel: String,
    /// The own user gets the comment only.
    pub own: bool,
    /// Comment HTML; `None` while it is still loading.
    pub comment: Option<String>,
    pub prefs: UserPrefs,
}

pub struct UserCard {
    popover: gtk::Popover,
    session: u32,
    comment: gtk::Box,
    /// Only the newest comment is shown when renderings overlap.
    generation: Rc<Cell<u64>>,
}

/// Opens the card in a popover attached to `parent`. `on_prefs` gets the
/// complete settings after each change.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    info: UserCardInfo,
    on_prefs: impl Fn(UserPrefs) + 'static,
    on_message: impl Fn() + 'static,
) -> UserCard {
    let comment = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();

    let tags = gtk::Box::builder().spacing(6).build();
    let mut chips = Vec::new();
    if info.registered {
        chips.push("Registered");
    }
    chips.push(info.channel.as_str());
    for text in chips {
        tags.append(
            &gtk::Label::builder()
                .label(text)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["chip", "caption"])
                .build(),
        );
    }
    let name = gtk::Label::builder()
        .label(&info.name)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title-3"])
        .build();
    let who = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .valign(gtk::Align::Center)
        .build();
    who.append(&name);
    who.append(&tags);
    let head = gtk::Box::builder().spacing(12).build();
    head.append(&avatar::avatar(&info.name, AVATAR_SIZE));
    head.append(&who);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    body.append(&head);
    body.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(MAX_COMMENT_HEIGHT)
            .child(&comment)
            .build(),
    );
    if !info.own {
        body.append(&settings(&info.prefs, info.has_certificate, on_prefs));
    }
    let popover = gtk::Popover::builder()
        .child(
            &adw::Clamp::builder()
                .maximum_size(CARD_WIDTH)
                .tightening_threshold(CARD_WIDTH)
                .child(&{
                    let content = gtk::Box::builder()
                        .orientation(gtk::Orientation::Vertical)
                        .width_request(CARD_WIDTH)
                        .build();
                    content.append(&body);
                    content
                })
                .build(),
        )
        .build();
    if !info.own {
        let message = gtk::Button::builder()
            .label("Message")
            .css_classes(["suggested-action"])
            .build();
        body.append(&message);
        let weak = popover.downgrade();
        message.connect_clicked(move |_| {
            if let Some(popover) = weak.upgrade() {
                popover.popdown();
            }
            on_message();
        });
    }
    popover.set_parent(parent);
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });

    let card = UserCard {
        popover,
        session: info.session,
        comment,
        generation: Rc::new(Cell::new(0)),
    };
    match info.comment {
        Some(html) => card.set_comment(&html),
        None => card.show_spinner(),
    }
    card.popover.popup();
    card
}

/// The volume slider and the two switches. Every change reports the whole
/// settings.
fn settings(
    prefs: &UserPrefs,
    has_certificate: bool,
    on_prefs: impl Fn(UserPrefs) + 'static,
) -> gtk::Box {
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 200.0, 5.0);
    volume.set_draw_value(false);
    volume.set_hexpand(true);
    volume.add_mark(100.0, gtk::PositionType::Bottom, None);
    volume.set_value(f64::from(prefs.volume) * 100.0);
    let percent = gtk::Label::builder()
        .width_chars(5)
        .xalign(1.0)
        .css_classes(["numeric"])
        .build();
    let show_percent = {
        let percent = percent.clone();
        move |value: f64| percent.set_label(&format!("{value:.0} %"))
    };
    show_percent(volume.value());
    let slider_row = gtk::Box::builder().spacing(10).build();
    slider_row.append(&gtk::Image::from_icon_name("audio-volume-low-symbolic"));
    slider_row.append(&volume);
    slider_row.append(&gtk::Image::from_icon_name("audio-volume-high-symbolic"));
    slider_row.append(&percent);

    let muted = adw::SwitchRow::builder()
        .title("Mute for me")
        .active(prefs.muted)
        .build();
    let hidden = adw::SwitchRow::builder()
        .title("Hide chat messages")
        .active(prefs.hide_messages)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&muted);
    list.append(&hidden);

    let current = {
        let (volume, muted, hidden) = (volume.clone(), muted.clone(), hidden.clone());
        move || UserPrefs {
            volume: (volume.value().round() / 100.0) as f32,
            muted: muted.is_active(),
            hide_messages: hidden.is_active(),
        }
    };
    let on_prefs = Rc::new(on_prefs);
    {
        let (current, on_prefs) = (current.clone(), on_prefs.clone());
        volume.connect_value_changed(move |scale| {
            show_percent(scale.value());
            on_prefs(current());
        });
    }
    for row in [&muted, &hidden] {
        let (current, on_prefs) = (current.clone(), on_prefs.clone());
        row.connect_active_notify(move |_| on_prefs(current()));
    }

    let section = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .build();
    section.append(&dim_label("Volume for you"));
    section.append(&slider_row);
    section.append(&list);
    section.append(&dim_label(prefs_note(has_certificate)));
    section
}

/// How long the settings last: settings are keyed by certificate only.
fn prefs_note(has_certificate: bool) -> &'static str {
    if has_certificate {
        "Remembered by certificate, even if the name changes."
    } else {
        "For this session only (no certificate)."
    }
}

impl UserCard {
    pub fn session(&self) -> u32 {
        self.session
    }

    /// Points the card at `widget`, which must be inside the card's parent.
    pub fn point_at(&self, widget: &impl IsA<gtk::Widget>) {
        let Some(parent) = self.popover.parent() else {
            return;
        };
        if let Some(bounds) = widget.compute_bounds(&parent) {
            self.popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                bounds.x() as i32,
                bounds.y() as i32,
                bounds.width() as i32,
                bounds.height() as i32,
            )));
        }
    }

    pub fn is_open(&self) -> bool {
        self.popover.is_visible()
    }

    pub fn close(&self) {
        self.popover.popdown();
    }

    /// Shows the comment. Rendering runs off the main thread, so a huge
    /// comment never blocks the window.
    pub fn set_comment(&self, html: &str) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        if html.is_empty() {
            clear(&self.comment);
            self.comment.append(&dim_label("No comment."));
            return;
        }
        self.show_spinner();
        let html = html.to_owned();
        let current = self.generation.clone();
        let comment = self.comment.clone();
        glib::spawn_future_local(async move {
            let rendered = gio::spawn_blocking(move || {
                let (blocks, hidden) = limit_pictures(rich_text::render(&html), MAX_PICTURES);
                (decode_pictures(blocks), hidden)
            })
            .await;
            if current.get() != generation {
                return;
            }
            clear(&comment);
            match rendered {
                Ok((blocks, hidden)) => append_blocks(&comment, blocks, hidden),
                Err(_) => comment.append(&dim_label("The comment could not be shown.")),
            }
        });
    }

    fn show_spinner(&self) {
        clear(&self.comment);
        self.comment.append(
            &adw::Spinner::builder()
                .height_request(32)
                .halign(gtk::Align::Center)
                .build(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::prefs_note;

    #[test]
    fn users_without_certificate_get_session_only_settings() {
        assert_eq!(prefs_note(false), "For this session only (no certificate).");
        assert_eq!(
            prefs_note(true),
            "Remembered by certificate, even if the name changes."
        );
    }
}
