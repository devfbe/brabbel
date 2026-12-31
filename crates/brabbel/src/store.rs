//! Persistent configuration under the XDG directories (ADR 0008).
//!
//! - `$XDG_CONFIG_HOME/brabbel/config.toml`: saved servers and audio settings
//! - `$XDG_DATA_HOME/brabbel/identity.pem`: client certificate and key (0600)
//! - `$XDG_DATA_HOME/brabbel/identity.toml`: where the identity came from
//! - `$XDG_DATA_HOME/brabbel/identity-backups/`: replaced identities (0600)
//! - `$XDG_DATA_HOME/brabbel/known_servers.toml`: pinned server certificates

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use brabbel_session::{Fingerprint, Identity, IdentityError};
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
    /// Automatic gain control (ADR 0016) and its amplification limit in dB.
    pub agc: bool,
    pub agc_max_gain_db: f32,
    /// Push-to-talk instead of voice activation (ADR 0011).
    pub push_to_talk: bool,
    /// The chosen devices; `None` is the system default.
    pub input_device: Option<DeviceSetting>,
    pub output_device: Option<DeviceSetting>,
}

/// A chosen audio device: its `node.name`, and its `device.name`, which
/// finds it again when the node is renamed. The label names it while it is
/// not connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSetting {
    pub node: String,
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            threshold_db: -50.0,
            noise_suppression: true,
            agc: true,
            agc_max_gain_db: 20.0,
            push_to_talk: false,
            input_device: None,
            output_device: None,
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
    pub leaves: bool,
    pub only_unfocused: bool,
    /// Play a sound when someone joins or leaves the own channel.
    pub channel_sounds: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            keep_running: true,
            private_messages: true,
            mentions: true,
            channel_messages: false,
            joins: false,
            leaves: false,
            only_unfocused: true,
            channel_sounds: true,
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

const BACKUP_DIR: &str = "identity-backups";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdentitySource {
    #[default]
    Generated,
    Mumble,
    File,
}

/// Where the current identity came from and when it was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdentityMeta {
    pub source: IdentitySource,
    /// Stored as seconds since the Unix epoch.
    #[serde(with = "unix_secs")]
    pub since: SystemTime,
}

impl Default for IdentityMeta {
    fn default() -> Self {
        Self {
            source: IdentitySource::Generated,
            since: UNIX_EPOCH,
        }
    }
}

mod unix_secs {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(time: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        let secs = time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        s.serialize_u64(secs)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        Ok(UNIX_EPOCH + Duration::from_secs(u64::deserialize(d)?))
    }
}

/// A replaced identity kept in `identity-backups/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityBackup {
    pub path: PathBuf,
    pub created: SystemTime,
    pub fingerprint: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MumbleImportError {
    #[error("No Mumble 1.5 certificate found")]
    NotFound,
    #[error("No Mumble 1.5 certificate found")]
    NoCertificate,
    #[error("The file is too large")]
    TooLarge,
    #[error(transparent)]
    Invalid(IdentityError),
}

/// Largest `mumble_settings.json` that is read.
pub const MAX_MUMBLE_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;

/// The official client's (1.5 and newer) settings file.
pub fn mumble_settings_path() -> PathBuf {
    gtk::glib::user_config_dir()
        .join("Mumble")
        .join("Mumble")
        .join("mumble_settings.json")
}

/// Reads the certificate from a `mumble_settings.json`: base64 of a PKCS#12
/// file with an empty password.
pub fn read_mumble_certificate(path: &Path) -> Result<Identity, MumbleImportError> {
    use base64::Engine;
    use std::io::Read;
    let read = std::fs::File::open(path).and_then(|file| {
        let mut bytes = Vec::new();
        file.take(MAX_MUMBLE_SETTINGS_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    let text = match read {
        Ok(bytes) if bytes.len() as u64 > MAX_MUMBLE_SETTINGS_BYTES => {
            return Err(MumbleImportError::TooLarge);
        }
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|e| MumbleImportError::Invalid(IdentityError::Pkcs12(e.to_string())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(MumbleImportError::NotFound);
        }
        Err(e) => {
            return Err(MumbleImportError::Invalid(IdentityError::Pkcs12(
                e.to_string(),
            )));
        }
    };
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| MumbleImportError::Invalid(IdentityError::Pkcs12(e.to_string())))?;
    let encoded = json
        .get("certificate")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or(MumbleImportError::NoCertificate)?;
    let der = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| MumbleImportError::Invalid(IdentityError::Pkcs12(e.to_string())))?;
    Identity::from_pkcs12(&der, "").map_err(MumbleImportError::Invalid)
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

    fn identity_meta_path(&self) -> PathBuf {
        self.data_dir.join("identity.toml")
    }

    fn backup_dir(&self) -> PathBuf {
        self.data_dir.join(BACKUP_DIR)
    }

    /// Source and install date of the current identity; without metadata
    /// it counts as generated at the time `identity.pem` was last written.
    pub fn identity_meta(&self) -> IdentityMeta {
        read_toml(&self.identity_meta_path()).unwrap_or_else(|| IdentityMeta {
            source: IdentitySource::Generated,
            since: std::fs::metadata(self.identity_path())
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH),
        })
    }

    /// Installs `new` as the identity. The current one is copied to
    /// `identity-backups/` first (the result is `None` when there was none).
    /// Nothing is written when the key does not match the certificate.
    pub fn replace_identity(
        &self,
        new: &Identity,
        source: IdentitySource,
    ) -> std::io::Result<Option<IdentityBackup>> {
        new.verify().map_err(std::io::Error::other)?;
        let backup = self.backup_current_identity()?;
        let pem = format!("{}{}", new.cert_pem, new.key_pem).replace("\r\n", "\n");
        if let Err(e) = write_atomic(&self.identity_path(), pem.as_bytes(), Some(0o600)) {
            if let Some(backup) = &backup {
                let _ = std::fs::remove_file(&backup.path);
            }
            return Err(e);
        }
        let meta = IdentityMeta {
            source,
            since: SystemTime::now(),
        };
        if let Err(e) = write_toml(&self.identity_meta_path(), &meta) {
            tracing::warn!("could not write identity metadata: {e}");
        }
        Ok(backup)
    }

    fn backup_current_identity(&self) -> std::io::Result<Option<IdentityBackup>> {
        let current = match std::fs::read(self.identity_path()) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let now = SystemTime::now();
        let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let stamp = gtk::glib::DateTime::from_unix_utc(secs as i64)
            .and_then(|t| t.format("%Y%m%dT%H%M%SZ"))
            .map_err(std::io::Error::other)?;
        let dir = self.backup_dir();
        let mut path = dir.join(format!("{stamp}.pem"));
        for n in 2.. {
            if !path.exists() {
                break;
            }
            path = dir.join(format!("{stamp}-{n}.pem"));
        }
        write_atomic(&path, &current, Some(0o600))?;
        let fingerprint = Identity::from_pem(&String::from_utf8_lossy(&current))
            .ok()
            .and_then(|i| i.fingerprint().ok())
            .unwrap_or_default();
        Ok(Some(IdentityBackup {
            path,
            created: now,
            fingerprint,
        }))
    }

    /// Backups, newest first; files that are not identities are skipped.
    pub fn identity_backups(&self) -> Vec<IdentityBackup> {
        let Ok(entries) = std::fs::read_dir(self.backup_dir()) else {
            return Vec::new();
        };
        let mut backups: Vec<IdentityBackup> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "pem"))
            .filter_map(|e| {
                let path = e.path();
                let identity = Identity::from_pem(&std::fs::read_to_string(&path).ok()?).ok()?;
                Some(IdentityBackup {
                    created: e.metadata().ok()?.modified().ok()?,
                    fingerprint: identity.fingerprint().ok()?,
                    path,
                })
            })
            .collect();
        backups.sort_by(|a, b| b.created.cmp(&a.created).then(b.path.cmp(&a.path)));
        backups
    }

    /// Makes a backup the current identity (backing up the current one).
    pub fn restore_identity(
        &self,
        backup: &IdentityBackup,
    ) -> std::io::Result<Option<IdentityBackup>> {
        let identity = Identity::from_pem(&std::fs::read_to_string(&backup.path)?)
            .map_err(std::io::Error::other)?;
        self.replace_identity(&identity, IdentitySource::File)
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
    Identity::from_pem(pem).ok()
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
    // A stale temp file would keep its old mode.
    let _ = std::fs::remove_file(&tmp);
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
                agc: false,
                agc_max_gain_db: 12.5,
                push_to_talk: true,
                input_device: Some(DeviceSetting {
                    node: "alsa_input.x".into(),
                    device: Some("alsa_card.x".into()),
                    label: Some("Mic".into()),
                }),
                output_device: None,
            },
            notifications: NotificationSettings {
                keep_running: false,
                private_messages: false,
                mentions: false,
                channel_messages: true,
                joins: true,
                leaves: true,
                only_unfocused: false,
                channel_sounds: false,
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
        assert!(!config.notifications.leaves);
        assert!(config.notifications.channel_sounds);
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
    fn old_config_gets_agc_defaults() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.config_dir).unwrap();
        std::fs::write(store.config_path(), "[audio]\nthreshold_db = -40.0\n").unwrap();
        let audio = store.load_config().audio;
        assert!(audio.agc);
        assert_eq!(audio.agc_max_gain_db, 20.0);
    }

    #[test]
    fn agc_settings_round_trip() {
        let (_dir, store) = store();
        let mut config = Config::default();
        config.audio.agc = false;
        config.audio.agc_max_gain_db = 12.5;
        store.save_config(&config).unwrap();
        let audio = store.load_config().audio;
        assert!(!audio.agc);
        assert_eq!(audio.agc_max_gain_db, 12.5);
    }

    #[test]
    fn old_config_has_no_devices() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.config_dir).unwrap();
        std::fs::write(
            store.config_path(),
            "[audio]\nthreshold_db = -40.0\nnoise_suppression = false\npush_to_talk = true\n",
        )
        .unwrap();
        let audio = store.load_config().audio;
        assert_eq!(audio.input_device, None);
        assert_eq!(audio.output_device, None);

        std::fs::write(
            store.config_path(),
            "[audio.input_device]\nnode = \"alsa_input.x\"\ndevice = \"alsa_card.x\"\n",
        )
        .unwrap();
        let input = store.load_config().audio.input_device.unwrap();
        assert_eq!(input.node, "alsa_input.x");
        assert_eq!(input.device.as_deref(), Some("alsa_card.x"));
        assert_eq!(input.label, None);
    }

    #[test]
    fn device_setting_round_trip() {
        let (_dir, store) = store();
        let mut config = Config::default();
        config.audio.input_device = Some(DeviceSetting {
            node: "alsa_input.usb-mic".into(),
            device: Some("alsa_card.usb-mic".into()),
            label: Some("USB Microphone".into()),
        });
        config.audio.output_device = Some(DeviceSetting {
            node: "bluez_output.AA.1".into(),
            device: None,
            label: None,
        });
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config(), config);
        config.audio.output_device = None;
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().audio.output_device, None);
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

    #[test]
    fn identity_written_by_0_1_0_loads() {
        const PEM: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../brabbel-session/tests/fixtures/identity-0.1.0.pem"
        ));
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.data_dir).unwrap();
        std::fs::write(store.identity_path(), PEM).unwrap();
        let identity = store.load_or_create_identity().unwrap();
        assert_eq!(
            identity.fingerprint().unwrap(),
            "c6c68155d392330714a8e3ad412a049b01c53e05bb3ca7ef4838b793503d9e6b"
        );
        assert_eq!(std::fs::read_to_string(store.identity_path()).unwrap(), PEM);
    }

    const LEGACY_P12: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../brabbel-session/tests/fixtures/legacy-empty-password.p12"
    ));

    fn fixture_identity() -> Identity {
        Identity::from_pkcs12(LEGACY_P12, "").unwrap()
    }

    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn replacing_keeps_a_private_backup() {
        let (_dir, store) = store();
        let a = store.load_or_create_identity().unwrap();
        let b = fixture_identity();
        let backup = store
            .replace_identity(&b, IdentitySource::File)
            .unwrap()
            .unwrap();
        let current = store.load_or_create_identity().unwrap();
        assert_eq!(current.fingerprint().unwrap(), b.fingerprint().unwrap());
        let backups = store.identity_backups();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].fingerprint, a.fingerprint().unwrap());
        assert_eq!(backups[0].path, backup.path);
        assert_eq!(mode(&backups[0].path), 0o600);
        assert_eq!(mode(&store.identity_path()), 0o600);
        assert_eq!(store.identity_meta().source, IdentitySource::File);
        let written = std::fs::read_to_string(store.identity_path()).unwrap();
        assert!(!written.contains('\r'));
    }

    #[test]
    fn restore_swaps_back_and_backs_up_the_current_one() {
        let (_dir, store) = store();
        let a = store.load_or_create_identity().unwrap();
        let b = fixture_identity();
        store.replace_identity(&b, IdentitySource::Mumble).unwrap();
        let backup = store.identity_backups().remove(0);
        store.restore_identity(&backup).unwrap();
        let current = store.load_or_create_identity().unwrap();
        assert_eq!(current.fingerprint().unwrap(), a.fingerprint().unwrap());
        let fingerprints: Vec<_> = store
            .identity_backups()
            .into_iter()
            .map(|b| b.fingerprint)
            .collect();
        assert!(fingerprints.contains(&b.fingerprint().unwrap()));
    }

    #[test]
    fn failed_write_leaves_identity_untouched() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let a = store.load_or_create_identity().unwrap();
        std::fs::create_dir_all(store.data_dir.join(BACKUP_DIR)).unwrap();
        let readonly = std::fs::Permissions::from_mode(0o500);
        std::fs::set_permissions(&store.data_dir, readonly).unwrap();
        let result = store.replace_identity(&fixture_identity(), IdentitySource::File);
        std::fs::set_permissions(&store.data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
        assert!(store.identity_backups().is_empty());
        let current = store.load_or_create_identity().unwrap();
        assert_eq!(current.fingerprint().unwrap(), a.fingerprint().unwrap());
    }

    #[test]
    fn mismatched_key_is_refused() {
        let (_dir, store) = store();
        let a = store.load_or_create_identity().unwrap();
        let before = std::fs::read_to_string(store.identity_path()).unwrap();
        let mixed = Identity {
            cert_pem: fixture_identity().cert_pem,
            key_pem: a.key_pem.clone(),
        };
        assert!(
            store
                .replace_identity(&mixed, IdentitySource::File)
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(store.identity_path()).unwrap(),
            before
        );
        assert!(store.identity_backups().is_empty());
        assert!(!store.data_dir.join(BACKUP_DIR).exists());
    }

    #[test]
    fn mumble_settings_certificate_is_read() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mumble_settings.json");
        assert!(matches!(
            read_mumble_certificate(&path),
            Err(MumbleImportError::NotFound)
        ));
        let b64 = base64::engine::general_purpose::STANDARD.encode(LEGACY_P12);
        std::fs::write(
            &path,
            format!(r#"{{"certificate": "{b64}", "audio": {{}}}}"#),
        )
        .unwrap();
        let id = read_mumble_certificate(&path).unwrap();
        assert_eq!(
            id.fingerprint().unwrap(),
            fixture_identity().fingerprint().unwrap()
        );
        std::fs::write(&path, "{}").unwrap();
        assert!(matches!(
            read_mumble_certificate(&path),
            Err(MumbleImportError::NoCertificate)
        ));
        std::fs::write(&path, r#"{"certificate": "!!"}"#).unwrap();
        assert!(matches!(
            read_mumble_certificate(&path),
            Err(MumbleImportError::Invalid(_))
        ));
    }

    #[test]
    fn oversized_mumble_settings_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mumble_settings.json");
        let filler = vec![0xff_u8; MAX_MUMBLE_SETTINGS_BYTES as usize + 1];
        std::fs::write(&path, filler).unwrap();
        assert!(matches!(
            read_mumble_certificate(&path),
            Err(MumbleImportError::TooLarge)
        ));
    }

    #[test]
    fn failing_meta_write_does_not_fail_the_replacement() {
        let (_dir, store) = store();
        store.load_or_create_identity().unwrap();
        std::fs::create_dir(store.identity_meta_path()).unwrap();
        let b = fixture_identity();
        assert!(store.replace_identity(&b, IdentitySource::File).is_ok());
        let current = store.load_or_create_identity().unwrap();
        assert_eq!(current.fingerprint().unwrap(), b.fingerprint().unwrap());
    }

    #[test]
    fn stale_temp_file_does_not_loosen_the_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.data_dir).unwrap();
        let tmp = store.identity_path().with_extension("tmp");
        std::fs::write(&tmp, "old").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&store.identity_path(), b"new", Some(0o600)).unwrap();
        assert_eq!(mode(&store.identity_path()), 0o600);
    }
}
