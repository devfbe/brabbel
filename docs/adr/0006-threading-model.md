# ADR 0006: Threading model

- Status: Accepted
- Date: 2026-12-14

## Context

A voice client has three kinds of work with conflicting requirements: the UI
(GTK main loop, must never block), the network (many concurrent I/O
sources), and audio (hard real-time, 10 ms deadlines).

## Decision

- **GTK main thread**: UI only. Talks to the rest through channels and
  receives events via `glib` main context integration.
- **Session thread**: a `tokio` multi-thread runtime owns the TLS stream, the
  UDP socket, pings and the crypt state. It exposes `SessionHandle` (commands
  in) and an event stream (state changes out).
- **Audio worker thread**: encodes captured audio (noise suppression, VAD,
  Opus) and decodes/mixes incoming audio (jitter buffer per speaker, Opus
  decode with PLC). It runs on a 10 ms cadence driven by the capture ring
  buffer.
- **PipeWire thread**: the PipeWire main loop with the process callbacks.

Audio data between session and audio worker flows through bounded
`crossbeam-channel`s carrying encoded Opus packets; between the audio worker
and PipeWire through `rtrb` ring buffers carrying `f32` samples.

## Consequences

No locks are shared between threads on the audio path. The UI state is a
copy of the session's server model, updated by events, so rendering never
waits for the network.
