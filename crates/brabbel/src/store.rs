//! Persistent configuration under the XDG directories (ADR 0008).
//!
//! - `$XDG_CONFIG_HOME/brabbel/config.toml`: saved servers and audio settings
//! - `$XDG_DATA_HOME/brabbel/identity.pem`: client certificate and key (0600)
//! - `$XDG_DATA_HOME/brabbel/known_servers.toml`: pinned server certificates

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use brabbel_session::{Fingerprint, Identity};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
}

impl ServerEntry {
    pub fn key(&self) -> String {
        format!("{}:{}", self.host.to_lowercase(), self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub threshold_db: f32,
    pub noise_suppression: bool,
    /// Push-to-talk instead of voice activation (ADR 0011).
    pub push_to_talk: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            threshold_db: -50.0,
            noise_suppression: true,
            push_to_talk: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub servers: Vec<ServerEntry>,
    pub audio: AudioSettings,
    pub notifications: NotificationSettings,
    pub tree_filter: TreeFilter,
    /// Per-user settings keyed by certificate hash; defaults are not stored.
    pub user_prefs: BTreeMap<String, UserPrefs>,
}

impl Config {
    // Consumed by the preferences UI in a later task.
    #[allow(dead_code)]
    /// Stores `prefs` for a certificate hash; default prefs remove the entry.
    pub fn set_user_prefs(&mut self, hash: &str, mut prefs: UserPrefs) {
        prefs.volume = prefs.volume.clamp(0.0, 2.0);
        if prefs.is_default() {
            self.user_prefs.remove(hash);
        } else {
            self.user_prefs.insert(hash.to_string(), prefs);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    /// Keep running in the tray when the window is closed.
    pub keep_running: bool,
    pub private_messages: bool,
    pub mentions: bool,
    pub channel_messages: bool,
    pub joins: bool,
    pub only_unfocused: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            keep_running: true,
            private_messages: true,
            mentions: true,
            channel_messages: false,
            joins: false,
            only_unfocused: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TreeFilter {
    #[default]
    All,
    WithPeople,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPrefs {
    pub volume: f32,
    pub muted: bool,
    pub hide_messages: bool,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            hide_messages: false,
        }
    }
}

impl UserPrefs {
    #[allow(dead_code)]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct KnownServersFile {
    /// `host:port` → hex SHA-256 fingerprint.
    #[serde(default)]
    servers: BTreeMap<String, String>,
}

/// Paths of all persistent files.
#[derive(Debug, Clone)]
pub struct Store {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl Store {
    pub fn new(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_dir,
            data_dir,
        }
    }

    pub fn xdg() -> Self {
        Self::new(
            gtk::glib::user_config_dir().join("brabbel"),
            gtk::glib::user_data_dir().join("brabbel"),
        )
    }

    fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    fn known_servers_path(&self) -> PathBuf {
        self.data_dir.join("known_servers.toml")
    }

    fn identity_path(&self) -> PathBuf {
        self.data_dir.join("identity.pem")
    }

    /// Loads the configuration; a missing or broken file yields defaults.
    pub fn load_config(&self) -> Config {
        read_toml(&self.config_path()).unwrap_or_default()
    }

    pub fn save_config(&self, config: &Config) -> std::io::Result<()> {
        write_toml(&self.config_path(), config)
    }

    pub fn pinned_fingerprint(&self, server: &ServerEntry) -> Option<Fingerprint> {
        let known: KnownServersFile = read_toml(&self.known_servers_path())?;
        let hex = known.servers.get(&server.key())?;
        hex::decode(hex).ok()?.try_into().ok()
    }

    pub fn pin_fingerprint(
        &self,
        server: &ServerEntry,
        fingerprint: &Fingerprint,
    ) -> std::io::Result<()> {
        let mut known: KnownServersFile = read_toml(&self.known_servers_path()).unwrap_or_default();
        known.servers.insert(server.key(), hex::encode(fingerprint));
        write_toml(&self.known_servers_path(), &known)
    }

    /// Loads the client identity, generating and saving one on first use.
    pub fn load_or_create_identity(&self) -> Result<Identity, String> {
        let path = self.identity_path();
        if let Ok(pem) = std::fs::read_to_string(&path) {
            if let Some(identity) = split_identity(&pem) {
                return Ok(identity);
            }
            tracing::warn!(
                "{} is not a valid identity, keeping it untouched",
                path.display()
            );
            return Err(format!("{} could not be read", path.display()));
        }
        let identity = Identity::generate("brabbel user").map_err(|e| e.to_string())?;
        let pem = format!("{}{}", identity.cert_pem, identity.key_pem);
        write_atomic(&path, pem.as_bytes(), Some(0o600)).map_err(|e| e.to_string())?;
        Ok(identity)
    }
}

/// Splits a PEM file with a certificate and a private key into an identity.
fn split_identity(pem: &str) -> Option<Identity> {
    let mut cert = String::new();
    let mut key = String::new();
    let mut current: Option<&mut String> = None;
    for line in pem.lines() {
        if line.starts_with("-----BEGIN CERTIFICATE") {
            current = Some(&mut cert);
        } else if line.starts_with("-----BEGIN") && line.contains("PRIVATE KEY") {
            current = Some(&mut key);
        }
        if let Some(buf) = current.as_deref_mut() {
            buf.push_str(line);
            buf.push('\n');
        }
        if line.starts_with("-----END") {
            current = None;
        }
    }
    let identity = Identity {
        cert_pem: cert,
        key_pem: key,
    };
    identity.fingerprint().ok().filter(|f| !f.is_empty())?;
    Some(identity)
}

fn read_toml<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    match toml::from_str(&text) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!("ignoring {}: {err}", path.display());
            None
        }
    }
}

fn write_toml<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let text = toml::to_string_pretty(value).map_err(std::io::Error::other)?;
    write_atomic(path, text.as_bytes(), None)
}

/// Writes through a temporary file so a crash never leaves a truncated file.
fn write_atomic(path: &Path, data: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    if let Some(mode) = mode {
        options.mode(mode);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config"), dir.path().join("data"));
        (dir, store)
    }

    fn entry() -> ServerEntry {
        ServerEntry {
            name: "Test".into(),
            host: "Example.org".into(),
            port: 64738,
            username: "me".into(),
        }
    }

    #[test]
    fn config_roundtrip_and_defaults() {
        let (_dir, store) = store();
        assert_eq!(store.load_config(), Config::default());
        let config = Config {
            servers: vec![entry()],
            audio: AudioSettings {
                threshold_db: -42.0,
                noise_suppression: false,
                push_to_talk: true,
            },
            notifications: NotificationSettings {
                keep_running: false,
                private_messages: false,
                mentions: false,
                channel_messages: true,
                joins: true,
                only_unfocused: false,
            },
            tree_filter: TreeFilter::WithPeople,
            user_prefs: BTreeMap::from([(
                "abc123".to_string(),
                UserPrefs {
                    volume: 1.5,
                    muted: true,
                    hide_messages: true,
                },
            )]),
        };
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config(), config);
    }

    #[test]
    fn configs_from_0_1_0_still_load() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.config_dir).unwrap();
        std::fs::write(
            store.config_path(),
            "[audio]\nthreshold_db = -40.0\nnoise_suppression = false\npush_to_talk = true\n",
        )
        .unwrap();
        let config = store.load_config();
        assert!(config.audio.push_to_talk);
        assert_eq!(config.notifications, NotificationSettings::default());
        assert!(config.notifications.keep_running);
        assert!(!config.notifications.joins);
        assert_eq!(config.tree_filter, TreeFilter::All);
        assert!(config.user_prefs.is_empty());
    }

    #[test]
    fn default_user_prefs_are_not_stored() {
        let mut config = Config::default();
        let loud = UserPrefs {
            volume: 9.0,
            ..UserPrefs::default()
        };
        config.set_user_prefs("h", loud);
        assert_eq!(config.user_prefs["h"].volume, 2.0);
        config.set_user_prefs("h", UserPrefs::default());
        assert!(config.user_prefs.is_empty());
        config.set_user_prefs(
            "h",
            UserPrefs {
                muted: true,
                ..UserPrefs::default()
            },
        );
        assert_eq!(config.user_prefs.len(), 1);
    }

    #[test]
    fn configs_from_before_push_to_talk_still_load() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.config_dir).unwrap();
        std::fs::write(
            store.config_path(),
            "[audio]\nthreshold_db = -40.0\nnoise_suppression = false\n",
        )
        .unwrap();
        let audio = store.load_config().audio;
        assert_eq!(audio.threshold_db, -40.0);
        assert!(!audio.push_to_talk);
    }

    #[test]
    fn broken_config_falls_back_to_defaults() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.config_dir).unwrap();
        std::fs::write(store.config_path(), "servers = 5").unwrap();
        assert_eq!(store.load_config(), Config::default());
    }

    #[test]
    fn fingerprints_are_pinned_per_host_and_port() {
        let (_dir, store) = store();
        assert_eq!(store.pinned_fingerprint(&entry()), None);
        store.pin_fingerprint(&entry(), &[9; 32]).unwrap();
        let mut same = entry();
        same.host = "example.org".into();
        assert_eq!(store.pinned_fingerprint(&same), Some([9; 32]));
        let mut other = entry();
        other.port = 1;
        assert_eq!(store.pinned_fingerprint(&other), None);
    }

    #[test]
    fn identity_is_created_once_with_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let first = store.load_or_create_identity().unwrap();
        let second = store.load_or_create_identity().unwrap();
        assert_eq!(first.fingerprint().unwrap(), second.fingerprint().unwrap());
        let mode = std::fs::metadata(store.identity_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn corrupt_identity_is_not_overwritten() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.data_dir).unwrap();
        std::fs::write(store.identity_path(), "garbage").unwrap();
        assert!(store.load_or_create_identity().is_err());
        assert_eq!(
            std::fs::read_to_string(store.identity_path()).unwrap(),
            "garbage"
        );
    }
}
