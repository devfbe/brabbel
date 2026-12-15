# PRD 0001: brabbel v1 — a modern Mumble client for the Linux desktop

- Status: Accepted
- Date: 2026-12-14

## Problem

The official Mumble client is a capable but dated Qt application that carries
fifteen years of compatibility baggage: several codecs, legacy protocol
formats, five audio backends, overlay, plugins, positional audio. On a modern
Linux desktop (Wayland, PipeWire, GNOME/libadwaita) it feels foreign and its
audio setup is more complicated than it needs to be.

## Vision

A Mumble client that feels native on a current Linux desktop, sounds great
out of the box and has almost no settings because the defaults are right.

## Target users

People on a recent Linux desktop who join Mumble 1.5+ servers to talk with
friends, teams or gaming groups, and who want to click "connect" and talk.

## Goals (v1)

1. **Connect** to a Mumble server ≥ 1.5 over TLS, with username, optional
   server password and a persistent client certificate generated on first
   start.
2. **Trust on first use** for self-signed server certificates, with a clear
   prompt and pinning of the accepted certificate per server.
3. **Server list**: saved servers (name, host, port, username) persisted in
   the user's config directory.
4. **Channel tree** with users, live updates (joins, leaves, moves, mute and
   deaf states, talking indicator).
5. **Join a channel** by activating it.
6. **Voice**: Opus at 48 kHz mono, sent over encrypted UDP (OCB2-AES128) with
   automatic fallback to the TCP tunnel when UDP does not work.
7. **Voice activation** with a level meter and a single sensitivity slider;
   **self-mute** and **self-deafen** toggles.
8. **Playback** of all speakers mixed, with a per-speaker jitter buffer and
   Opus packet loss concealment.
9. **Noise suppression** (RNNoise class) enabled by default.
10. **Text chat** in the current channel and in private conversations with
    single users, with formatting and embedded pictures like the official
    client (extended after the first draft, which had plain text only).
11. **PipeWire native audio**: the client shows up as its own capture and
    playback node. Device choice is by default left to the desktop
    (pavucontrol, GNOME Settings, Helvum); requirement 18 adds an optional
    choice in brabbel.
12. **Push-to-talk** as an alternative to voice activation, with a global
    shortcut through the desktop portal (added after the first draft, see
    ADR 0011).
13. **Identity management** (added after the first draft, see ADR 0012):
    show, export and import the client certificate (including from the
    official Mumble client), with a backup before every replacement, and
    register the user name on a server.
14. **Automatic reconnect** with backoff after a lost connection, restoring
    channel, mute and deafen (ADR 0015).
15. **Per-user audio settings**: volume, local mute and hidden chat per
    user, remembered by certificate, on a user card that also shows the
    user's comment.
16. **Desktop notifications**, a tray icon and keep-running when the window
    is closed (ADR 0013).
17. **A tidier channel tree**: people badges, collapsed empty branches,
    an "All / With people" filter, a channel info card and initial avatars with
    a talking ring (ADR 0014 for how descriptions and pictures are fetched).
18. **Device choice** (added after the first draft, amending ADR 0005):
    Preferences → Audio has the rows "Microphone" and "Output", each with
    "System default" first and then the PipeWire devices by name; the
    session's audio popover opens this page with "Devices…". A choice applies
    at once, also during a call, and is remembered by device, so a Bluetooth
    headset that changes its profile is still recognised. When the chosen
    device is gone for more than about 2 s, brabbel falls back to the system
    default and says so, and says so again when it switches back. A missing
    stored device stays listed as "<name> (not connected)".
19. **Automatic gain control** (added after the first draft, ADR 0016): the
    session popover has "Automatic Gain" (on by default), which raises a
    quiet microphone toward a steady speaking level, adapting while you speak
    and not raising the gain while you are silent, and "Maximum
    Amplification" (0–30 dB, default 20 dB), which limits how far it raises
    the level. The
    level meter and the voice-activation threshold see the level before the
    gain.

## Non-goals (v1)

- Servers older than 1.5 and the legacy UDP packet format.
- Any codec other than Opus.
- Global hotkeys other than push-to-talk.
- Audio backends other than PipeWire. Any OS other than Linux.
- Whisper/shout targets, channel listeners, positional audio, plugins,
  overlay, recording.
- Server administration: ACL editor, ban list, user registration management,
  channel creation/editing.
- Avatar pictures (textures).

## Anti-goals

The release fails, even if all features work, if:

- audio has audible glitches, crackles or latency above the official client
  on the same network;
- it needs a settings dialog to sound acceptable;
- the UI blocks or stutters while the network or audio is busy;
- it trusts a changed server certificate silently.

## Success criteria

- Two brabbel instances and one official 1.5 client can talk to each other on
  a stock `mumble-server` 1.5 with clean audio.
- Mouth-to-ear latency on LAN ≤ 60 ms (10 ms frames, 20 ms packets, ~40 ms
  jitter buffer target).
- CPU use while talking < 5 % of one core on a 2020-era laptop.
- Zero `unsafe` outside of FFI crates we depend on.

## Release scope beyond v1 (not committed)

Whisper targets, avatar pictures, Flatpak packaging.
