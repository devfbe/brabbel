# brabbel

A Mumble client for the Linux desktop, written in Rust.

- Mumble servers 1.5 and newer only, Opus only
- PipeWire native audio, voice activation, noise suppression
- GTK4 + libadwaita user interface

See [`docs/prd/0001-brabbel-v1.md`](docs/prd/0001-brabbel-v1.md) for scope
and [`docs/adr/`](docs/adr/) for architecture decisions.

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
`PATH` (`nix shell nixpkgs#murmur`), and are skipped otherwise.
