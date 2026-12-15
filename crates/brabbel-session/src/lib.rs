//! The network side of brabbel: one Mumble server connection (ADR 0006).
//!
//! [`start`] spawns the session on a tokio runtime and returns channels:
//! commands go in through [`SessionHandle`], state changes come out as
//! [`Event`]s, and voice packets flow separately so they never queue behind
//! UI traffic.

mod connection;
mod error;
mod identity;
mod model;
mod tls;

use bytes::Bytes;
use tokio::sync::mpsc;

pub use brabbel_protocol::tcp::reject::RejectType;
pub use error::SessionError;
pub use identity::{Identity, IdentityError, KeyType};
pub use model::{Channel, ServerModel, TreeEntry, User};
pub use tls::{Fingerprint, fingerprint};

/// Everything needed to connect to one server.
#[derive(Debug, Clone)]
pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    pub tokens: Vec<String>,
    pub identity: Option<Identity>,
    /// Fingerprint the user accepted earlier for this server, if any.
    pub pinned_fingerprint: Option<Fingerprint>,
    /// Sent to the server as the client release name.
    pub client_name: String,
}

impl ConnectConfig {
    pub fn new(host: impl Into<String>, port: u16, username: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port,
            username: username.into(),
            password: None,
            tokens: Vec::new(),
            identity: None,
            pinned_fingerprint: None,
            client_name: format!("brabbel {}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Where a text message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextTarget {
    Channel(u32),
    /// A private message to the user with this session ID.
    User(u32),
}

/// Requests from the UI to the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    JoinChannel(u32),
    /// Sends a message, which may contain HTML (see [`text_to_html`]).
    SendText {
        target: TextTarget,
        html: String,
    },
    SetSelfMute(bool),
    /// Deafening also mutes, like upstream.
    SetSelfDeaf(bool),
    /// Asks the server for the full descriptions and comments it withheld.
    RequestBlob {
        channels: Vec<u32>,
        users: Vec<u32>,
    },
    /// Registers the own certificate on the server.
    Register,
    Disconnect,
}

/// One encoded Opus packet captured locally.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingAudio {
    /// Index of the first 10 ms frame in this packet.
    pub frame_number: u64,
    pub opus: Bytes,
    /// Marks the last packet of a transmission.
    pub terminator: bool,
    /// [`brabbel_protocol::TARGET_NORMAL`] or [`brabbel_protocol::TARGET_SERVER_LOOPBACK`].
    pub target: u32,
}

/// One Opus packet received from another user.
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingAudio {
    pub session: u32,
    pub frame_number: u64,
    pub opus: Bytes,
    pub terminator: bool,
    /// Linear gain the server asks for; 1.0 when unset.
    pub volume: f32,
}

/// State changes reported by the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The initial server state has been received.
    Connected {
        own_session: u32,
        welcome_text: String,
        max_bandwidth: Option<u32>,
        server_version: String,
    },
    ChannelUpdated(Channel),
    ChannelRemoved(u32),
    UserUpdated(User),
    UserRemoved {
        session: u32,
        reason: Option<String>,
    },
    TextMessage {
        actor: Option<u32>,
        channels: Vec<u32>,
        /// Sent to this user directly rather than to a channel.
        direct: bool,
        /// May contain HTML.
        message: String,
    },
    PermissionDenied(String),
    ServerConfig {
        /// Maximum length of a message without images, in bytes.
        max_message_length: Option<u32>,
        /// Maximum length of a message with images, in bytes.
        image_message_length: Option<u32>,
        allow_html: bool,
    },
    /// Whether voice currently travels over UDP (true) or the TCP tunnel.
    Transport {
        udp: bool,
    },
    /// Smoothed round-trip times in milliseconds.
    Latency {
        tcp_ms: Option<f32>,
        udp_ms: Option<f32>,
    },
    /// The last event of a session. `Ok` after [`Command::Disconnect`].
    Disconnected(Result<(), SessionError>),
}

/// The sending side of a running session. Cheap to clone.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    commands: mpsc::UnboundedSender<Command>,
    audio: mpsc::Sender<OutgoingAudio>,
}

impl SessionHandle {
    pub fn send(&self, command: Command) {
        // A closed channel means the session already ended and reported it.
        let _ = self.commands.send(command);
    }

    /// Queues captured audio without blocking; drops it if the session is
    /// backed up, which is preferable to stalling the audio thread.
    pub fn send_audio(&self, audio: OutgoingAudio) {
        let _ = self.audio.try_send(audio);
    }
}

/// The channels of a session started with [`start`].
#[derive(Debug)]
pub struct Session {
    pub handle: SessionHandle,
    pub events: mpsc::UnboundedReceiver<Event>,
    pub audio: crossbeam_channel::Receiver<IncomingAudio>,
}

/// Packets buffered towards the audio thread (about two seconds of 20 ms packets
/// from a handful of speakers).
const INCOMING_AUDIO_CAPACITY: usize = 512;
const OUTGOING_AUDIO_CAPACITY: usize = 64;

/// Starts a session on the given runtime.
pub fn start(config: ConnectConfig, runtime: &tokio::runtime::Handle) -> Session {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (audio_out_tx, audio_out_rx) = mpsc::channel(OUTGOING_AUDIO_CAPACITY);
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (audio_in_tx, audio_in_rx) = crossbeam_channel::bounded(INCOMING_AUDIO_CAPACITY);

    runtime.spawn(async move {
        let result = connection::run(
            config,
            command_rx,
            audio_out_rx,
            event_tx.clone(),
            audio_in_tx,
        )
        .await;
        if let Err(err) = &result {
            tracing::warn!("session ended: {err}");
        }
        let _ = event_tx.send(Event::Disconnected(result));
    });

    Session {
        handle: SessionHandle {
            commands: command_tx,
            audio: audio_out_tx,
        },
        events: event_rx,
        audio: audio_in_rx,
    }
}

/// Escapes plain text for Mumble's HTML text messages.
pub fn text_to_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br/>"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_escaped() {
        assert_eq!(
            super::text_to_html("a<b>&\"c\"\nd"),
            "a&lt;b&gt;&amp;&quot;c&quot;<br/>d"
        );
    }
}
