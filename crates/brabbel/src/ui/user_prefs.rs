//! Per-user settings: persistent by certificate hash, per session otherwise.

use std::collections::{BTreeMap, HashMap};

use brabbel_session::User;

use crate::store::UserPrefs;

pub struct UserPrefsBook {
    saved: BTreeMap<String, UserPrefs>,
    /// Users without a certificate, by session id.
    session_only: HashMap<u32, UserPrefs>,
}

impl UserPrefsBook {
    pub fn new(saved: &BTreeMap<String, UserPrefs>) -> Self {
        Self {
            saved: saved.clone(),
            session_only: HashMap::new(),
        }
    }

    pub fn get(&self, user: &User) -> UserPrefs {
        match &user.hash {
            Some(hash) => self.saved.get(hash).cloned(),
            None => self.session_only.get(&user.session).cloned(),
        }
        .unwrap_or_default()
    }

    /// Stores the prefs of `user`. Returns the entry to persist, which is
    /// `None` for users without a certificate.
    pub fn set(&mut self, user: &User, prefs: UserPrefs) -> Option<(String, UserPrefs)> {
        let Some(hash) = &user.hash else {
            self.session_only.insert(user.session, prefs);
            return None;
        };
        if prefs.is_default() {
            self.saved.remove(hash);
        } else {
            self.saved.insert(hash.clone(), prefs.clone());
        }
        Some((hash.clone(), prefs))
    }

    /// Forgets the session-only settings of a session id, which the server
    /// may hand to another user later.
    pub fn forget_session(&mut self, session: u32) {
        self.session_only.remove(&session);
    }

    /// Forgets the settings of users without a certificate.
    pub fn clear_session(&mut self) {
        self.session_only.clear();
    }
}

/// The playback gain for `prefs`: local mute wins over the volume.
pub fn effective_gain(prefs: &UserPrefs) -> f32 {
    if prefs.muted { 0.0 } else { prefs.volume }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(session: u32, name: &str, hash: Option<&str>) -> User {
        User {
            session,
            name: name.into(),
            user_id: None,
            channel_id: 0,
            mute: false,
            deaf: false,
            suppress: false,
            self_mute: false,
            self_deaf: false,
            priority_speaker: false,
            recording: false,
            comment: String::new(),
            comment_hash: None,
            hash: hash.map(str::to_owned),
        }
    }

    fn muted() -> UserPrefs {
        UserPrefs {
            muted: true,
            ..UserPrefs::default()
        }
    }

    #[test]
    fn prefs_follow_the_certificate_not_the_name() {
        let mut book = UserPrefsBook::new(&BTreeMap::new());
        let persisted = book.set(&user(1, "bob", Some("aaa")), muted());
        assert_eq!(persisted, Some(("aaa".to_string(), muted())));
        assert_eq!(book.get(&user(1, "bob", Some("aaa"))), muted());
        assert_eq!(book.get(&user(2, "bob", Some("bbb"))), UserPrefs::default());
    }

    #[test]
    fn users_without_hash_get_session_only_prefs() {
        let mut book = UserPrefsBook::new(&BTreeMap::new());
        assert_eq!(book.set(&user(1, "bob", None), muted()), None);
        assert_eq!(book.get(&user(1, "bob", None)), muted());
        assert_eq!(book.get(&user(2, "bob", None)), UserPrefs::default());
        book.clear_session();
        assert_eq!(book.get(&user(1, "bob", None)), UserPrefs::default());
    }

    #[test]
    fn forgotten_session_does_not_leak_to_a_reused_id() {
        let mut book = UserPrefsBook::new(&BTreeMap::new());
        book.set(&user(5, "bob", None), muted());
        book.forget_session(5);
        assert_eq!(book.get(&user(5, "eve", None)), UserPrefs::default());
    }

    #[test]
    fn renamed_user_keeps_prefs() {
        let saved = BTreeMap::from([("aaa".to_string(), muted())]);
        let book = UserPrefsBook::new(&saved);
        assert_eq!(book.get(&user(7, "robert", Some("aaa"))), muted());
    }

    #[test]
    fn default_prefs_are_forgotten_and_mute_beats_volume() {
        let mut book = UserPrefsBook::new(&BTreeMap::new());
        let bob = user(1, "bob", Some("aaa"));
        book.set(&bob, muted());
        let persisted = book.set(&bob, UserPrefs::default());
        assert_eq!(persisted, Some(("aaa".to_string(), UserPrefs::default())));
        assert_eq!(book.get(&bob), UserPrefs::default());
        let quiet = UserPrefs {
            volume: 0.6,
            muted: true,
            hide_messages: false,
        };
        assert_eq!(effective_gain(&quiet), 0.0);
        assert_eq!(
            effective_gain(&UserPrefs {
                muted: false,
                ..quiet
            }),
            0.6
        );
    }
}
