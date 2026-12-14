# brabbel

A Mumble client for the Linux desktop, written in Rust.

- Mumble servers 1.5 and newer only, Opus only
- PipeWire native audio, voice activation, noise suppression
- GTK4 + libadwaita user interface

See [`docs/prd/0001-brabbel-v1.md`](docs/prd/0001-brabbel-v1.md) for scope
and [`docs/adr/`](docs/adr/) for architecture decisions.

## Status

All v1 goals of the PRD are implemented: connecting with a generated client
certificate, trust on first use for server certificates, saved servers,
live channel tree with talking indicators, joining channels, Opus voice over
encrypted UDP with TCP fallback, voice activation with noise suppression,
mute/deafen, per-speaker jitter buffer and text chat.

Not yet verified against the PRD's success criteria: talking with the
official Mumble client, measured mouth-to-ear latency and CPU use.

## Building

```sh
nix develop
cargo run --release
```

Without Nix you need Rust ≥ 1.92, `pkg-config`, `protoc`, `clang` (for
bindgen), `cmake` (libopus is built from source) and the development files
of GTK ≥ 4.16, libadwaita ≥ 1.6 and PipeWire ≥ 0.3.49.

## Testing

```sh
cargo test --workspace
```

The session integration tests start a local `mumble-server` if one is on
`PATH` (it is in the dev shell), and are skipped otherwise.

For manual testing, `crates/brabbel-audio/examples/` has a `bot` that joins
a channel and talks a tone in bursts, and a `loopback` example that lets
you hear yourself through the server.
