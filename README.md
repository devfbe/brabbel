<p align="center"><img src="docs/images/logo.png" width="128" alt="brabbel logo"></p>

# brabbel

A Mumble client for the Linux desktop, written in Rust.

brabbel deliberately does less than the official client: it speaks only the
current Mumble protocol and uses only PipeWire and Opus. In return it stays
small and looks at home on a modern GNOME desktop.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/session-dark.png">
  <img alt="brabbel connected to a server: channel tree with talking indicators, chat and level meter" src="docs/screenshots/session.png">
</picture>

| Saved servers | Trust on first use | Voice activation |
|---|---|---|
| ![Server list](docs/screenshots/servers.png) | ![Certificate trust dialog](docs/screenshots/trust.png) | ![Voice activation settings](docs/screenshots/voice.png) |

## Features

- **Voice**: Opus over encrypted UDP (OCB2-AES128, compatible with Mumble),
  falls back to TCP tunnelling when UDP is blocked
- **Voice activation** with RNNoise noise suppression and a level meter
  that shows when others can hear you, or **push-to-talk** with a global
  shortcut (through the desktop portal, so it works on Wayland) and an
  on-screen talk button
- **PipeWire native** capture and playback, with a jitter buffer and packet
  loss concealment per speaker
- **Channel tree** with live talking indicators, mute and deafen state;
  click a channel to join it
- **Chat** in the current channel and **private conversations** with
  single users, each in its own tab
- **Formatting and pictures** like the official client: received messages
  show bold, italic, colours, links, lists and embedded pictures; typed
  text understands `**bold**`, `*italic*`, `~~strikethrough~~` and
  `` `code` ``, and pictures can be attached, pasted or dropped (they are
  scaled to fit the server's limit)
- **Certificates**: a client certificate is generated on first start, and
  server certificates are pinned on first use (trust on first use) with a
  clear warning when they change
- **GTK4 + libadwaita** interface with saved servers

## Non-goals

- Servers older than Mumble 1.5 (legacy UDP format)
- Codecs other than Opus (CELT, Speex)
- ALSA, PulseAudio or JACK backends
- Global shortcuts other than push-to-talk
- Windows and macOS

The reasoning is in the [PRD](docs/prd/0001-brabbel-v1.md) and the
[architecture decision records](docs/adr/).

## Status

All v1 goals of the PRD are implemented and tested against a real
`mumble-server` 1.5.

Not yet verified: talking with the official Mumble client, measured
mouth-to-ear latency and CPU use.

## Building and running

With Nix (flakes enabled):

```sh
nix run            # build and start the app
nix develop        # shell with all build and test dependencies
cargo run --release
```

Without Nix you need Rust ≥ 1.92, `pkg-config`, `protoc`, `clang` (for
bindgen), `cmake` (libopus is built from source) and the development files
of GTK ≥ 4.16, libadwaita ≥ 1.6 and PipeWire ≥ 0.3.49.

## Files

| path | contents |
|---|---|
| `$XDG_CONFIG_HOME/brabbel/config.toml` | saved servers and audio settings |
| `$XDG_DATA_HOME/brabbel/identity.pem` | your client certificate and key |
| `$XDG_DATA_HOME/brabbel/known_servers.toml` | pinned server certificates |

Back up `identity.pem`: servers recognise registered users by this
certificate.

## Project layout

| crate | contents |
|---|---|
| `brabbel-crypto` | OCB2-AES128 crypt state for voice packets |
| `brabbel-protocol` | Mumble 1.5 protobuf messages, TCP framing, UDP packets |
| `brabbel-session` | connection to a server: TLS, control channel, UDP voice, server state |
| `brabbel-audio` | PipeWire streams, Opus, voice activation, jitter buffer, mixer |
| `brabbel` | the GTK4/libadwaita application |

## Testing

```sh
cargo test --workspace
```

The session integration tests start a local `mumble-server` if one is on
`PATH` (it is in the dev shell), and are skipped otherwise.

For manual testing, `crates/brabbel-audio/examples/` has a `bot` that joins
a channel and talks a tone in bursts, and a `loopback` example that lets
you hear yourself through the server.

## Contributing

See [`AGENTS.md`](AGENTS.md) for conventions: Conventional Commits, an ADR
for every architectural decision, and `cargo fmt`, `cargo clippy -D
warnings` and `cargo test` before each commit.

## License

[MIT](LICENSE). The protocol definitions in `crates/brabbel-protocol/proto/`
are taken from Mumble and remain under Mumble's BSD-3-Clause license (see
`LICENSE.mumble` there).
