//! Automatic reconnect after a lost connection (ADR 0015).
//!
//! Every wait and every attempt runs in its own app generation. Timers and the
//! network monitor act only while the retry still belongs to the generation
//! they were started in, so a cancel, a new connection or quitting stops them.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use brabbel_session::{Command, SessionError, User};
use gtk::{gio, glib, prelude::*};

use super::chat::Rebind;
use super::{App, Connection, channel_name};
use crate::store::ServerEntry;

const MAX_DELAY_SECS: u64 = 30;
const TICK: Duration = Duration::from_secs(1);
/// A reconnected session that lasts this long starts the delays afresh
/// when it is lost.
const STABLE_SESSION: Duration = Duration::from_secs(30);

/// Delays between reconnect attempts: 1, 2, 4, 8, 16, then 30 s for ever.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    attempt: u32,
}

impl Backoff {
    /// The wait before the next attempt; counts that attempt.
    pub fn next_delay(&mut self) -> Duration {
        let secs = 1u64
            .checked_shl(self.attempt)
            .unwrap_or(u64::MAX)
            .min(MAX_DELAY_SECS);
        self.attempt = self.attempt.saturating_add(1);
        Duration::from_secs(secs)
    }

    /// The number of the attempt the last delay led to (1 for the first).
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

/// The backoff for a connection lost after `connected_for`: the one it was
/// reconnected with if it did not last, so a server that drops clients
/// right after the sync is not hammered every second.
pub fn backoff_after_loss(previous: Option<Backoff>, connected_for: Duration) -> Backoff {
    previous
        .filter(|_| connected_for < STABLE_SESSION)
        .unwrap_or_default()
}

/// The state of an automatic reconnect, from the lost connection until the
/// session is back or the user gives up.
pub struct Retry {
    /// The app generation of the current wait or attempt.
    pub generation: u64,
    pub backoff: Backoff,
    /// The channel the user was in.
    pub channel: Option<u32>,
    pub muted: bool,
    pub deafened: bool,
    pub index: usize,
    pub entry: ServerEntry,
    pub password: Option<String>,
    /// The partners of open private conversations.
    pub peers: Vec<Peer>,
}

impl Retry {
    /// Whether this retry still belongs to the app's current generation.
    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    /// Sets the self-mute to restore, like the mute button: unmuting also
    /// undeafens.
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.deafened &= muted;
    }

    /// Sets the self-deafen to restore, like the deafen button: deafening
    /// mutes, undeafening unmutes.
    pub fn set_deafened(&mut self, deafened: bool) {
        self.muted = deafened;
        self.deafened = deafened;
    }
}

/// Whether a timer or button scheduled in `scheduled` may act on `retry`
/// while the app is in generation `current`.
pub fn may_act(retry: Option<&Retry>, scheduled: u64, current: u64) -> bool {
    scheduled == current && retry.is_some_and(|retry| retry.is_current(current))
}

/// What identifies a private chat partner across a reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerId {
    /// Gone before the connection was lost; the chat said so already.
    Left,
    /// Without a certificate, anyone could take the name.
    NoCertificate {
        name: String,
    },
    Certificate {
        name: String,
        hash: String,
    },
}

/// The partner of a private conversation of the lost connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub session: u32,
    pub id: PeerId,
}

/// The partners of the private conversations with `sessions`, from the
/// users of the lost connection.
pub fn peers(sessions: &[u32], users: &BTreeMap<u32, User>) -> Vec<Peer> {
    sessions
        .iter()
        .map(|&session| Peer {
            session,
            id: match users.get(&session) {
                None => PeerId::Left,
                Some(User {
                    name,
                    hash: Some(hash),
                    ..
                }) => PeerId::Certificate {
                    name: name.clone(),
                    hash: hash.clone(),
                },
                Some(user) => PeerId::NoCertificate {
                    name: user.name.clone(),
                },
            },
        })
        .collect()
}

/// Where each private conversation goes after a reconnect: to the new
/// session of the user with the same certificate. Every other conversation
/// is detached, since its session id or name may belong to someone else now.
pub fn rebind(peers: &[Peer], users: &BTreeMap<u32, User>) -> Vec<(u32, Rebind)> {
    peers
        .iter()
        .map(|peer| {
            let rebind = match &peer.id {
                PeerId::Left => Rebind::Detach(None),
                PeerId::NoCertificate { name } => Rebind::Detach(Some(format!(
                    "{name} has no certificate; open a new chat to write again"
                ))),
                PeerId::Certificate { name, hash } => users
                    .values()
                    .find(|user| user.hash.as_ref() == Some(hash))
                    .map(|user| Rebind::To(user.session))
                    .unwrap_or_else(|| Rebind::Detach(Some(format!("{name} left the server")))),
            };
            (peer.session, rebind)
        })
        .collect()
}

/// Whether a session that ended with `err` should be reconnected.
pub fn should_reconnect(was_connected: bool, user_initiated: bool, err: &SessionError) -> bool {
    was_connected && !user_initiated && err.is_transient()
}

impl App {
    /// Starts the next attempt at once when the network comes back.
    pub(super) fn watch_network(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
            if available && let Some(app) = weak.upgrade() {
                app.reconnect_now();
            }
        });
    }

    /// Whether the connection that ended with `err` is to be reconnected.
    pub(super) fn reconnects_after(&self, conn: &Connection, err: &SessionError) -> bool {
        // An attempt belongs to a session that had been connected.
        let was_connected = conn.own.is_some() || self.retry.borrow().is_some();
        // The user's own disconnect bumps the generation first, so its end
        // never arrives here.
        should_reconnect(was_connected, false, err)
    }

    /// Waits for the next attempt after `conn` was lost or an attempt failed.
    pub(super) fn wait_for_reconnect(self: &Rc<Self>, conn: &Connection) {
        for session in &conn.talking {
            self.session.set_talking(*session, false);
        }
        self.session.set_level(-96.0);
        self.session.set_transmitting(false);

        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let seconds = {
            let mut retry = self.retry.borrow_mut();
            let retry = retry.get_or_insert_with(|| Retry {
                generation,
                backoff: backoff_after_loss(
                    conn.backoff,
                    conn.connected_at.map_or(Duration::ZERO, |at| at.elapsed()),
                ),
                channel: conn.own_channel(),
                muted: conn.muted,
                deafened: conn.deafened,
                index: conn.index,
                entry: conn.entry.clone(),
                password: conn.password.clone(),
                peers: peers(&self.session.chat.private_sessions(), &conn.model.users),
            });
            retry.generation = generation;
            retry.backoff.next_delay().as_secs() as u32
        };
        tracing::info!(seconds, "connection lost, reconnecting");
        self.reconnect_tick(generation, seconds);
    }

    /// Counts the wait of `generation` down and starts the attempt at zero.
    fn reconnect_tick(self: &Rc<Self>, generation: u64, remaining: u32) {
        let attempt = match self.retry.borrow().as_ref() {
            Some(retry) if may_act(Some(retry), generation, self.generation.get()) => {
                retry.backoff.attempt()
            }
            _ => return,
        };
        if remaining == 0 {
            self.reconnect_now();
            return;
        }
        self.session.show_reconnecting(remaining, attempt);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(TICK, move || {
            if let Some(app) = weak.upgrade() {
                app.reconnect_tick(generation, remaining - 1);
            }
        });
    }

    /// Starts the next attempt now, unless there is no wait or an attempt is
    /// already under way.
    pub(super) fn reconnect_now(self: &Rc<Self>) {
        if self.conn.borrow().is_some() {
            return;
        }
        // "Now" and the network monitor act on the wait that is current.
        let current = self.generation.get();
        let (index, entry, password, attempt) = match self.retry.borrow().as_ref() {
            Some(retry) if may_act(Some(retry), current, current) => (
                retry.index,
                retry.entry.clone(),
                retry.password.clone(),
                retry.backoff.attempt(),
            ),
            _ => return,
        };
        tracing::info!(attempt, "reconnecting");
        self.session.show_reconnecting(0, attempt);
        let generation = self.start_session(index, entry, password);
        if let Some(retry) = self.retry.borrow_mut().as_mut() {
            retry.generation = generation;
        }
    }

    /// Brings back the channel, self-mute, self-deafen and the private
    /// conversations of the lost connection.
    pub(super) fn finish_reconnect(&self, retry: Retry) {
        self.session.hide_reconnecting();
        let muted = retry.muted || retry.deafened;
        self.controls.set_muted(muted);
        self.controls.set_deafened(retry.deafened);
        self.session.set_self_state(muted, retry.deafened);
        let (back_in, moves) = {
            let mut conn = self.conn.borrow_mut();
            let Some(conn) = conn.as_mut() else { return };
            conn.backoff = Some(retry.backoff);
            if retry.deafened {
                conn.handle.send(Command::SetSelfDeaf(true));
            } else if retry.muted {
                conn.handle.send(Command::SetSelfMute(true));
            }
            let channel = retry.channel.and_then(|id| conn.model.channels.get(&id));
            if let Some(channel) = channel
                && conn.own_channel() != Some(channel.id)
            {
                conn.handle.send(Command::JoinChannel(channel.id));
            }
            let moves = rebind(&retry.peers, &conn.model.users);
            (channel.map(|c| channel_name(c).to_string()), moves)
        };
        self.session.chat.retarget_private(&moves);
        self.toast(&match back_in {
            Some(name) => format!("Back in {name}"),
            None => "Reconnected".to_string(),
        });
    }

    /// Gives up reconnecting, if brabbel was.
    pub(super) fn end_reconnect(&self) {
        self.retry.borrow_mut().take();
        self.session.hide_reconnecting();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brabbel_session::RejectType;

    #[test]
    fn backoff_sequence() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.attempt(), 0);
        let delays: Vec<u64> = (0..8).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(backoff.attempt(), 8);
    }

    #[test]
    fn backoff_continues_after_short_sessions() {
        let mut used = Backoff::default();
        for _ in 0..3 {
            used.next_delay();
        }
        // The first loss starts at 1 s.
        assert_eq!(backoff_after_loss(None, Duration::ZERO), Backoff::default());
        assert_eq!(
            backoff_after_loss(None, Duration::from_secs(3600)),
            Backoff::default()
        );
        // A reconnect that dropped again soon goes on with 8 s.
        let mut short = backoff_after_loss(Some(used), Duration::from_secs(5));
        assert_eq!(short.attempt(), 3);
        assert_eq!(short.next_delay(), Duration::from_secs(8));
        assert_eq!(
            backoff_after_loss(Some(used), STABLE_SESSION - Duration::from_millis(1)),
            used
        );
        // One that lasted starts afresh.
        assert_eq!(
            backoff_after_loss(Some(used), STABLE_SESSION),
            Backoff::default()
        );
    }

    #[test]
    fn reconnect_only_after_transient_loss() {
        let transient = [
            SessionError::ConnectionLost("reset".into()),
            SessionError::Timeout,
            SessionError::Connect("refused".into()),
            SessionError::Resolve("example.org".into()),
            SessionError::TlsIo("eof".into()),
        ];
        let permanent = [
            SessionError::Rejected {
                kind: RejectType::WrongServerPw,
                reason: "wrong password".into(),
            },
            SessionError::Kicked {
                by: None,
                reason: None,
                ban: false,
            },
            SessionError::Tls("bad certificate".into()),
            SessionError::TlsSetup("no key".into()),
            SessionError::ServerTooOld("1.4.0".into()),
            SessionError::Protocol("garbage".into()),
            SessionError::UntrustedCertificate {
                fingerprint: [1; 32],
                pinned: Some([2; 32]),
            },
        ];
        for err in &transient {
            assert!(should_reconnect(true, false, err), "{err:?}");
            assert!(!should_reconnect(false, false, err), "{err:?}");
            assert!(!should_reconnect(true, true, err), "{err:?}");
            assert!(!should_reconnect(false, true, err), "{err:?}");
        }
        for err in &permanent {
            for was_connected in [false, true] {
                for user_initiated in [false, true] {
                    assert!(
                        !should_reconnect(was_connected, user_initiated, err),
                        "{err:?} {was_connected} {user_initiated}"
                    );
                }
            }
        }
    }

    #[test]
    fn stale_timers_do_not_act() {
        let retry = |generation| Retry {
            generation,
            ..test_retry()
        };
        // Waiting in generation 5, scheduled then.
        assert!(may_act(Some(&retry(5)), 5, 5));
        // Cancelled, disconnected or quit: no retry any more.
        assert!(!may_act(None, 5, 5));
        // A timer of an earlier wait after "Now" started a newer attempt.
        assert!(!may_act(Some(&retry(6)), 5, 6));
        // A retry left behind by a newer connection.
        assert!(!may_act(Some(&retry(5)), 5, 6));
        // A new retry after connecting elsewhere and losing that connection.
        assert!(!may_act(Some(&retry(9)), 5, 9));
        // A retry that is not in the app's generation.
        assert!(!may_act(Some(&retry(4)), 5, 5));
    }

    #[test]
    fn tray_changes_the_state_to_restore_like_the_buttons() {
        let mut retry = test_retry();
        retry.set_deafened(true);
        assert!(retry.muted && retry.deafened);
        // Muting while deafened keeps the deafen.
        retry.set_muted(true);
        assert!(retry.muted && retry.deafened);
        retry.set_muted(false);
        assert!(!retry.muted && !retry.deafened);
        retry.set_muted(true);
        assert!(retry.muted && !retry.deafened);
        retry.set_deafened(false);
        assert!(!retry.muted && !retry.deafened);
    }

    fn test_retry() -> Retry {
        Retry {
            generation: 0,
            backoff: Backoff::default(),
            channel: Some(3),
            muted: true,
            deafened: false,
            index: 0,
            entry: ServerEntry {
                name: "Test".into(),
                host: "localhost".into(),
                port: 64738,
                username: "me".into(),
            },
            password: None,
            peers: Vec::new(),
        }
    }

    #[test]
    fn stale_retry_is_ignored() {
        let retry = Retry {
            generation: 4,
            ..test_retry()
        };
        assert!(!retry.is_current(5));
        assert!(retry.is_current(4));
    }

    fn user(session: u32, name: &str, hash: Option<&str>) -> User {
        User {
            session,
            name: name.into(),
            hash: hash.map(Into::into),
            ..User::default()
        }
    }

    #[test]
    fn private_chats_rebind_only_by_certificate() {
        let before: BTreeMap<u32, User> = [
            user(1, "Bob", None),
            user(2, "Alice", Some("aa")),
            user(3, "Carol", Some("cc")),
        ]
        .into_iter()
        .map(|u| (u.session, u))
        .collect();
        // Session 4 had left before the loss.
        let peers = peers(&[1, 2, 3, 4], &before);
        assert_eq!(
            peers.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
            [
                PeerId::NoCertificate { name: "Bob".into() },
                PeerId::Certificate {
                    name: "Alice".into(),
                    hash: "aa".into()
                },
                PeerId::Certificate {
                    name: "Carol".into(),
                    hash: "cc".into()
                },
                PeerId::Left,
            ]
        );

        // After a server restart the ids went to other people: Bob's name is
        // taken by someone without a certificate, Alice is back under a new
        // name, Carol is gone and session 4 belongs to a stranger.
        let after: BTreeMap<u32, User> = [
            user(4, "Stranger", Some("ss")),
            user(5, "Bob", None),
            user(6, "Alicia", Some("aa")),
            user(3, "Carol", None),
        ]
        .into_iter()
        .map(|u| (u.session, u))
        .collect();
        assert_eq!(
            rebind(&peers, &after),
            [
                (
                    1,
                    Rebind::Detach(Some(
                        "Bob has no certificate; open a new chat to write again".into()
                    ))
                ),
                (2, Rebind::To(6)),
                (3, Rebind::Detach(Some("Carol left the server".into()))),
                (4, Rebind::Detach(None)),
            ]
        );
    }
}
