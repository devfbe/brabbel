//! Identity import, export, restore and registration (ADR 0012).
//!
//! Every flow ends in a callback so the Preferences page can refresh itself.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use brabbel_session::{Command, Identity, IdentityError};
use gtk::{gio, glib};

use super::{App, dialogs, preferences};
use crate::store::{IdentityBackup, IdentitySource, MumbleImportError, mumble_settings_path};

/// Called when a flow is over, whatever its outcome.
pub type Done = Rc<dyn Fn()>;

/// Largest identity file (.p12, .pfx, .pem) that is read.
const MAX_IDENTITY_FILE_BYTES: u64 = 1024 * 1024;
const EXPORT_FILE_NAME: &str = "brabbel-identity.p12";

/// A clear text for a file that could not be turned into an identity.
pub fn import_error_text(error: &IdentityError) -> String {
    match error {
        IdentityError::WrongPassword => "The password is wrong.".to_string(),
        IdentityError::NoKey => {
            "The file contains a certificate but no private key, so it cannot be used as an identity."
                .to_string()
        }
        IdentityError::NoCertificate => "The file contains no certificate.".to_string(),
        IdentityError::KeyMismatch => {
            "The private key does not belong to the certificate.".to_string()
        }
        IdentityError::Pkcs12(detail) => {
            format!("The file is damaged or not an identity file ({detail}).")
        }
        IdentityError::Unsupported(what) => format!("This is not supported yet: {what}."),
        other => other.to_string(),
    }
}

fn mumble_error_text(error: &MumbleImportError) -> String {
    match error {
        MumbleImportError::NotFound | MumbleImportError::NoCertificate => {
            "No Mumble 1.5 certificate found".to_string()
        }
        MumbleImportError::TooLarge => "The file is too large".to_string(),
        MumbleImportError::Invalid(e) => import_error_text(e),
    }
}

/// Runs `parse` off the main thread: a PKCS#12 file sets its own key
/// derivation cost, so parsing can take long.
async fn parse_off_thread<E: Send + 'static>(
    parse: impl FnOnce() -> Result<Identity, E> + Send + 'static,
    crashed: impl FnOnce(IdentityError) -> E,
) -> Result<Identity, E> {
    gio::spawn_blocking(parse).await.unwrap_or_else(|_| {
        Err(crashed(IdentityError::Pkcs12(
            "reading it failed".to_string(),
        )))
    })
}

/// Writes `data` readable by the owner only.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(data)
}

impl App {
    /// Makes `identity` the one used for new connections. While connected,
    /// the user is offered to reconnect with it; a reconnect wait ends.
    pub(super) fn identity_changed(self: &Rc<Self>, identity: Identity) {
        *self.identity.borrow_mut() = Some(identity);
        if self.retry.borrow().is_some() {
            // An automatic attempt with the new identity could be refused
            // for a name registered to the old one.
            self.disconnect();
            self.toast("Identity replaced. Reconnecting stopped; connect again to use it.");
            return;
        }
        if self.conn.borrow().is_none() {
            self.toast("Identity replaced");
            return;
        }
        let toast = adw::Toast::builder()
            .title("Identity replaced. It is used from the next connection on.")
            .button_label("Reconnect Now")
            .timeout(10)
            .use_markup(false)
            .build();
        let weak = Rc::downgrade(self);
        let generation = self.generation.get();
        toast.connect_button_clicked(move |_| {
            let Some(app) = weak.upgrade() else { return };
            if app.generation.get() != generation {
                return;
            }
            let target = app
                .conn
                .borrow()
                .as_ref()
                .map(|c| (c.index, c.password.clone()));
            if let Some((index, password)) = target {
                app.connect(index, password);
            }
        });
        self.toasts.add_toast(toast);
    }

    pub(super) fn open_preferences(self: &Rc<Self>) {
        preferences::show(&self.window, self);
    }

    /// The menu entry to register is offered while connected as an
    /// unregistered user.
    pub(super) fn refresh_register_menu(&self) {
        let available = self
            .conn
            .borrow()
            .as_ref()
            .and_then(|c| c.own_user())
            .is_some_and(|u| u.user_id.is_none());
        self.session.set_register_available(available);
    }

    pub(super) fn confirm_register(self: &Rc<Self>) {
        let generation = self.generation.get();
        let name = {
            let conn = self.conn.borrow();
            match conn.as_ref().and_then(|c| c.own_user()) {
                Some(user) if user.user_id.is_none() => user.name.clone(),
                _ => return,
            }
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Register on This Server?")
            .body(format!(
                "The name “{name}” becomes reserved for your identity on this server. \
                 Nobody else can use it, and you can only sign in with it using this \
                 identity. If you lose the identity, you lose the registration, so \
                 export it first and keep the file safe."
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[
            ("cancel", "Cancel"),
            ("export", "Export…"),
            ("register", "Register"),
        ]);
        dialog.set_response_appearance("register", adw::ResponseAppearance::Suggested);
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let Some(app) = weak.upgrade() else { return };
            match response {
                "register" => {
                    let still_unregistered = app
                        .conn
                        .borrow()
                        .as_ref()
                        .and_then(|c| c.own_user())
                        .is_some_and(|u| u.user_id.is_none());
                    if app.generation.get() == generation && still_unregistered {
                        app.send(Command::Register);
                    }
                }
                "export" => {
                    let again = Rc::downgrade(&app);
                    export(
                        &app,
                        app.window.clone().upcast(),
                        Rc::new(move || {
                            if let Some(app) = again.upgrade() {
                                app.confirm_register();
                            }
                        }),
                    );
                }
                _ => {}
            }
        });
        dialog.present(Some(&self.window));
    }

    /// The server refused the registered name without a password.
    pub(super) fn explain_wrong_user_pw(self: &Rc<Self>, index: usize, username: &str) {
        let (import, password) = (Rc::downgrade(self), Rc::downgrade(self));
        let username_owned = username.to_string();
        dialogs::wrong_user_pw_dialog(
            &self.window,
            username,
            move || {
                if let Some(app) = import.upgrade() {
                    app.open_preferences();
                }
            },
            move || {
                let Some(app) = password.upgrade() else {
                    return;
                };
                let again = Rc::downgrade(&app);
                dialogs::password_dialog(
                    &app.window,
                    &format!("The account “{username_owned}” requires a password."),
                    move |password| {
                        if let Some(app) = again.upgrade() {
                            app.connect(index, Some(password));
                        }
                    },
                );
            },
        );
    }

    /// Toasts the own registration once the server reports the user id.
    pub(super) fn announce_registration(&self, name: &str) {
        self.toast(&format!("Registered as {name}"));
    }
}

/// Asks for confirmation, then installs `identity`.
fn confirm_replace(
    app: &Rc<App>,
    parent: &gtk::Widget,
    heading: &str,
    confirm_label: &str,
    identity: Identity,
    install: impl Fn(&Rc<App>) -> std::io::Result<Option<IdentityBackup>> + 'static,
    done: Done,
) {
    let weak = Rc::downgrade(app);
    let error_parent = parent.clone();
    let shown = identity.clone();
    dialogs::identity_confirm_dialog(parent, heading, confirm_label, &shown, move || {
        let Some(app) = weak.upgrade() else { return };
        match install(&app) {
            Ok(_) => app.identity_changed(identity.clone()),
            Err(e) => {
                tracing::error!("could not install the identity: {e}");
                dialogs::error_dialog(
                    &error_parent,
                    "Could Not Replace the Identity",
                    &format!("Your current identity is unchanged. {e}"),
                );
            }
        }
        done();
    });
}

fn confirm_import(
    app: &Rc<App>,
    parent: &gtk::Widget,
    heading: &str,
    identity: Identity,
    source: IdentitySource,
    done: Done,
) {
    let new = identity.clone();
    confirm_replace(
        app,
        parent,
        heading,
        "Import",
        identity,
        move |app| app.store.replace_identity(&new, source),
        done,
    );
}

pub fn restore(app: &Rc<App>, parent: &gtk::Widget, backup: IdentityBackup, done: Done) {
    let identity = std::fs::read_to_string(&backup.path)
        .map_err(|e| e.to_string())
        .and_then(|pem| Identity::from_pem(&pem).map_err(|e| import_error_text(&e)));
    match identity {
        Ok(identity) => confirm_replace(
            app,
            parent,
            "Restore This Identity?",
            "Restore",
            identity,
            move |app| app.store.restore_identity(&backup),
            done,
        ),
        Err(text) => {
            dialogs::error_dialog(parent, "Could Not Restore the Identity", &text);
            done();
        }
    }
}

pub fn import_from_mumble(app: &Rc<App>, parent: &gtk::Widget, done: Done) {
    // Flatpak hides the official client's files.
    if crate::sandboxed() {
        // The portal grants access to the chosen file only.
        let dialog = gtk::FileDialog::builder()
            .title("Choose the Mumble Settings File")
            .initial_folder(&gio::File::for_path(
                glib::home_dir().join(".config/Mumble/Mumble"),
            ))
            .build();
        let (app, parent) = (app.clone(), parent.clone());
        glib::spawn_future_local(async move {
            match dialog.open_future(Some(&app.window)).await {
                Ok(file) => match file.path() {
                    Some(path) => import_mumble_file(&app, &parent, path, done),
                    None => done(),
                },
                Err(_) => done(),
            }
        });
    } else {
        import_mumble_file(app, parent, mumble_settings_path(), done);
    }
}

fn import_mumble_file(app: &Rc<App>, parent: &gtk::Widget, path: PathBuf, done: Done) {
    let (app, parent) = (app.clone(), parent.clone());
    glib::spawn_future_local(async move {
        let result = parse_off_thread(
            move || crate::store::read_mumble_certificate(&path),
            MumbleImportError::Invalid,
        )
        .await;
        match result {
            Ok(identity) => confirm_import(
                &app,
                &parent,
                "Import Identity from Mumble?",
                identity,
                IdentitySource::Mumble,
                done,
            ),
            Err(e) => {
                dialogs::error_dialog(
                    &parent,
                    "Could Not Import from Mumble",
                    &mumble_error_text(&e),
                );
                done();
            }
        }
    });
}

pub fn import_from_file(app: &Rc<App>, parent: &gtk::Widget, done: Done) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Identity files (.p12, .pfx, .pem)"));
    for suffix in ["p12", "pfx", "pem"] {
        filter.add_suffix(suffix);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("Import Identity")
        .filters(&filters)
        .build();
    let (app, parent) = (app.clone(), parent.clone());
    glib::spawn_future_local(async move {
        let Ok(file) = dialog.open_future(Some(&app.window)).await else {
            return done();
        };
        let read = async {
            let stream = file.read_future(glib::Priority::DEFAULT).await?;
            let buffer = vec![0u8; MAX_IDENTITY_FILE_BYTES as usize + 1];
            let (mut buffer, len, error) = stream
                .read_all_future(buffer, glib::Priority::DEFAULT)
                .await
                .map_err(|(_, e)| e)?;
            if let Some(e) = error {
                return Err(e);
            }
            buffer.truncate(len);
            Ok(buffer)
        };
        let bytes = match read.await {
            Ok(bytes) if bytes.len() as u64 > MAX_IDENTITY_FILE_BYTES => {
                dialogs::error_dialog(
                    &parent,
                    "Could Not Import the File",
                    "The file is too large",
                );
                return done();
            }
            Ok(bytes) => bytes,
            Err(e) => {
                dialogs::error_dialog(&parent, "Could Not Read the File", &e.to_string());
                return done();
            }
        };
        let is_pem = file
            .basename()
            .and_then(|n| n.extension().map(|e| e.to_ascii_lowercase()))
            .is_some_and(|e| e == "pem");
        let result = if is_pem {
            let pem = String::from_utf8_lossy(&bytes).into_owned();
            parse_off_thread(move || Identity::from_pem(&pem), |e| e).await
        } else {
            let der = bytes.clone();
            match parse_off_thread(move || Identity::from_pkcs12(&der, ""), |e| e).await {
                Err(IdentityError::WrongPassword) => match ask_password(&parent, &bytes).await {
                    Some(result) => result,
                    None => return done(),
                },
                other => other,
            }
        };
        match result {
            Ok(identity) => confirm_import(
                &app,
                &parent,
                "Import This Identity?",
                identity,
                IdentitySource::File,
                done,
            ),
            Err(e) => {
                dialogs::error_dialog(&parent, "Could Not Import the File", &import_error_text(&e));
                done();
            }
        }
    });
}

/// Asks for the password of a PKCS#12 file until it fits; `None` when the
/// user cancels.
async fn ask_password(
    parent: &gtk::Widget,
    bytes: &[u8],
) -> Option<Result<Identity, IdentityError>> {
    let mut error: Option<&str> = None;
    loop {
        let entry = adw::PasswordEntryRow::builder()
            .title("Password")
            .activates_default(true)
            .build();
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.append(&entry);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        if let Some(text) = error {
            column.append(
                &gtk::Label::builder()
                    .label(text)
                    .css_classes(["error"])
                    .build(),
            );
        }
        column.append(&list);
        let dialog = adw::AlertDialog::builder()
            .heading("Password Required")
            .body("The file is protected by a password.")
            .extra_child(&column)
            .close_response("cancel")
            .default_response("ok")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Import")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        if dialog.choose_future(Some(parent)).await != "ok" {
            return None;
        }
        let (der, password) = (bytes.to_vec(), entry.text().to_string());
        match parse_off_thread(move || Identity::from_pkcs12(&der, &password), |e| e).await {
            Err(IdentityError::WrongPassword) => error = Some("The password is wrong. Try again."),
            other => return Some(other),
        }
    }
}

/// Asks for an optional password and a file, then writes the identity as
/// PKCS#12 for the official client.
pub fn export(app: &Rc<App>, parent: gtk::Widget, done: Done) {
    let Some(identity) = app.identity.borrow().clone() else {
        app.toast("There is no identity to export");
        return done();
    };
    let app = app.clone();
    glib::spawn_future_local(async move {
        let entry = adw::PasswordEntryRow::builder()
            .title("Password (optional)")
            .activates_default(true)
            .build();
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.append(&entry);
        let dialog = adw::AlertDialog::builder()
            .heading("Export Identity")
            .body(
                "The file contains your private key. Keep it safe: whoever has it can \
                 sign in as you. A password is optional.",
            )
            .extra_child(&list)
            .close_response("cancel")
            .default_response("export")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("export", "Choose File…")]);
        dialog.set_response_appearance("export", adw::ResponseAppearance::Suggested);
        if dialog.choose_future(Some(&parent)).await != "export" {
            return done();
        }
        let bytes = match identity.to_pkcs12(entry.text().as_str()) {
            Ok(bytes) => bytes,
            Err(e) => {
                dialogs::error_dialog(&parent, "Could Not Export", &import_error_text(&e));
                return done();
            }
        };
        let chooser = gtk::FileDialog::builder()
            .title("Export Identity")
            .initial_name(EXPORT_FILE_NAME)
            .build();
        if let Ok(file) = chooser.save_future(Some(&app.window)).await {
            match file.path().map(|path| write_private(&path, &bytes)) {
                Some(Ok(())) => app.toast("Identity exported"),
                Some(Err(e)) => {
                    dialogs::error_dialog(&parent, "Could Not Write the File", &e.to_string())
                }
                None => app.toast("Could not write to this location"),
            }
        }
        done();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_import_error_has_a_clear_text() {
        let texts: Vec<String> = [
            IdentityError::WrongPassword,
            IdentityError::NoKey,
            IdentityError::NoCertificate,
            IdentityError::KeyMismatch,
            IdentityError::Pkcs12("bad".into()),
            IdentityError::Unsupported("encrypted PEM private keys".into()),
        ]
        .iter()
        .map(import_error_text)
        .collect();
        assert!(texts[0].contains("password"));
        assert!(texts[1].contains("no private key"));
        assert!(texts[2].contains("no certificate"));
        assert!(texts[3].contains("does not belong"));
        assert!(texts[4].contains("bad"));
        assert!(texts[5].contains("encrypted PEM"));
        let unique: std::collections::HashSet<_> = texts.iter().collect();
        assert_eq!(unique.len(), texts.len());
    }

    #[test]
    fn exported_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("brabbel-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id.p12");
        std::fs::write(&path, b"old and world readable").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
