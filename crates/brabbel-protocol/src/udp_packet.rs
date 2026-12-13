use bytes::{BufMut, Bytes, BytesMut};
use prost::Message;

use crate::{DecodeError, udp};

/// Largest voice datagram including the 4-byte crypto header.
pub const MAX_UDP_PACKET_SIZE: usize = 1024;

const TYPE_AUDIO: u8 = 0;
const TYPE_PING: u8 = 1;

/// A packet on the voice channel in the protobuf format introduced with 1.5.
#[derive(Debug, Clone, PartialEq)]
pub enum UdpPacket {
    Audio(udp::Audio),
    Ping(udp::Ping),
}

impl UdpPacket {
    pub fn encode(&self) -> Bytes {
        let (kind, len) = match self {
            Self::Audio(m) => (TYPE_AUDIO, m.encoded_len()),
            Self::Ping(m) => (TYPE_PING, m.encoded_len()),
        };
        let mut buf = BytesMut::with_capacity(1 + len);
        buf.put_u8(kind);
        match self {
            Self::Audio(m) => m.encode_raw(&mut buf),
            Self::Ping(m) => m.encode_raw(&mut buf),
        }
        buf.freeze()
    }

    pub fn decode(data: &[u8]) -> Result<Self, DecodeError> {
        let (&kind, body) = data.split_first().ok_or(DecodeError::Empty)?;
        match kind {
            TYPE_AUDIO => Ok(Self::Audio(udp::Audio::decode(body)?)),
            TYPE_PING => Ok(Self::Ping(udp::Ping::decode(body)?)),
            other => Err(DecodeError::UnknownUdpType(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_roundtrip() {
        let packet = UdpPacket::Audio(udp::Audio {
            header: Some(udp::audio::Header::Target(0)),
            frame_number: 42,
            opus_data: Bytes::from_static(&[1, 2, 3]),
            is_terminator: true,
            ..Default::default()
        });
        let bytes = packet.encode();
        assert_eq!(bytes[0], 0);
        assert_eq!(UdpPacket::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn ping_roundtrip() {
        let packet = UdpPacket::Ping(udp::Ping {
            timestamp: 123_456,
            request_extended_information: true,
            ..Default::default()
        });
        let bytes = packet.encode();
        assert_eq!(bytes[0], 1);
        assert_eq!(UdpPacket::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(matches!(UdpPacket::decode(&[]), Err(DecodeError::Empty)));
        assert!(matches!(
            UdpPacket::decode(&[0x80, 1]),
            Err(DecodeError::UnknownUdpType(0x80))
        ));
        assert!(UdpPacket::decode(&[0, 0xff, 0xff]).is_err());
    }
}
