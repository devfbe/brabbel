//! The channel info card: header picture, description and facts.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::chat;
use crate::image;
use crate::rich_text::{self, Block};

/// Width of the card.
const CARD_WIDTH: i32 = 340;
const HEADER_HEIGHT: i32 = 120;
/// Longer descriptions scroll.
const MAX_DESCRIPTION_HEIGHT: i32 = 320;
/// Pictures are large even when decoded off the main thread; the card shows
/// only a few.
pub(super) const MAX_PICTURES: usize = 4;

/// What the card shows about a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub name: String,
    /// Names from below the root down to the channel itself.
    pub path: Vec<String>,
    /// People in the channel and below.
    pub people: usize,
    /// Names of linked channels.
    pub links: Vec<String>,
    /// `(people directly in the channel, max users)`.
    pub limit: Option<(usize, u32)>,
    /// Description HTML; `None` while it is still loading.
    pub description: Option<String>,
    /// The `mumble://` link for "Copy link".
    pub link: String,
}

/// A rendered block with its picture decoded, ready to show.
pub(super) enum Shown {
    Markup(String),
    /// `None` if the picture could not be decoded.
    Picture(Option<gtk::gdk::Texture>),
}

/// Decodes the pictures of `blocks`. Slow, so it runs off the main thread.
pub(super) fn decode_pictures(blocks: Vec<Block>) -> Vec<Shown> {
    blocks
        .into_iter()
        .map(|block| match block {
            Block::Markup(markup) => Shown::Markup(markup),
            Block::Image(bytes) => Shown::Picture(image::texture(&bytes)),
        })
        .collect()
}

/// An open info card.
pub struct ChannelCard {
    popover: gtk::Popover,
    name: String,
    header: gtk::Box,
    description: gtk::Box,
    /// Only the newest description is shown when renderings overlap.
    generation: Rc<Cell<u64>>,
}

/// Opens the card in a popover attached to `parent`.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    info: ChannelInfo,
    on_join: impl Fn() + 'static,
) -> ChannelCard {
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    let description = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();

    let facts = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .max_children_per_line(4)
        .build();
    let mut chips = Vec::new();
    if !info.path.is_empty() {
        chips.push(info.path.join(" › "));
    }
    chips.push(match info.people {
        0 => "Nobody here".to_string(),
        1 => "1 person".to_string(),
        n => format!("{n} people"),
    });
    if !info.links.is_empty() {
        chips.push(format!("Linked with {}", info.links.join(", ")));
    }
    if let Some((users, max)) = info.limit {
        chips.push(format!("{users}/{max}"));
    }
    for text in chips {
        let chip = gtk::Label::builder()
            .label(text)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["chip", "caption"])
            .build();
        let child = gtk::FlowBoxChild::builder()
            .child(&chip)
            .focusable(false)
            .build();
        facts.append(&child);
    }

    let join = gtk::Button::builder()
        .label("Join channel")
        .hexpand(true)
        .css_classes(["suggested-action"])
        .build();
    let copy = gtk::Button::builder()
        .label("Copy link")
        .hexpand(true)
        .tooltip_text(info.link.as_str())
        .build();
    let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
    buttons.append(&join);
    buttons.append(&copy);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    body.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(MAX_DESCRIPTION_HEIGHT)
            .child(&description)
            .build(),
    );
    body.append(&facts);
    body.append(&buttons);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(CARD_WIDTH)
        .build();
    content.append(&header);
    content.append(&body);
    let popover = gtk::Popover::builder()
        .child(
            &adw::Clamp::builder()
                .maximum_size(CARD_WIDTH)
                .tightening_threshold(CARD_WIDTH)
                .child(&content)
                .build(),
        )
        .css_classes(["channel-info"])
        .build();
    popover.set_parent(parent);
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });

    let weak = popover.downgrade();
    join.connect_clicked(move |_| {
        if let Some(popover) = weak.upgrade() {
            popover.popdown();
        }
        on_join();
    });
    let link = info.link.clone();
    copy.connect_clicked(move |button| {
        button.clipboard().set_text(&link);
        button.set_label("Copied");
    });

    let card = ChannelCard {
        popover,
        name: info.name,
        header,
        description,
        generation: Rc::new(Cell::new(0)),
    };
    card.show_plain_header();
    match info.description {
        Some(html) => card.set_description(&html),
        None => card.show_spinner(),
    }
    card.popover.popup();
    card
}

impl ChannelCard {
    /// Points the card at `widget`, which must be inside the card's parent.
    pub fn point_at(&self, widget: &impl IsA<gtk::Widget>) {
        point_at(&self.popover, widget);
    }

    pub fn is_open(&self) -> bool {
        self.popover.is_visible()
    }

    pub fn close(&self) {
        self.popover.popdown();
    }

    /// Shows the description. Splitting and rendering run off the main
    /// thread, so a huge description never blocks the window.
    pub fn set_description(&self, html: &str) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.show_spinner();
        let html = html.to_owned();
        let current = self.generation.clone();
        let (header, description, name) = (
            self.header.clone(),
            self.description.clone(),
            self.name.clone(),
        );
        glib::spawn_future_local(async move {
            let rendered = gio::spawn_blocking(move || {
                let (image, rest) = split_header_image(&html);
                let (blocks, hidden) = limit_pictures(rich_text::render(&rest), MAX_PICTURES);
                let header = image.as_deref().and_then(image::texture);
                (header, decode_pictures(blocks), hidden)
            })
            .await;
            if current.get() != generation {
                return;
            }
            clear(&description);
            let Ok((texture, blocks, hidden)) = rendered else {
                description.append(&dim_label("The description could not be shown."));
                return;
            };
            if let Some(texture) = texture {
                clear(&header);
                header.append(&picture_header(&name, &texture));
            }
            if blocks.is_empty() {
                description.append(&dim_label("No description."));
            }
            append_blocks(&description, blocks, hidden);
        });
    }

    fn show_spinner(&self) {
        clear(&self.description);
        self.description.append(
            &adw::Spinner::builder()
                .height_request(32)
                .halign(gtk::Align::Center)
                .build(),
        );
    }

    fn show_plain_header(&self) {
        clear(&self.header);
        self.header.append(
            &gtk::Label::builder()
                .label(&self.name)
                .xalign(0.0)
                .wrap(true)
                .margin_top(12)
                .margin_start(12)
                .margin_end(12)
                .css_classes(["title-3"])
                .build(),
        );
    }
}

/// Points `popover` at `widget`, which must be inside the popover's parent.
pub(super) fn point_at(popover: &gtk::Popover, widget: &impl IsA<gtk::Widget>) {
    let Some(parent) = popover.parent() else {
        return;
    };
    if let Some(bounds) = widget.compute_bounds(&parent) {
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
            bounds.x() as i32,
            bounds.y() as i32,
            bounds.width() as i32,
            bounds.height() as i32,
        )));
    }
}

/// Adds rendered rich text to `container`; `hidden` pictures were dropped.
pub(super) fn append_blocks(container: &gtk::Box, blocks: Vec<Shown>, hidden: usize) {
    for block in blocks {
        match block {
            Shown::Markup(markup) => {
                let label = chat::markup_label(&markup);
                // A selectable label would take the focus and select
                // all text when the card opens.
                label.set_selectable(false);
                container.append(&label);
            }
            Shown::Picture(texture) => container.append(&chat::picture_of(texture)),
        }
    }
    match hidden {
        0 => {}
        1 => container.append(&dim_label("1 more picture")),
        n => container.append(&dim_label(&format!("{n} more pictures"))),
    }
}

/// Keeps the text and the first `max` pictures; returns how many were dropped.
pub(super) fn limit_pictures(blocks: Vec<Block>, max: usize) -> (Vec<Block>, usize) {
    let mut pictures = 0;
    let kept = blocks
        .into_iter()
        .filter(|block| match block {
            Block::Image(_) => {
                pictures += 1;
                pictures <= max
            }
            Block::Markup(_) => true,
        })
        .collect();
    (kept, pictures.saturating_sub(max))
}

/// The header picture, cover-fit, with the channel name over it.
fn picture_header(name: &str, texture: &gtk::gdk::Texture) -> gtk::Widget {
    let picture = gtk::Picture::builder()
        .paintable(texture)
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .height_request(HEADER_HEIGHT)
        .build();
    // A picture's natural height is the image's; keep the header fixed.
    let clamp = adw::Clamp::builder()
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(HEADER_HEIGHT)
        .tightening_threshold(HEADER_HEIGHT)
        .child(&picture)
        .build();
    let title = gtk::Label::builder()
        .label(name)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_start(14)
        .margin_end(14)
        .margin_bottom(10)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["channel-info-title"])
        .build();
    let overlay = gtk::Overlay::builder()
        .child(&clamp)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["channel-info-header"])
        .build();
    overlay.add_overlay(&title);
    overlay.upcast()
}

pub(super) fn dim_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build()
}

pub(super) fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// The first embedded `data:` image of a description and the description
/// without it. Runs in one linear pass, whatever the input.
pub fn split_header_image(html: &str) -> (Option<Vec<u8>>, String) {
    let bytes = html.as_bytes();
    let mut pos = 0;
    while let Some(offset) = html[pos..].find('<') {
        let start = pos + offset;
        let rest = &bytes[start..];
        if rest.starts_with(b"<!--") {
            pos = html[start + 4..]
                .find("-->")
                .map_or(html.len(), |end| start + 4 + end + 3);
            continue;
        }
        let is_img = rest.len() > 4
            && rest[1..4].eq_ignore_ascii_case(b"img")
            && (rest[4].is_ascii_whitespace() || rest[4] == b'/' || rest[4] == b'>');
        if !is_img {
            pos = start + 1;
            continue;
        }
        let (end, src) = img_tag(html, start + 4);
        if let Some(image) = src.and_then(rich_text::decode_data_image) {
            return (Some(image), format!("{}{}", &html[..start], &html[end..]));
        }
        pos = end;
    }
    (None, html.to_string())
}

/// Reads the attributes of a tag from `pos` (after its name). Returns the
/// position after the tag and its `src` attribute.
fn img_tag(html: &str, mut pos: usize) -> (usize, Option<&str>) {
    let bytes = html.as_bytes();
    let mut src = None;
    let stop = |b: u8| b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/');
    loop {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/') {
            pos += 1;
        }
        if pos >= bytes.len() {
            return (bytes.len(), src);
        }
        if bytes[pos] == b'>' {
            return (pos + 1, src);
        }
        let name_start = pos;
        while pos < bytes.len() && !stop(bytes[pos]) {
            pos += 1;
        }
        let name = &html[name_start..pos];
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) != Some(&b'=') {
            continue;
        }
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let value = match bytes.get(pos) {
            Some(&quote @ (b'"' | b'\'')) => {
                let end = html[pos + 1..]
                    .find(char::from(quote))
                    .map_or(bytes.len(), |e| pos + 1 + e);
                let value = &html[pos + 1..end];
                pos = (end + 1).min(bytes.len());
                value
            }
            _ => {
                let start = pos;
                while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' {
                    pos += 1;
                }
                &html[start..pos]
            }
        };
        if src.is_none() && name.eq_ignore_ascii_case("src") {
            src = Some(value);
        }
    }
}

/// A `mumble://` link to a channel, given its path below the root.
pub fn channel_link(host: &str, port: u16, path: &[&str]) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let mut link = format!("mumble://{host}:{port}/");
    for (i, segment) in path.iter().enumerate() {
        if i > 0 {
            link.push('/');
        }
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                link.push(char::from(byte));
            } else {
                link.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    link
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use base64::Engine;

    use super::*;
    use crate::rich_text::{self, Block};

    /// A 1×1 PNG.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60,
        0x60, 0x60, 0xf8, 0x0f, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5f, 0xe5, 0xc3, 0x4b, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn img(bytes: &[u8]) -> String {
        format!(
            "<img src=\"data:image/png;base64,{}\" alt=\"x > y\"/>",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn header_image_is_split_off() {
        let mut second = PNG.to_vec();
        second.push(0);
        let html = format!(
            "<p><IMG width=10 src='http://example.com/a.png'>{}</p><p>Hello {}</p>",
            img(PNG),
            img(&second)
        );
        let (header, rest) = split_header_image(&html);
        assert_eq!(header.as_deref(), Some(PNG));
        assert_eq!(
            rest,
            format!(
                "<p><IMG width=10 src='http://example.com/a.png'></p><p>Hello {}</p>",
                img(&second)
            )
        );
        // Without a picture nothing changes.
        assert_eq!(
            split_header_image("<b>plain</b>"),
            (None, "<b>plain</b>".to_string())
        );
        // A picture in a comment is not a header.
        let commented = format!("<!-- {} -->text", img(PNG));
        assert_eq!(split_header_image(&commented), (None, commented.clone()));
    }

    #[test]
    fn hostile_description_stays_bounded() {
        let mut html = String::new();
        for _ in 0..50 {
            html.push_str(&"<b>".repeat(20_000));
            html.push_str(&img(PNG));
        }
        assert!(html.len() > 3_000_000);

        let start = Instant::now();
        let (header, rest) = split_header_image(&html);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(header.as_deref(), Some(PNG));
        assert_eq!(rest.matches("<img").count(), 49);

        let images = rich_text::render(&rest)
            .into_iter()
            .filter(|b| matches!(b, Block::Image(_)))
            .count();
        assert_eq!(images, 49);
    }

    #[test]
    fn pictures_are_decoded_before_they_are_shown() {
        let shown = decode_pictures(vec![
            Block::Markup("text".into()),
            Block::Image(PNG.to_vec()),
            Block::Image(vec![0]),
        ]);
        assert!(matches!(&shown[0], Shown::Markup(m) if m == "text"));
        assert!(matches!(shown[1], Shown::Picture(Some(_))));
        assert!(matches!(shown[2], Shown::Picture(None)));
    }

    #[test]
    fn card_shows_only_a_few_pictures() {
        let mut blocks = vec![Block::Markup("intro".into())];
        for i in 0..10u8 {
            blocks.push(Block::Image(vec![i]));
            blocks.push(Block::Markup(format!("text {i}")));
        }
        let (kept, hidden) = limit_pictures(blocks, 4);
        assert_eq!(hidden, 6);
        let images: Vec<_> = kept
            .iter()
            .filter_map(|b| match b {
                Block::Image(bytes) => Some(bytes[0]),
                Block::Markup(_) => None,
            })
            .collect();
        assert_eq!(images, [0, 1, 2, 3]);
        // All text stays.
        assert_eq!(kept.len(), 4 + 11);
    }

    #[test]
    fn channel_links_are_encoded() {
        assert_eq!(
            channel_link("h", 64738, &["socializing", "küche"]),
            "mumble://h:64738/socializing/k%C3%BCche"
        );
        assert_eq!(
            channel_link("h", 1, &["a b/c?"]),
            "mumble://h:1/a%20b%2Fc%3F"
        );
        assert_eq!(channel_link("::1", 64738, &[]), "mumble://[::1]:64738/");
    }
}
