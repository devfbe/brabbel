//! The session task: owns the TLS stream, the UDP socket and the crypt state.
//! Everything runs in one task, so no state is shared or locked.

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use brabbel_crypto::CryptState;
use brabbel_protocol::tcp::permission_denied::DenyType;
use brabbel_protocol::{TcpCodec, TcpMessage, UdpPacket, tcp, udp, version};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_util::codec::Framed;

use crate::error::SessionError;
use crate::model::ServerModel;
use crate::tls::{self, TofuVerifier};
use crate::{Command, ConnectConfig, Event, IncomingAudio, OutgoingAudio, TextTarget};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Faster UDP probing until the server answered once.
const UDP_PROBE_INTERVAL: Duration = Duration::from_secs(1);
/// Without any TCP message for this long the connection is considered dead.
/// The server answers every ping, so this allows for several lost ones.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// UDP counts as working while a valid packet arrived within this window.
const UDP_TIMEOUT: Duration = Duration::from_secs(12);
const RESYNC_INTERVAL: Duration = Duration::from_secs(5);

type Stream = Framed<TlsStream<TcpStream>, TcpCodec>;

pub(crate) async fn run(
    config: ConnectConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut audio_out: mpsc::Receiver<OutgoingAudio>,
    events: mpsc::UnboundedSender<Event>,
    audio_in: crossbeam_channel::Sender<IncomingAudio>,
) -> Result<(), SessionError> {
    let (stream, peer) = connect(&config).await?;
    let mut conn = Connection {
        stream,
        peer,
        udp: None,
        crypt: None,
        events,
        audio_in,
        model: ServerModel::default(),
        own_session: None,
        started: Instant::now(),
        udp_last_good: None,
        udp_active: false,
        udp_ever_good: false,
        last_resync_request: None,
        tcp_rtt: Rtt::default(),
        udp_rtt: Rtt::default(),
        tcp_packets: 0,
        udp_packets: 0,
        server_version: 0,
        udp_buf: vec![0; brabbel_protocol::MAX_UDP_PACKET_SIZE],
    };
    conn.handshake(&config).await?;

    let mut ping = interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut probe = interval(UDP_PROBE_INTERVAL);
    probe.set_missed_tick_behavior(MissedTickBehavior::Delay);

    // Kept outside the loop: a timeout created inside `select!` would start
    // afresh whenever another branch, such as the ping timer, completes.
    let mut last_received = Instant::now();

    loop {
        tokio::select! {
            msg = conn.stream.next() => match msg {
                None => return Err(SessionError::ConnectionLost("server closed the connection".into())),
                Some(msg) => {
                    last_received = Instant::now();
                    conn.handle_tcp(msg?).await?;
                }
            },
            _ = sleep_until(last_received + READ_TIMEOUT) => return Err(SessionError::Timeout),
            len = recv_udp(conn.udp.as_ref(), &mut conn.udp_buf) => match len {
                Ok(len) => conn.handle_udp_datagram(len),
                Err(err) => tracing::debug!("UDP receive failed: {err}"),
            },
            command = commands.recv() => match command {
                None | Some(Command::Disconnect) => {
                    let _ = conn.stream.close().await;
                    return Ok(());
                }
                Some(command) => conn.handle_command(command).await?,
            },
            Some(audio) = audio_out.recv() => conn.send_audio(audio).await?,
            _ = ping.tick() => conn.send_pings().await?,
            _ = probe.tick(), if !conn.udp_ever_good => conn.send_udp_ping(),
        }
    }
}

/// Receives on the UDP socket, or waits forever while there is none yet.
async fn recv_udp(socket: Option<&UdpSocket>, buf: &mut [u8]) -> std::io::Result<usize> {
    match socket {
        Some(socket) => socket.recv(buf).await,
        None => std::future::pending().await,
    }
}

async fn connect(config: &ConnectConfig) -> Result<(Stream, SocketAddr), SessionError> {
    let addrs: Vec<SocketAddr> = timeout(
        CONNECT_TIMEOUT,
        tokio::net::lookup_host((config.host.as_str(), config.port)),
    )
    .await
    .map_err(|_| SessionError::Timeout)?
    .map_err(|e| SessionError::Resolve(format!("{}: {e}", config.host)))?
    .collect();

    let mut last_err = SessionError::Resolve(config.host.clone());
    for addr in addrs {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(tcp)) => {
                tcp.set_nodelay(true)
                    .map_err(|e| SessionError::Connect(e.to_string()))?;
                return Ok((tls_handshake(config, tcp).await?, addr));
            }
            Ok(Err(err)) => last_err = SessionError::Connect(format!("{addr}: {err}")),
            Err(_) => last_err = SessionError::Timeout,
        }
    }
    Err(last_err)
}

async fn tls_handshake(config: &ConnectConfig, tcp: TcpStream) -> Result<Stream, SessionError> {
    let (tls_config, verifier) =
        tls::client_config(config.identity.as_ref(), config.pinned_fingerprint)?;
    let server_name = rustls::pki_types::ServerName::try_from(config.host.clone())
        .map_err(|e| SessionError::TlsSetup(e.to_string()))?;
    let connector = TlsConnector::from(Arc::new(tls_config));
    match timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp)).await {
        Err(_) => Err(SessionError::Timeout),
        Ok(Ok(tls)) => Ok(Framed::new(tls, TcpCodec)),
        Ok(Err(err)) => Err(handshake_error(err, &verifier, config)),
    }
}

fn handshake_error(
    err: std::io::Error,
    verifier: &TofuVerifier,
    config: &ConnectConfig,
) -> SessionError {
    let invalid_cert = err
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
        .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)));
    let wraps_rustls = err
        .get_ref()
        .is_some_and(|e| e.downcast_ref::<rustls::Error>().is_some());
    let interrupted = !wraps_rustls
        && matches!(
            err.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::UnexpectedEof
                | ErrorKind::BrokenPipe
                | ErrorKind::TimedOut
        );
    match verifier.seen() {
        _ if interrupted => SessionError::TlsIo(err.to_string()),
        Some(fingerprint) if invalid_cert => SessionError::UntrustedCertificate {
            fingerprint,
            pinned: config.pinned_fingerprint,
        },
        _ => SessionError::Tls(err.to_string()),
    }
}

/// Exponentially smoothed round-trip time.
#[derive(Debug, Default)]
struct Rtt {
    avg_ms: Option<f32>,
}

impl Rtt {
    fn update(&mut self, sample_ms: f32) {
        self.avg_ms = Some(match self.avg_ms {
            None => sample_ms,
            Some(avg) => avg * 0.8 + sample_ms * 0.2,
        });
    }
}

struct Connection {
    stream: Stream,
    peer: SocketAddr,
    udp: Option<UdpSocket>,
    crypt: Option<CryptState>,
    events: mpsc::UnboundedSender<Event>,
    audio_in: crossbeam_channel::Sender<IncomingAudio>,
    model: ServerModel,
    own_session: Option<u32>,
    started: Instant,
    udp_last_good: Option<Instant>,
    udp_active: bool,
    udp_ever_good: bool,
    last_resync_request: Option<Instant>,
    tcp_rtt: Rtt,
    udp_rtt: Rtt,
    tcp_packets: u32,
    udp_packets: u32,
    server_version: u64,
    udp_buf: Vec<u8>,
}

impl Connection {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    async fn send(&mut self, msg: impl Into<TcpMessage>) -> Result<(), SessionError> {
        // A dead peer fills the send buffer; waiting for it blocks the session.
        timeout(READ_TIMEOUT, self.stream.send(msg.into()))
            .await
            .map_err(|_| SessionError::Timeout)?
            .map_err(|e| SessionError::ConnectionLost(e.to_string()))
    }

    async fn handshake(&mut self, config: &ConnectConfig) -> Result<(), SessionError> {
        self.send(tcp::Version {
            version_v1: Some(version::to_legacy(version::PROTOCOL_VERSION)),
            version_v2: Some(version::PROTOCOL_VERSION),
            release: Some(config.client_name.clone()),
            os: Some("Linux".into()),
            os_version: None,
        })
        .await?;
        self.send(tcp::Authenticate {
            username: Some(config.username.clone()),
            password: config.password.clone(),
            tokens: config.tokens.clone(),
            celt_versions: Vec::new(),
            opus: Some(true),
            client_type: Some(0),
        })
        .await
    }

    fn timestamp_us(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    async fn handle_tcp(&mut self, msg: TcpMessage) -> Result<(), SessionError> {
        match msg {
            TcpMessage::Version(v) => {
                let server_version = v
                    .version_v2
                    .or(v.version_v1.map(version::from_legacy))
                    .unwrap_or(0);
                if server_version < version::PROTOCOL_VERSION {
                    return Err(SessionError::ServerTooOld(version::to_string(
                        server_version,
                    )));
                }
                self.server_version = server_version;
            }
            TcpMessage::Reject(r) => {
                let kind = r.r#type();
                return Err(SessionError::Rejected {
                    kind,
                    reason: r.reason.unwrap_or_else(|| format!("{kind:?}")),
                });
            }
            TcpMessage::CryptSetup(c) => self.handle_crypt_setup(c).await?,
            TcpMessage::ChannelState(c) => {
                if let Some(channel) = self.model.apply_channel_state(&c).cloned() {
                    self.emit(Event::ChannelUpdated(channel));
                }
            }
            TcpMessage::ChannelRemove(c) => {
                self.model.remove_channel(c.channel_id);
                self.emit(Event::ChannelRemoved(c.channel_id));
            }
            TcpMessage::UserState(u) => {
                if let Some(user) = self.model.apply_user_state(&u).cloned() {
                    self.emit(Event::UserUpdated(user));
                }
            }
            TcpMessage::UserRemove(u) => {
                if Some(u.session) == self.own_session {
                    let by = u
                        .actor
                        .and_then(|a| self.model.users.get(&a))
                        .map(|a| a.name.clone());
                    return Err(SessionError::Kicked {
                        by,
                        reason: u.reason.filter(|r| !r.is_empty()),
                        ban: u.ban.unwrap_or(false),
                    });
                }
                self.model.remove_user(u.session);
                self.emit(Event::UserRemoved {
                    session: u.session,
                    reason: u.reason,
                });
            }
            TcpMessage::ServerSync(s) => {
                self.own_session = s.session;
                self.emit(Event::Connected {
                    own_session: s.session.unwrap_or_default(),
                    welcome_text: s.welcome_text.unwrap_or_default(),
                    max_bandwidth: s.max_bandwidth,
                    server_version: version::to_string(self.server_version),
                });
            }
            TcpMessage::ServerConfig(c) => self.emit(Event::ServerConfig {
                max_message_length: c.message_length.filter(|&l| l > 0),
                image_message_length: c.image_message_length.filter(|&l| l > 0),
                allow_html: c.allow_html.unwrap_or(true),
            }),
            TcpMessage::TextMessage(t) => self.emit(Event::TextMessage {
                actor: t.actor,
                direct: !t.session.is_empty() && t.channel_id.is_empty() && t.tree_id.is_empty(),
                channels: t.channel_id,
                message: t.message,
            }),
            TcpMessage::PermissionDenied(p) => {
                self.emit(Event::PermissionDenied(describe_denial(&p, &self.model)))
            }
            TcpMessage::Ping(p) => {
                if let Some(ts) = p.timestamp {
                    let rtt_ms = self.timestamp_us().saturating_sub(ts) as f32 / 1000.0;
                    self.tcp_rtt.update(rtt_ms);
                    self.emit_latency();
                }
            }
            TcpMessage::UdpTunnel(packet) => self.handle_voice_packet(&packet, false),
            // Codec negotiation, permissions, stats and plugin data are not used.
            _ => {}
        }
        Ok(())
    }

    async fn handle_crypt_setup(&mut self, c: tcp::CryptSetup) -> Result<(), SessionError> {
        match (&c.key, &c.client_nonce, &c.server_nonce) {
            (Some(key), Some(client_nonce), Some(server_nonce)) => {
                let crypt = CryptState::new(key, client_nonce, server_nonce)
                    .map_err(|e| SessionError::Protocol(e.to_string()))?;
                self.crypt = Some(crypt);
                if self.udp.is_none() {
                    self.udp = bind_udp(self.peer).await;
                }
                self.send_udp_ping();
            }
            (_, _, Some(server_nonce)) => {
                if let Some(crypt) = &mut self.crypt
                    && crypt.set_decrypt_iv(server_nonce).is_err()
                {
                    tracing::warn!("server sent an invalid nonce for resync");
                }
            }
            _ => {
                // The server asks for our nonce.
                if let Some(crypt) = &self.crypt {
                    let client_nonce = Bytes::copy_from_slice(crypt.encrypt_iv());
                    self.send(tcp::CryptSetup {
                        client_nonce: Some(client_nonce),
                        ..Default::default()
                    })
                    .await?;
                }
            }
        }
        Ok(())
    }

    fn handle_udp_datagram(&mut self, len: usize) {
        let Some(crypt) = &mut self.crypt else {
            return;
        };
        let Some(plain) = crypt.decrypt(&self.udp_buf[..len]) else {
            return;
        };
        self.udp_last_good = Some(Instant::now());
        self.udp_ever_good = true;
        self.update_udp_active();
        self.handle_voice_packet(&plain, true);
    }

    /// Handles a voice channel packet, from UDP or from the TCP tunnel.
    fn handle_voice_packet(&mut self, data: &[u8], via_udp: bool) {
        match UdpPacket::decode(data) {
            Ok(UdpPacket::Audio(audio)) => self.forward_audio(audio),
            Ok(UdpPacket::Ping(ping)) if via_udp => {
                let rtt_ms = self.timestamp_us().saturating_sub(ping.timestamp) as f32 / 1000.0;
                self.udp_rtt.update(rtt_ms);
                self.emit_latency();
            }
            Ok(UdpPacket::Ping(_)) => {}
            Err(err) => tracing::debug!("dropping invalid voice packet: {err}"),
        }
    }

    fn forward_audio(&self, audio: udp::Audio) {
        let volume = if audio.volume_adjustment > 0.0 {
            audio.volume_adjustment
        } else {
            1.0
        };
        let packet = IncomingAudio {
            session: audio.sender_session,
            frame_number: audio.frame_number,
            opus: audio.opus_data,
            terminator: audio.is_terminator,
            volume,
        };
        if self.audio_in.try_send(packet).is_err() {
            tracing::trace!("audio queue full, dropping packet");
        }
    }

    fn emit_latency(&self) {
        self.emit(Event::Latency {
            tcp_ms: self.tcp_rtt.avg_ms,
            udp_ms: self.udp_active.then_some(self.udp_rtt.avg_ms).flatten(),
        });
    }

    fn update_udp_active(&mut self) {
        let active = self
            .udp_last_good
            .is_some_and(|t| t.elapsed() < UDP_TIMEOUT);
        if active != self.udp_active {
            self.udp_active = active;
            tracing::info!(
                "voice transport: {}",
                if active { "UDP" } else { "TCP tunnel" }
            );
            self.emit(Event::Transport { udp: active });
        }
    }

    fn send_udp(&mut self, packet: &UdpPacket) -> bool {
        let (Some(socket), Some(crypt)) = (&self.udp, &mut self.crypt) else {
            return false;
        };
        let datagram = crypt.encrypt(&packet.encode());
        match socket.try_send(&datagram) {
            Ok(_) => true,
            Err(err) => {
                tracing::debug!("UDP send failed: {err}");
                false
            }
        }
    }

    fn send_udp_ping(&mut self) {
        let ping = UdpPacket::Ping(udp::Ping {
            timestamp: self.timestamp_us(),
            ..Default::default()
        });
        self.send_udp(&ping);
    }

    async fn send_pings(&mut self) -> Result<(), SessionError> {
        self.update_udp_active();
        self.send_udp_ping();
        self.request_resync_if_needed().await?;

        let stats = self.crypt.as_ref().map(|c| c.stats()).unwrap_or_default();
        self.send(tcp::Ping {
            timestamp: Some(self.timestamp_us()),
            good: Some(stats.good),
            late: Some(stats.late),
            lost: Some(stats.lost),
            resync: Some(stats.resync),
            udp_packets: Some(self.udp_packets),
            tcp_packets: Some(self.tcp_packets),
            udp_ping_avg: self.udp_rtt.avg_ms,
            tcp_ping_avg: self.tcp_rtt.avg_ms,
            ..Default::default()
        })
        .await
    }

    /// Asks the server for a fresh nonce when UDP worked before but no valid
    /// packet arrived recently, which usually means the nonces drifted apart.
    async fn request_resync_if_needed(&mut self) -> Result<(), SessionError> {
        let stale = self
            .udp_last_good
            .is_some_and(|t| t.elapsed() > RESYNC_INTERVAL);
        let may_request = self
            .last_resync_request
            .is_none_or(|t| t.elapsed() > RESYNC_INTERVAL);
        if self.crypt.is_some() && self.udp_ever_good && stale && may_request {
            self.last_resync_request = Some(Instant::now());
            self.send(tcp::CryptSetup::default()).await?;
        }
        Ok(())
    }

    async fn send_audio(&mut self, audio: OutgoingAudio) -> Result<(), SessionError> {
        let packet = UdpPacket::Audio(udp::Audio {
            header: Some(udp::audio::Header::Target(audio.target)),
            frame_number: audio.frame_number,
            opus_data: audio.opus,
            is_terminator: audio.terminator,
            ..Default::default()
        });
        if self.udp_active && self.send_udp(&packet) {
            self.udp_packets = self.udp_packets.wrapping_add(1);
            return Ok(());
        }
        self.tcp_packets = self.tcp_packets.wrapping_add(1);
        self.send(TcpMessage::UdpTunnel(packet.encode())).await
    }

    async fn handle_command(&mut self, command: Command) -> Result<(), SessionError> {
        let Some(session) = self.own_session else {
            tracing::debug!("ignoring {command:?} before the server sync");
            return Ok(());
        };
        match command {
            Command::JoinChannel(channel_id) => {
                self.send(tcp::UserState {
                    session: Some(session),
                    channel_id: Some(channel_id),
                    ..Default::default()
                })
                .await
            }
            Command::SendText { target, html } => {
                let (channel_id, session) = match target {
                    TextTarget::Channel(id) => (vec![id], vec![]),
                    TextTarget::User(id) => (vec![], vec![id]),
                };
                self.send(tcp::TextMessage {
                    channel_id,
                    session,
                    message: html,
                    ..Default::default()
                })
                .await
            }
            Command::SetSelfMute(mute) => {
                let mut state = tcp::UserState {
                    session: Some(session),
                    self_mute: Some(mute),
                    ..Default::default()
                };
                if !mute {
                    // Unmuting also undeafens, like upstream.
                    state.self_deaf = Some(false);
                }
                self.send(state).await
            }
            Command::SetSelfDeaf(deaf) => {
                let mut state = tcp::UserState {
                    session: Some(session),
                    self_deaf: Some(deaf),
                    ..Default::default()
                };
                if deaf {
                    state.self_mute = Some(true);
                }
                self.send(state).await
            }
            Command::RequestBlob { channels, users } => {
                self.send(tcp::RequestBlob {
                    channel_description: channels,
                    session_comment: users,
                    ..Default::default()
                })
                .await
            }
            Command::Register => {
                self.send(tcp::UserState {
                    session: Some(session),
                    user_id: Some(0),
                    ..Default::default()
                })
                .await
            }
            Command::Disconnect => Ok(()),
        }
    }
}

async fn bind_udp(peer: SocketAddr) -> Option<UdpSocket> {
    let local: SocketAddr = if peer.is_ipv4() {
        "0.0.0.0:0".parse().ok()?
    } else {
        "[::]:0".parse().ok()?
    };
    let socket = match UdpSocket::bind(local).await {
        Ok(socket) => socket,
        Err(err) => {
            tracing::warn!("could not bind UDP socket, using TCP for voice: {err}");
            return None;
        }
    };
    if let Err(err) = socket.connect(peer).await {
        tracing::warn!("could not connect UDP socket, using TCP for voice: {err}");
        return None;
    }
    Some(socket)
}

fn describe_denial(p: &tcp::PermissionDenied, model: &ServerModel) -> String {
    if let Some(reason) = p.reason.as_ref().filter(|r| !r.is_empty()) {
        return reason.clone();
    }
    let channel = p
        .channel_id
        .and_then(|id| model.channels.get(&id))
        .map(|c| format!(" in “{}”", c.name))
        .unwrap_or_default();
    match p.r#type() {
        DenyType::Permission => format!("Permission denied{channel}"),
        DenyType::ChannelFull => format!("Channel{channel} is full"),
        DenyType::TextTooLong => "Message too long".into(),
        DenyType::MissingCertificate => "A certificate is required".into(),
        DenyType::SuperUser => "Not allowed for SuperUser".into(),
        DenyType::H9k => "Server is overloaded".into(),
        other => format!("Denied: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    fn classify(err: Error) -> SessionError {
        let config = ConnectConfig::new("localhost", 64738, "u");
        let (_, verifier) = tls::client_config(None, None).unwrap();
        handshake_error(err, &verifier, &config)
    }

    #[test]
    fn handshake_io_errors_are_tls_io() {
        for kind in [
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::UnexpectedEof,
            ErrorKind::BrokenPipe,
            ErrorKind::TimedOut,
        ] {
            assert!(
                matches!(classify(Error::from(kind)), SessionError::TlsIo(_)),
                "{kind:?}"
            );
        }
        assert!(matches!(
            classify(Error::from(ErrorKind::PermissionDenied)),
            SessionError::Tls(_)
        ));
        let tls_err = Error::new(
            ErrorKind::InvalidData,
            rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure),
        );
        assert!(matches!(classify(tls_err), SessionError::Tls(_)));
        let wrapped = Error::new(ErrorKind::UnexpectedEof, rustls::Error::General("x".into()));
        assert!(matches!(classify(wrapped), SessionError::Tls(_)));
    }
}
