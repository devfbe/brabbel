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

## Amendment (2026-12-15)

brabbel now offers a device choice: Preferences → Audio lists the PipeWire
input and output nodes, and the session's audio popover links there with
"Devices…". A chosen device is stored as its `node.name` and `device.name` and
given to the stream as `target.object`, so the session manager links the
stream there. "System default" sets no target and still leaves routing to the
session manager, as before. When the chosen device is missing, the stream
connects without a target and uses the default. When it returns, the stream
moves back to it. A change in presence must hold for about 2 s before brabbel
acts. If the device returns sooner, brabbel gives the stream its node again
without a notice, since the session manager may have moved the stream to the
default meanwhile. When the chosen device stays present under a new
`node.name` (found by its `device.name`, as the only node of that kind with
it), the stream moves to the new node at once, without that delay; during an
ALSA profile change it may briefly move to another node of the same card. When
several nodes of that kind share the `device.name`, such as the sinks of one
card, none of them matches and the device counts as missing. The device
watcher runs on its own PipeWire thread, and retargeting happens on the
engine's PipeWire thread outside the process callbacks.

## Amendment (2026-12-15): PipeWire restarts

brabbel reconnects after a PipeWire restart, such as
`systemctl --user restart pipewire`. It notices the lost connection by the
core error a vanished daemon gives. The device watcher tries again every
second and then reports the devices afresh. During a session the audio
engine is replaced by a new one, tried after about 1 s and then about every
2 s; mute, deafen and the per-user volumes carry over. If audio is not back
after about 10 s, brabbel says "Audio unavailable" once and keeps trying.
When the engine cannot start as a session connects, brabbel says so and
tries again about every 2 s in the same way, without a second notice.
