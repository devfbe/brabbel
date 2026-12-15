//! The start page: saved servers.

use adw::prelude::*;

use crate::store::ServerEntry;

/// What the user wants to do with a saved server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAction {
    Connect(usize),
    Edit(usize),
    Remove(usize),
}

pub struct ServerListPage {
    pub page: adw::NavigationPage,
    pub add_button: gtk::Button,
    stack: gtk::Stack,
    list: gtk::ListBox,
    rows: Vec<adw::ActionRow>,
    spinner: adw::Spinner,
}

impl ServerListPage {
    pub fn new() -> Self {
        let add_button = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Add Server")
            .build();
        let menu = gtk::gio::Menu::new();
        menu.append(Some("Preferences"), Some("win.preferences"));
        menu.append(Some("About brabbel"), Some("win.about"));
        menu.append(Some("Quit"), Some("app.quit"));
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main Menu")
            .menu_model(&menu)
            .primary(true)
            .build();
        let header = adw::HeaderBar::new();
        header.pack_start(&add_button);
        header.pack_end(&menu_button);

        let empty_add = gtk::Button::builder()
            .label("Add Server")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .action_name("win.add-server")
            .build();
        let empty = adw::StatusPage::builder()
            .icon_name("network-server-symbolic")
            .title("No Servers")
            .description("Add a Mumble server to start talking")
            .child(&empty_add)
            .build();

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .valign(gtk::Align::Start)
            .build();
        let title = gtk::Label::builder()
            .label("Servers")
            .xalign(0.0)
            .css_classes(["title-2"])
            .margin_bottom(12)
            .build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&title);
        column.append(&list);
        let clamp = adw::Clamp::builder()
            .maximum_size(560)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .child(&column)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();

        let stack = gtk::Stack::new();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&scrolled, Some("list"));

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&stack));
        let page = adw::NavigationPage::builder()
            .title("brabbel")
            .tag("servers")
            .child(&view)
            .build();

        Self {
            page,
            add_button,
            stack,
            list,
            rows: Vec::new(),
            spinner: adw::Spinner::new(),
        }
    }

    /// Rebuilds the list from the saved servers.
    pub fn set_servers(
        &mut self,
        servers: &[ServerEntry],
        on_action: impl Fn(ServerAction) + Clone + 'static,
    ) {
        self.list.remove_all();
        self.rows.clear();
        self.stack
            .set_visible_child_name(if servers.is_empty() { "empty" } else { "list" });

        for (index, server) in servers.iter().enumerate() {
            let row = adw::ActionRow::builder()
                .title(gtk::glib::markup_escape_text(&server.name))
                .subtitle(gtk::glib::markup_escape_text(&format!(
                    "{}@{}:{}",
                    server.username, server.host, server.port
                )))
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("network-server-symbolic"));

            let edit = gtk::Button::builder()
                .icon_name("document-edit-symbolic")
                .tooltip_text("Edit")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            row.add_suffix(&edit);
            row.add_suffix(&remove);
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));

            let action = on_action.clone();
            row.connect_activated(move |_| action(ServerAction::Connect(index)));
            let action = on_action.clone();
            edit.connect_clicked(move |_| action(ServerAction::Edit(index)));
            let action = on_action.clone();
            remove.connect_clicked(move |_| action(ServerAction::Remove(index)));

            self.list.append(&row);
            self.rows.push(row);
        }
    }

    /// Shows a spinner on the server being connected to, or clears it.
    pub fn set_connecting(&self, index: Option<usize>) {
        if let Some(parent) = self.spinner.parent()
            && let Some(row) = parent.ancestor(adw::ActionRow::static_type())
            && let Ok(row) = row.downcast::<adw::ActionRow>()
        {
            row.remove(&self.spinner);
        }
        for row in &self.rows {
            row.set_sensitive(index.is_none());
        }
        if let Some(row) = index.and_then(|i| self.rows.get(i)) {
            row.add_suffix(&self.spinner);
            row.set_sensitive(true);
            row.set_activatable(false);
        } else {
            for row in &self.rows {
                row.set_activatable(true);
            }
        }
    }
}
