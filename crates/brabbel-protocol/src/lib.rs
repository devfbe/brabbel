//! Mumble wire formats for protocol version 1.5 and newer (ADR 0002).
//!
//! - [`tcp`]: generated control channel messages (`MumbleProto`).
//! - [`udp`]: generated voice channel messages (`MumbleUDP`).
//! - [`TcpMessage`] and [`TcpCodec`]: TCP framing with a 2-byte type and a
//!   4-byte length prefix, both big-endian.
//! - [`UdpPacket`]: one type byte followed by a serialized `MumbleUDP` message.
//!   The same bytes travel unencrypted inside `UDPTunnel` TCP frames.

#![allow(clippy::doc_lazy_continuation)]

pub mod tcp {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/mumble_proto.rs"));
}

pub mod udp {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/mumble_udp.rs"));
}

mod tcp_frame;
mod udp_packet;
pub mod version;

pub use tcp_frame::{MAX_TCP_PAYLOAD, TcpCodec, TcpMessage};
pub use udp_packet::{MAX_UDP_PACKET_SIZE, UdpPacket};

/// Errors while decoding data received from the server.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("frame of {0} bytes exceeds the maximum size")]
    TooLarge(usize),
    #[error("empty packet")]
    Empty,
    #[error("unknown UDP message type {0}")]
    UnknownUdpType(u8),
    #[error("invalid protobuf payload: {0}")]
    Protobuf(#[from] prost::DecodeError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Target value for normal talking in [`udp::Audio`].
pub const TARGET_NORMAL: u32 = 0;
/// Target value that makes the server echo audio back to the sender.
pub const TARGET_SERVER_LOOPBACK: u32 = 31;

/// Sample rate of all Mumble Opus audio.
pub const SAMPLE_RATE: u32 = 48_000;
/// Samples in one 10 ms frame, the unit of [`udp::Audio::frame_number`].
pub const FRAME_SIZE: usize = 480;
