//! The chat: a tab for the current channel and one per private conversation,
//! messages with formatting and pictures, and the composer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::TextTarget;
use gtk::{gdk, gio, glib};

use super::avatar;
use crate::image;
use crate::rich_text::{self, Block};

/// Pictures in the chat are shown at most this large; click to enlarge.
const THUMBNAIL_WIDTH: i32 = 360;
const THUMBNAIL_HEIGHT: i32 = 270;
/// Files larger than this are not even read as attachments.
const MAX_ATTACHMENT: usize = 32 * 1024 * 1024;

/// What the server allows, from its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum length of a message without pictures.
    pub text: Option<usize>,
    /// Maximum length of a message with pictures.
    pub image: Option<usize>,
    pub html: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            text: None,
            image: None,
            html: true,
        }
    }
}

/// Where a private conversation goes after a reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rebind {
    /// The user's new session.
    To(u32),
    /// Keep it readable but refuse to send; with a notice to show, if any.
    Detach(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAction {
    Send {
        target: TextTarget,
        html: String,
    },
    Error(String),
    /// A conversation was selected, or the channel conversation moved.
    Selected(TextTarget),
}

struct Conversation {
    target: Cell<TextTarget>,
    /// A private conversation whose user could not be found after a
    /// reconnect: readable, but its session id may belong to someone else.
    detached: Cell<bool>,
    page: adw::TabPage,
    list: gtk::ListBox,
    /// Keeps the newest message in view; off while the user reads older ones.
    follow: Rc<Cell<bool>>,
}

pub struct ChatView {
    pub widget: gtk::Box,
    title: adw::WindowTitle,
    tabs: adw::TabView,
    tab_bar: adw::TabBar,
    /// The channel conversation comes first and is never closed.
    conversations: RefCell<Vec<Rc<Conversation>>>,
    composer: adw::Clamp,
    entry: gtk::Entry,
    send: gtk::Button,
    attach: gtk::Button,
    attachment: RefCell<Option<Vec<u8>>>,
    attachment_bar: gtk::Revealer,
    attachment_preview: gtk::Image,
    limits: Cell<Limits>,
    on_action: Rc<dyn Fn(ChatAction)>,
    /// Counts resets, so work started for an earlier connection can tell.
    resets: Cell<u64>,
}

impl ChatView {
    pub fn new(title: adw::WindowTitle, on_action: impl Fn(ChatAction) + 'static) -> Rc<Self> {
        let tabs = adw::TabView::builder().vexpand(true).build();
        let tab_bar = adw::TabBar::builder()
            .view(&tabs)
            .autohide(false)
            .visible(false)
            .expand_tabs(false)
            .build();

        let attachment_preview = gtk::Image::builder()
            .pixel_size(48)
            .css_classes(["attachment-preview"])
            .build();
        let remove_attachment = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Remove Picture")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let attachment_box = gtk::Box::builder()
            .spacing(8)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .build();
        attachment_box.append(&attachment_preview);
        attachment_box.append(
            &gtk::Label::builder()
                .label("Picture attached")
                .hexpand(true)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
        attachment_box.append(&remove_attachment);
        let attachment_bar = gtk::Revealer::builder()
            .child(&attachment_box)
            .reveal_child(false)
            .build();

        let attach = gtk::Button::builder()
            .icon_name("mail-attachment-symbolic")
            .tooltip_text("Attach Picture")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let entry = gtk::Entry::builder()
            .placeholder_text("Message")
            .hexpand(true)
            .tooltip_text("**bold**, *italic*, ~~strikethrough~~, `code`")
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
        entry_box.append(&attach);
        entry_box.append(&entry);
        entry_box.append(&send);

        let composer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        composer.append(&attachment_bar);
        composer.append(&entry_box);
        let composer_clamp = adw::Clamp::builder()
            .maximum_size(800)
            .child(&composer)
            .build();

        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        widget.append(&tab_bar);
        widget.append(&tabs);
        widget.append(&composer_clamp);

        let this = Rc::new(Self {
            widget,
            title,
            tabs,
            tab_bar,
            conversations: RefCell::new(Vec::new()),
            composer: composer_clamp,
            entry,
            send,
            attach,
            attachment: RefCell::new(None),
            attachment_bar,
            attachment_preview,
            limits: Cell::new(Limits::default()),
            on_action: Rc::new(on_action),
            resets: Cell::new(0),
        });
        let channel =
            this.add_conversation(TextTarget::Channel(0), "Channel", "system-users-symbolic");
        // Pinned: it cannot be closed and stays first.
        this.tabs.set_page_pinned(&channel.page, true);
        this.connect_signals(&remove_attachment);
        this
    }

    fn connect_signals(self: &Rc<Self>, remove_attachment: &gtk::Button) {
        let weak = Rc::downgrade(self);
        let tab_bar = self.tab_bar.clone();
        // Tabs only matter once there is a private conversation.
        self.tabs
            .connect_n_pages_notify(move |tabs| tab_bar.set_visible(tabs.n_pages() > 1));
        self.tabs.connect_selected_page_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.on_selection_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_close_page(move |tabs, page| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let mut conversations = this.conversations.borrow_mut();
            match conversations.iter().position(|c| &c.page == page) {
                Some(0) | None => {
                    tabs.close_page_finish(page, false);
                    glib::Propagation::Stop
                }
                Some(index) => {
                    conversations.remove(index);
                    glib::Propagation::Proceed
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let weak = Rc::downgrade(self);
        self.send.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let weak = Rc::downgrade(self);
        self.attach.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.choose_file(button);
            }
        });
        let weak = Rc::downgrade(self);
        remove_attachment.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_attachment(None);
            }
        });

        // Pasting a picture attaches it; text pastes as usual.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let paste = modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && matches!(key, gdk::Key::v | gdk::Key::V);
            match weak.upgrade() {
                Some(this) if paste && this.paste_picture() => glib::Propagation::Stop,
                _ => glib::Propagation::Proceed,
            }
        });
        self.entry.add_controller(keys);

        // Dropping a picture file or image data attaches it.
        let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        drop.set_types(&[gdk::FileList::static_type(), gdk::Texture::static_type()]);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            if let Ok(texture) = value.get::<gdk::Texture>() {
                this.set_attachment(Some(texture.save_to_png_bytes().to_vec()));
                return true;
            }
            if let Ok(files) = value.get::<gdk::FileList>()
                && let Some(file) = files.files().into_iter().next()
            {
                this.load_file(file);
                return true;
            }
            false
        });
        self.widget.add_controller(drop);
    }

    // Conversations

    fn add_conversation(&self, target: TextTarget, name: &str, icon: &str) -> Rc<Conversation> {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["background"])
            .valign(gtk::Align::End)
            .build();
        let clamp = adw::Clamp::builder().maximum_size(800).child(&list).build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        let follow = follow_bottom(&scroll.vadjustment());
        let page = self.tabs.append(&scroll);
        page.set_title(name);
        page.set_icon(Some(&gio::ThemedIcon::new(icon)));
        let conversation = Rc::new(Conversation {
            target: Cell::new(target),
            detached: Cell::new(false),
            page,
            list,
            follow,
        });
        self.conversations.borrow_mut().push(conversation.clone());
        conversation
    }

    fn conversation(&self, target: TextTarget) -> Option<Rc<Conversation>> {
        let conversations = self.conversations.borrow();
        match target {
            TextTarget::Channel(_) => conversations.first().cloned(),
            TextTarget::User(_) => conversations
                .iter()
                .find(|c| c.target.get() == target && !c.detached.get())
                .cloned(),
        }
    }

    fn private(&self, session: u32, name: &str) -> Rc<Conversation> {
        self.conversation(TextTarget::User(session))
            .unwrap_or_else(|| {
                self.add_conversation(TextTarget::User(session), name, "avatar-default-symbolic")
            })
    }

    fn selected(&self) -> Option<Rc<Conversation>> {
        let page = self.tabs.selected_page()?;
        self.conversations
            .borrow()
            .iter()
            .find(|c| c.page == page)
            .cloned()
    }

    fn on_selection_changed(&self) {
        let Some(conversation) = self.selected() else {
            return;
        };
        conversation.page.set_needs_attention(false);
        let name = conversation.page.title();
        match conversation.target.get() {
            TextTarget::Channel(_) => self.title.set_subtitle(&name),
            TextTarget::User(_) => self.title.set_subtitle(&format!("Private · {name}")),
        }
        self.entry
            .set_placeholder_text(Some(&format!("Message {name}")));
        (self.on_action)(ChatAction::Selected(conversation.target.get()));
    }

    /// Clears everything for a new connection.
    pub fn reset(&self) {
        self.resets.set(self.resets.get() + 1);
        let pages: Vec<_> = self
            .conversations
            .borrow_mut()
            .drain(1..)
            .map(|c| c.page.clone())
            .collect();
        for page in pages {
            self.tabs.close_page(&page);
        }
        if let Some(channel) = self.conversations.borrow().first() {
            channel.list.remove_all();
        }
        self.entry.set_text("");
        self.entry.set_sensitive(true);
        self.set_attachment(None);
        self.set_limits(Limits::default());
    }

    /// The channel the user is in, where channel messages go.
    pub fn set_channel(&self, id: u32, name: &str) {
        if let Some(channel) = self.conversations.borrow().first() {
            channel.target.set(TextTarget::Channel(id));
            channel.page.set_title(name);
        }
        self.on_selection_changed();
    }

    pub fn set_composer_sensitive(&self, sensitive: bool) {
        self.composer.set_sensitive(sensitive);
    }

    /// The users of the private conversations that can still send.
    pub fn private_sessions(&self) -> Vec<u32> {
        self.conversations
            .borrow()
            .iter()
            .filter(|c| !c.detached.get())
            .filter_map(|c| match c.target.get() {
                TextTarget::User(session) => Some(session),
                TextTarget::Channel(_) => None,
            })
            .collect()
    }

    /// Moves or detaches private conversations after a reconnect, by their
    /// old session.
    pub fn retarget_private(&self, moves: &[(u32, Rebind)]) {
        // Looked up before any change, so a new id that was another
        // conversation's old id cannot be confused with it.
        let found: Vec<_> = moves
            .iter()
            .filter_map(|(old, rebind)| Some((self.conversation(TextTarget::User(*old))?, rebind)))
            .collect();
        for (conversation, rebind) in found {
            match rebind {
                Rebind::To(session) => conversation.target.set(TextTarget::User(*session)),
                Rebind::Detach(notice) => {
                    conversation.detached.set(true);
                    if let Some(notice) = notice {
                        self.append(&conversation, None, &rich_text::escape(notice), false);
                    }
                }
            }
        }
    }

    /// Opens (or switches to) the private conversation with a user.
    pub fn open_private(&self, session: u32, name: &str) {
        let conversation = self.private(session, name);
        self.tabs.set_selected_page(&conversation.page);
        self.entry.grab_focus();
    }

    /// Switches to the conversation with `target`, if it is still open and
    /// can send; any channel selects the channel conversation.
    pub fn select(&self, target: TextTarget) {
        if let Some(conversation) = self.conversation(target) {
            self.tabs.set_selected_page(&conversation.page);
        }
    }

    /// The conversation shown.
    pub fn selected_target(&self) -> Option<TextTarget> {
        self.selected().map(|c| c.target.get())
    }

    pub fn set_limits(&self, limits: Limits) {
        self.limits.set(limits);
        self.attach.set_sensitive(limits.html);
        self.attach.set_tooltip_text(Some(if limits.html {
            "Attach Picture"
        } else {
            "This server does not allow pictures"
        }));
    }

    // Messages

    /// A message in the channel conversation; `sender` is `None` for the server.
    pub fn add_channel_message(&self, sender: Option<&str>, html: &str, own: bool) {
        if let Some(channel) = self.conversation(TextTarget::Channel(0)) {
            self.append(&channel, sender, html, own);
        }
    }

    /// A private message, received from or sent to `session`.
    pub fn add_private_message(
        &self,
        session: u32,
        name: &str,
        sender: &str,
        html: &str,
        own: bool,
    ) {
        let conversation = self.private(session, name);
        self.append(&conversation, Some(sender), html, own);
    }

    /// A plain-text notice from brabbel in the channel conversation.
    pub fn add_notice(&self, text: &str) {
        self.add_channel_message(None, &rich_text::escape(text), false);
    }

    /// Tells an open private conversation that its user is gone.
    pub fn user_left(&self, session: u32, name: &str) {
        if let Some(conversation) = self.conversation(TextTarget::User(session)) {
            let text = rich_text::escape(&format!("{name} left the server"));
            self.append(&conversation, None, &text, false);
        }
    }

    fn append(&self, conversation: &Conversation, sender: Option<&str>, html: &str, own: bool) {
        if own {
            conversation.follow.set(true);
        }
        conversation.list.append(&message_row(sender, html, own));
        if self.selected().is_none_or(|s| s.page != conversation.page) && !own {
            conversation.page.set_needs_attention(true);
        }
    }

    // Composing

    fn submit(self: &Rc<Self>) {
        let Some(conversation) = self.selected() else {
            return;
        };
        if conversation.detached.get() {
            self.error("This user is no longer on the server".into());
            return;
        }
        let text = self.entry.text().trim().to_string();
        let attachment = self.attachment.borrow().clone();
        if text.is_empty() && attachment.is_none() {
            return;
        }
        let limits = self.limits.get();
        let html = if limits.html {
            rich_text::compose(&text)
        } else {
            brabbel_session::text_to_html(&text)
        };

        let Some(bytes) = attachment else {
            let length = html_length(&html);
            if let Some(limit) = limits.text.filter(|&l| length > l) {
                self.error(format!(
                    "The message is too long for this server ({length} of {limit} characters)."
                ));
                return;
            }
            self.entry.set_text("");
            let target = conversation.target.get();
            (self.on_action)(ChatAction::Send { target, html });
            return;
        };

        // Re-encoding a large picture takes a moment; keep the UI responsive.
        let budget = limits
            .image
            .map(|l| l.saturating_sub(html_length(&html) + "<br/>".len()));
        self.set_busy(true);
        let this = self.clone();
        let resets = self.resets.get();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || image::image_html(&bytes, budget)).await;
            this.set_busy(false);
            // A reconnect may have moved or detached the conversation
            // meanwhile, and a new connection replaced it.
            let same_connection = this.resets.get() == resets;
            let open = same_connection
                && !conversation.detached.get()
                && this
                    .conversations
                    .borrow()
                    .iter()
                    .any(|c| Rc::ptr_eq(c, &conversation));
            if !open {
                // After a reset the composer may hold a newer picture.
                if same_connection {
                    this.set_attachment(None);
                }
                this.error("The picture was not sent because the conversation has ended.".into());
                return;
            }
            let target = conversation.target.get();
            match result {
                Ok(Ok(img)) => {
                    let html = if html.is_empty() {
                        img
                    } else {
                        format!("{html}<br/>{img}")
                    };
                    this.entry.set_text("");
                    this.set_attachment(None);
                    (this.on_action)(ChatAction::Send { target, html });
                }
                Ok(Err(err)) => this.error(err.to_string()),
                Err(_) => this.error("Preparing the picture failed.".into()),
            }
        });
    }

    fn set_busy(&self, busy: bool) {
        self.entry.set_sensitive(!busy);
        self.send.set_sensitive(!busy);
        self.attach.set_sensitive(!busy && self.limits.get().html);
    }

    fn error(&self, message: String) {
        (self.on_action)(ChatAction::Error(message));
    }

    fn set_attachment(&self, bytes: Option<Vec<u8>>) {
        let texture = bytes.as_deref().map(preview_texture);
        match (bytes, texture) {
            (Some(bytes), Some(Some(texture))) => {
                self.attachment_preview.set_paintable(Some(&texture));
                *self.attachment.borrow_mut() = Some(bytes);
                self.attachment_bar.set_reveal_child(true);
                self.entry.grab_focus();
            }
            (Some(_), _) => self.error("This is not a picture brabbel can send.".into()),
            (None, _) => {
                *self.attachment.borrow_mut() = None;
                self.attachment_preview.clear();
                self.attachment_bar.set_reveal_child(false);
            }
        }
    }

    fn choose_file(self: &Rc<Self>, button: &gtk::Button) {
        if !self.limits.get().html {
            return;
        }
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Pictures"));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Attach Picture")
            .filters(&filters)
            .modal(true)
            .build();
        let window = button.root().and_downcast::<gtk::Window>();
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(file) = dialog.open_future(window.as_ref()).await {
                this.load_file(file);
            }
        });
    }

    fn load_file(self: &Rc<Self>, file: gio::File) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let size = file
                .query_info_future(
                    gio::FILE_ATTRIBUTE_STANDARD_SIZE,
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await
                .map(|info| info.size())
                .unwrap_or(0);
            if usize::try_from(size).is_ok_and(|s| s > MAX_ATTACHMENT) {
                this.error("The picture is too large.".into());
                return;
            }
            match file.load_bytes_future().await {
                Ok((bytes, _)) => this.set_attachment(Some(bytes.to_vec())),
                Err(err) => this.error(format!("Could not read the file: {}", err.message())),
            }
        });
    }

    /// Attaches a picture from the clipboard. Returns false if it holds none.
    fn paste_picture(self: &Rc<Self>) -> bool {
        if !self.limits.get().html {
            return false;
        }
        let clipboard = self.entry.clipboard();
        if !clipboard
            .formats()
            .contains_type(gdk::Texture::static_type())
        {
            return false;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            match clipboard.read_texture_future().await {
                Ok(Some(texture)) => {
                    this.set_attachment(Some(texture.save_to_png_bytes().to_vec()));
                }
                _ => this.error("The clipboard holds no picture.".into()),
            }
        });
        true
    }
}

/// Message length as the server counts it (UTF-16 code units).
fn html_length(html: &str) -> usize {
    html.encode_utf16().count()
}

/// Decodes a picture the user chose, in any format GTK can read.
fn preview_texture(bytes: &[u8]) -> Option<gdk::Texture> {
    if bytes.len() > MAX_ATTACHMENT {
        return None;
    }
    image::texture(bytes).or_else(|| {
        let texture = gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok()?;
        (texture.width() > 0 && texture.height() > 0).then_some(texture)
    })
}

fn message_row(sender: Option<&str>, html: &str, own: bool) -> gtk::ListBoxRow {
    let row_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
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
    if own {
        sender_label.add_css_class("chat-own");
    }
    header.append(&sender_label);
    header.append(
        &gtk::Label::builder()
            .label(time)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    row_box.append(&header);

    for block in rich_text::render(html) {
        match block {
            Block::Markup(markup) => {
                let label = markup_label(&markup);
                if sender.is_none() {
                    label.add_css_class("chat-system");
                }
                row_box.append(&label);
            }
            Block::Image(bytes) => row_box.append(&picture(&bytes)),
        }
    }

    let outer = gtk::Box::builder()
        .spacing(10)
        .css_classes(["chat-row"])
        .build();
    match sender {
        Some(name) => {
            let avatar = avatar::avatar(name, 32);
            avatar.set_valign(gtk::Align::Start);
            outer.append(&avatar);
        }
        None => outer.append(&gtk::Box::builder().width_request(32).build()),
    }
    outer.append(&row_box);

    gtk::ListBoxRow::builder()
        .child(&outer)
        .activatable(false)
        .focusable(false)
        .build()
}

/// Keeps a scrolled view at its bottom when its content grows or the view
/// shrinks, until the user scrolls up. The returned flag tells whether it
/// does.
fn follow_bottom(adjustment: &gtk::Adjustment) -> Rc<Cell<bool>> {
    let follow = Rc::new(Cell::new(true));
    let bottom = |a: &gtk::Adjustment| a.upper() - a.page_size();
    adjustment.connect_value_changed({
        let follow = follow.clone();
        move |a| follow.set(a.value() >= bottom(a) - 8.0)
    });
    // Emitted while GTK lays out the new size. Scrolling has to wait until
    // that is done, or the view keeps its old position until the next layout.
    adjustment.connect_changed({
        let follow = follow.clone();
        move |a| {
            let (a, follow) = (a.clone(), follow.clone());
            glib::idle_add_local_once(move || {
                if follow.get() {
                    a.set_value(bottom(&a));
                }
            });
        }
    });
    follow
}

/// A wrapping, selectable label for a [`Block::Markup`].
pub(super) fn markup_label(markup: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .build();
    // `mumble://` links open here instead of in whichever app the desktop
    // registered for them (ADR 0017).
    label.connect_activate_link(|label, uri| {
        if !crate::mumble_link::is_mumble_link(uri) {
            return glib::Propagation::Proceed;
        }
        if let Err(err) = label.activate_action(super::OPEN_IN_APP_LINK, Some(&uri.to_variant())) {
            tracing::warn!("cannot open link: {err}");
        }
        glib::Propagation::Stop
    });
    // Pango rejects some markup that is valid HTML, such as unknown
    // colour names; show the text without formatting then.
    if gtk::pango::parse_markup(&rich_text::without_links(markup), '\0').is_ok() {
        label.set_markup(markup);
    } else {
        label.set_text(&crate::html::to_plain_text(markup));
    }
    label
}

/// A thumbnail for a [`Block::Image`]; click to enlarge.
pub(super) fn picture(bytes: &[u8]) -> gtk::Widget {
    picture_of(image::texture(bytes))
}

/// A thumbnail for a decoded picture, or a note if it could not be decoded.
pub(super) fn picture_of(texture: Option<gdk::Texture>) -> gtk::Widget {
    let Some(texture) = texture else {
        return gtk::Label::builder()
            .label("[picture could not be shown]")
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build()
            .upcast();
    };
    let (w, h) = (texture.width() as f64, texture.height() as f64);
    let scale = (THUMBNAIL_WIDTH as f64 / w)
        .min(THUMBNAIL_HEIGHT as f64 / h)
        .min(1.0);
    let (width, height) = ((w * scale).round() as i32, (h * scale).round() as i32);
    let picture = gtk::Picture::builder()
        .paintable(&texture)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .tooltip_text("Click to enlarge")
        .css_classes(["chat-picture"])
        .build();
    picture.set_cursor(gdk::Cursor::from_name("zoom-in", None).as_ref());
    let click = gtk::GestureClick::new();
    click.connect_released(move |gesture, _, _, _| {
        if let Some(widget) = gesture.widget() {
            show_picture(&widget, &texture);
        }
    });
    picture.add_controller(click);
    // A picture's natural size is the full image; clamp it to the thumbnail.
    let tall = adw::Clamp::builder()
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(height)
        .tightening_threshold(height)
        .child(&picture)
        .build();
    adw::Clamp::builder()
        .maximum_size(width)
        .tightening_threshold(width)
        .halign(gtk::Align::Start)
        .child(&tall)
        .build()
        .upcast()
}

fn show_picture(parent: &gtk::Widget, texture: &gdk::Texture) {
    let picture = gtk::Picture::builder()
        .paintable(texture)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .vexpand(true)
        .build();
    let header = adw::HeaderBar::new();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&picture));
    let (w, h) = (texture.width(), texture.height());
    adw::Dialog::builder()
        .title("Picture")
        .child(&view)
        .content_width(w.clamp(200, 800))
        .content_height((h + 46).clamp(150, 600))
        .build()
        .present(Some(parent));
}
