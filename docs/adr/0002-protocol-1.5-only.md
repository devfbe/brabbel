# ADR 0002: Support only Mumble protocol 1.5 and newer

- Status: Accepted
- Date: 2026-12-14

## Context

Mumble 1.5 introduced a protobuf based UDP format (`MumbleUDP.proto`) for
audio and pings and a 64-bit version field (`version_v2`). Older servers
only speak the legacy hand-rolled UDP format with varints, multiple codecs
(CELT alpha/beta, Speex, Opus) and a 32-bit version.

A server picks the UDP format per client based on the version the client
announces. If we announce ≥ 1.5.0 to a ≥ 1.5 server, all UDP traffic (and the
`UDPTunnel` TCP message, which carries the same bytes) uses the protobuf
format: one type byte (`0` = Audio, `1` = Ping) followed by the serialized
message.

## Decision

brabbel announces version 1.5.0 in `Version.version_v2` (encoding
`major << 48 | minor << 32 | patch << 16`) and implements only the protobuf
UDP format. When the server announces a version below 1.5.0 in its `Version`
message, brabbel disconnects with a clear error ("server too old").

Only Opus is implemented; `CodecVersion` messages are accepted and ignored.

## Consequences

- No legacy varint `PacketDataStream` code, no codec negotiation.
- Servers older than 1.5 (released 2024) cannot be used.
- Protobuf definitions are vendored from the upstream Mumble repository
  (BSD-3-Clause) into `crates/brabbel-protocol/proto/`.
