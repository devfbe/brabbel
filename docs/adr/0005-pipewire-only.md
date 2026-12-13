# ADR 0005: PipeWire as the only audio backend

- Status: Accepted
- Date: 2026-12-14

## Context

PipeWire is the default audio server on all major Linux distributions. Using
it natively (instead of through `cpal`/ALSA or PulseAudio compatibility)
gives a real node in the graph with a proper name and media role, lets the
session manager handle device routing, and allows requesting a small quantum
for low latency.

## Decision

`brabbel-audio` uses the `pipewire` crate directly: one capture stream and
one playback stream, both `F32LE`, 48 kHz, mono, `media.role = Communication`,
with a requested latency of 480 samples (10 ms). Device selection is left to
the session manager; brabbel does not show a device picker in v1.

The PipeWire main loop runs on its own thread. Process callbacks only move
samples between PipeWire buffers and lock-free single-producer/single-consumer
ring buffers (`rtrb`); they never block, lock or allocate.

## Consequences

No support for systems without PipeWire. Audio routing is configured with the
desktop's own tools.
