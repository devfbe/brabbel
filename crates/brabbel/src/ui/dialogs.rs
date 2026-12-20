//! Dialogs: add/edit server, trust certificate, password, about.

use adw::prelude::*;
use brabbel_session::{Fingerprint, Identity};

use super::identicon;

use crate::store::ServerEntry;

const DEFAULT_PORT: u16 = 64738;

/// Shows the add/edit server dialog and calls `on_save` with the result.
pub fn server_dialog(
    parent: &impl IsA<gtk::Widget>,
    existing: Option<&ServerEntry>,
    on_save: impl Fn(ServerEntry) + 'static,
) {
    let (title, save_label) = if existing.is_some() {
        ("Edit Server", "Save")
    } else {
        ("Add Server", "Add")
    };
    server_form(parent, title, save_label, existing, on_save);
}

/// Shows the add server dialog filled in from a `mumble://` link to a server
/// that is not saved yet; saving it connects (ADR 0017).
pub fn server_dialog_for_link(
    parent: &impl IsA<gtk::Widget>,
    entry: &ServerEntry,
    on_save: impl Fn(ServerEntry) + 'static,
) {
    server_form(
        parent,
        "Add Server",
        "Add and Connect",
        Some(entry),
        on_save,
    );
}

fn server_form(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    save_label: &str,
    existing: Option<&ServerEntry>,
    on_save: impl Fn(ServerEntry) + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(420)
        .build();

    let name = adw::EntryRow::builder().title("Name").build();
    let host = adw::EntryRow::builder().title("Address").build();
    let port = adw::SpinRow::with_range(1.0, 65535.0, 1.0);
    port.set_title("Port");
    port.set_value(f64::from(DEFAULT_PORT));
    let username = adw::EntryRow::builder().title("Username").build();
    if let Some(entry) = existing {
        name.set_text(&entry.name);
        host.set_text(&entry.host);
        port.set_value(f64::from(entry.port));
        username.set_text(&entry.username);
    } else {
        username.set_text(&gtk::glib::user_name().to_string_lossy());
    }

    let group = adw::PreferencesGroup::new();
    group.add(&name);
    group.add(&host);
    group.add(&port);
    group.add(&username);
    let page = adw::PreferencesPage::new();
    page.add(&group);

    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::builder()
        .label(save_label)
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&save));

    let validate = {
        let (host, username, save) = (host.clone(), username.clone(), save.clone());
        move || {
            save.set_sensitive(!host.text().trim().is_empty() && !username.text().trim().is_empty())
        }
    };
    validate();
    host.connect_changed({
        let validate = validate.clone();
        move |_| validate()
    });
    username.connect_changed(move |_| validate());

    cancel.connect_clicked({
        let dialog = dialog.clone();
        move |_| {
            dialog.close();
        }
    });
    save.connect_clicked({
        let dialog = dialog.clone();
        move |_| {
            let host_text = host.text().trim().to_string();
            let name_text = name.text().trim().to_string();
            on_save(ServerEntry {
                name: if name_text.is_empty() {
                    host_text.clone()
                } else {
                    name_text
                },
                host: host_text,
                port: port.value() as u16,
                username: username.text().trim().to_string(),
            });
            dialog.close();
        }
    });
    dialog.present(Some(parent));
}

/// Formats a fingerprint as colon-separated hex pairs in lines of 8 bytes.
pub fn format_fingerprint(fingerprint: &Fingerprint) -> String {
    fingerprint
        .chunks(8)
        .map(|line| {
            line.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Asks whether to trust a server certificate.
pub fn trust_dialog(
    parent: &impl IsA<gtk::Widget>,
    server: &ServerEntry,
    fingerprint: &Fingerprint,
    changed: bool,
    on_trust: impl Fn() + 'static,
) {
    let (heading, body) = if changed {
        (
            "Server Certificate Changed",
            format!(
                "The certificate of {} is different from the one you trusted before. \
                 This can mean the server was reinstalled — or that someone is \
                 intercepting the connection. Only continue if you know why it changed.",
                server.host
            ),
        )
    } else {
        (
            "Trust This Server?",
            format!(
                "{} uses a certificate that is not signed by a known authority. \
                 This is normal for most Mumble servers. Compare the fingerprint \
                 with the one the server admin gave you.",
                server.host
            ),
        )
    };
    let fingerprint_label = gtk::Label::builder()
        .label(format_fingerprint(fingerprint))
        .selectable(true)
        .css_classes(["fingerprint", "dim-label"])
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(&fingerprint_label)
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("trust", "Trust and Connect")]);
    dialog.set_response_appearance(
        "trust",
        if changed {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dialog.connect_response(None, move |_, response| {
        if response == "trust" {
            on_trust();
        }
    });
    dialog.present(Some(parent));
}

/// Asks for a password after the server rejected the connection.
pub fn password_dialog(
    parent: &impl IsA<gtk::Widget>,
    message: &str,
    on_password: impl Fn(String) + 'static,
) {
    let entry = adw::PasswordEntryRow::builder()
        .title("Password")
        .activates_default(true)
        .build();
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.append(&entry);
    let dialog = adw::AlertDialog::builder()
        .heading("Password Required")
        .body(message)
        .extra_child(&list)
        .close_response("cancel")
        .default_response("connect")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
    dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, move |_, response| {
        if response == "connect" {
            on_password(entry.text().to_string());
        }
    });
    dialog.present(Some(parent));
}

/// Reports a failed action.
pub fn error_dialog(parent: &impl IsA<gtk::Widget>, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .close_response("ok")
        .default_response("ok")
        .build();
    dialog.add_response("ok", "OK");
    dialog.present(Some(parent));
}

/// The identicon, common name and fingerprint of an identity.
pub fn identity_summary(identity: &Identity) -> gtk::Widget {
    let fingerprint = identity.fingerprint().unwrap_or_default();
    let name = identity
        .details()
        .ok()
        .and_then(|d| d.common_name)
        .unwrap_or_else(|| "Unnamed".to_string());
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .valign(gtk::Align::Center)
        .build();
    text.append(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    text.append(
        &gtk::Label::builder()
            .label(identicon::group_fingerprint(&fingerprint))
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(24)
            .selectable(false)
            .css_classes(["fingerprint", "dim-label", "caption"])
            .build(),
    );
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    row.append(&identicon::widget(&fingerprint, 56));
    row.append(&text);
    row.upcast()
}

/// Asks whether `identity` should replace the current one.
pub fn identity_confirm_dialog(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    confirm_label: &str,
    identity: &Identity,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(
            "This replaces brabbel’s current identity. It is kept as a backup \
             and can be restored in Preferences. Servers that know you by the \
             current identity will not recognise you with the new one.",
        )
        .extra_child(&identity_summary(identity))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("confirm", confirm_label)]);
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.connect_response(None, move |_, response| {
        if response == "confirm" {
            on_confirm();
        }
    });
    dialog.present(Some(parent));
}

/// Explains that a registered name needs its certificate (or a password).
pub fn wrong_user_pw_dialog(
    parent: &impl IsA<gtk::Widget>,
    username: &str,
    on_import: impl Fn() + 'static,
    on_password: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading("Name Is Registered")
        .body(format!(
            "The name “{username}” is registered on this server with a different \
             certificate, for example the one of the official Mumble client. \
             Import that identity to sign in as this user, or enter a password \
             if the account has one."
        ))
        .close_response("cancel")
        .default_response("import")
        .build();
    dialog.add_responses(&[
        ("cancel", "Cancel"),
        ("password", "Enter Password…"),
        ("import", "Import Identity…"),
    ]);
    dialog.set_response_appearance("import", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, move |_, response| match response {
        "import" => on_import(),
        "password" => on_password(),
        _ => {}
    });
    dialog.present(Some(parent));
}

pub fn about_dialog(parent: &impl IsA<gtk::Widget>) {
    adw::AboutDialog::builder()
        .application_name("brabbel")
        .application_icon("io.github.devfbe.Brabbel")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A Mumble client for the Linux desktop")
        .developer_name("The brabbel contributors")
        .license_type(gtk::License::MitX11)
        .website("https://github.com/devfbe/brabbel")
        .issue_url("https://github.com/devfbe/brabbel/issues")
        .build()
        .present(Some(parent));
}

#[cfg(test)]
mod tests {
    #[test]
    fn fingerprint_formatting() {
        let mut fp = [0u8; 32];
        fp[0] = 0xab;
        fp[31] = 0x01;
        let text = super::format_fingerprint(&fp);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("AB:00"));
        assert!(lines[3].ends_with(":01"));
    }
}
