# ADR 0003: Cargo workspace split by concern

- Status: Accepted
- Date: 2026-12-14

## Context

The client has four parts with very different dependencies and testing
needs: wire formats, cryptography, the network session, audio, and the GTK
user interface. GTK and PipeWire are heavy native dependencies that should
not be needed to test protocol and crypto logic.

## Decision

One Cargo workspace with these crates:

| crate | responsibility | native deps |
|---|---|---|
| `brabbel-protocol` | generated protobuf types, TCP framing, UDP packet codec, version helpers | none |
| `brabbel-crypto` | OCB2-AES128 crypt state used for the UDP voice channel | none |
| `brabbel-session` | TLS/TCP connection, UDP socket, ping, crypt resync, server state model, commands and events | none |
| `brabbel-audio` | Opus, voice activity detection, noise suppression, jitter buffer, mixer, PipeWire streams | PipeWire, libopus |
| `brabbel` | GTK4/libadwaita application, settings, certificate store | GTK4, libadwaita |

Dependencies point only downwards in that table (`brabbel` depends on all,
`brabbel-session` on protocol and crypto, `brabbel-audio` on nothing of ours
except protocol constants).

## Consequences

Protocol, crypto and session logic are unit- and integration-testable
headless. The audio crate keeps its DSP logic separate from the PipeWire glue
so that it can be tested without a running PipeWire daemon.
