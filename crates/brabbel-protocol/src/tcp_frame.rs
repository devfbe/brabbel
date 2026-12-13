use bytes::{Buf, BufMut, Bytes, BytesMut};
use prost::Message;
use tokio_util::codec::{Decoder, Encoder};

use crate::{DecodeError, tcp};

/// Largest TCP payload accepted, matching upstream's limit.
pub const MAX_TCP_PAYLOAD: usize = 0x7f_ffff;
const HEADER_LEN: usize = 6;

macro_rules! tcp_messages {
    ($($name:ident = $id:literal),* $(,)?) => {
        /// A message on the TCP control channel.
        #[derive(Debug, Clone, PartialEq)]
        pub enum TcpMessage {
            /// A raw voice packet in the UDP format (see [`crate::UdpPacket`]),
            /// tunneled through TCP. Not protobuf encoded.
            UdpTunnel(Bytes),
            $($name(tcp::$name),)*
            /// A message type this client does not know.
            Unknown { kind: u16, payload: Bytes },
        }

        impl TcpMessage {
            /// The numeric message type used in the frame header.
            pub fn kind(&self) -> u16 {
                match self {
                    Self::UdpTunnel(_) => 1,
                    $(Self::$name(_) => $id,)*
                    Self::Unknown { kind, .. } => *kind,
                }
            }

            fn encode_payload(&self, dst: &mut BytesMut) {
                match self {
                    Self::UdpTunnel(packet) => dst.put_slice(packet),
                    $(Self::$name(msg) => msg.encode_raw(dst),)*
                    Self::Unknown { payload, .. } => dst.put_slice(payload),
                }
            }

            fn payload_len(&self) -> usize {
                match self {
                    Self::UdpTunnel(packet) => packet.len(),
                    $(Self::$name(msg) => msg.encoded_len(),)*
                    Self::Unknown { payload, .. } => payload.len(),
                }
            }

            /// Decodes a payload of the given message type.
            pub fn decode(kind: u16, payload: Bytes) -> Result<Self, DecodeError> {
                Ok(match kind {
                    1 => Self::UdpTunnel(payload),
                    $($id => Self::$name(tcp::$name::decode(payload)?),)*
                    kind => Self::Unknown { kind, payload },
                })
            }
        }

        $(
            impl From<tcp::$name> for TcpMessage {
                fn from(msg: tcp::$name) -> Self {
                    Self::$name(msg)
                }
            }
        )*
    };
}

tcp_messages! {
    Version = 0,
    Authenticate = 2,
    Ping = 3,
    Reject = 4,
    ServerSync = 5,
    ChannelRemove = 6,
    ChannelState = 7,
    UserRemove = 8,
    UserState = 9,
    BanList = 10,
    TextMessage = 11,
    PermissionDenied = 12,
    Acl = 13,
    QueryUsers = 14,
    CryptSetup = 15,
    ContextActionModify = 16,
    ContextAction = 17,
    UserList = 18,
    VoiceTarget = 19,
    PermissionQuery = 20,
    CodecVersion = 21,
    UserStats = 22,
    RequestBlob = 23,
    ServerConfig = 24,
    SuggestConfig = 25,
    PluginDataTransmission = 26,
}

impl TcpMessage {
    /// Encodes the message including its 6-byte frame header.
    pub fn to_frame(&self) -> Bytes {
        let mut buf = BytesMut::new();
        self.encode_frame(&mut buf);
        buf.freeze()
    }

    fn encode_frame(&self, dst: &mut BytesMut) {
        let len = self.payload_len();
        dst.reserve(HEADER_LEN + len);
        dst.put_u16(self.kind());
        dst.put_u32(len as u32);
        self.encode_payload(dst);
    }
}

/// `tokio_util` codec for the TCP control channel.
#[derive(Debug, Default)]
pub struct TcpCodec;

impl Decoder for TcpCodec {
    type Item = TcpMessage;
    type Error = DecodeError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<TcpMessage>, DecodeError> {
        if src.len() < HEADER_LEN {
            return Ok(None);
        }
        let kind = u16::from_be_bytes([src[0], src[1]]);
        let len = u32::from_be_bytes([src[2], src[3], src[4], src[5]]) as usize;
        if len > MAX_TCP_PAYLOAD {
            return Err(DecodeError::TooLarge(len));
        }
        if src.len() < HEADER_LEN + len {
            src.reserve(HEADER_LEN + len - src.len());
            return Ok(None);
        }
        src.advance(HEADER_LEN);
        let payload = src.split_to(len).freeze();
        TcpMessage::decode(kind, payload).map(Some)
    }
}

impl Encoder<TcpMessage> for TcpCodec {
    type Error = std::io::Error;

    fn encode(&mut self, item: TcpMessage, dst: &mut BytesMut) -> std::io::Result<()> {
        if item.payload_len() > MAX_TCP_PAYLOAD {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "TCP message exceeds the maximum size",
            ));
        }
        item.encode_frame(dst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_through_codec() {
        let msg = TcpMessage::from(tcp::Authenticate {
            username: Some("alice".into()),
            opus: Some(true),
            ..Default::default()
        });
        let mut buf = BytesMut::new();
        TcpCodec.encode(msg.clone(), &mut buf).unwrap();
        assert_eq!(&buf[..2], &[0, 2]);

        // Feed byte by byte to exercise partial frames.
        let mut input = BytesMut::new();
        let mut decoded = None;
        for b in buf.iter() {
            input.put_u8(*b);
            if let Some(m) = TcpCodec.decode(&mut input).unwrap() {
                decoded = Some(m);
            }
        }
        assert_eq!(decoded, Some(msg));
        assert!(input.is_empty());
    }

    #[test]
    fn udp_tunnel_is_raw() {
        let msg = TcpMessage::UdpTunnel(Bytes::from_static(&[1, 2, 3]));
        assert_eq!(&msg.to_frame()[..], &[0, 1, 0, 0, 0, 3, 1, 2, 3]);
    }

    #[test]
    fn unknown_types_are_preserved() {
        let mut input = BytesMut::from(&[0, 99, 0, 0, 0, 1, 7][..]);
        assert_eq!(
            TcpCodec.decode(&mut input).unwrap(),
            Some(TcpMessage::Unknown {
                kind: 99,
                payload: Bytes::from_static(&[7])
            })
        );
    }

    #[test]
    fn oversized_frames_are_rejected() {
        let mut input = BytesMut::from(&[0, 7, 0xff, 0xff, 0xff, 0xff][..]);
        assert!(matches!(
            TcpCodec.decode(&mut input),
            Err(DecodeError::TooLarge(_))
        ));
    }

    #[test]
    fn invalid_protobuf_is_an_error() {
        let mut input = BytesMut::from(&[0, 7, 0, 0, 0, 2, 0xff, 0xff][..]);
        assert!(matches!(
            TcpCodec.decode(&mut input),
            Err(DecodeError::Protobuf(_))
        ));
    }
}
