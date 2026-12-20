# ADR 0018: Link the system libopus

- Status: Accepted
- Date: 2026-12-20

## Context

brabbel used the `opus` crate 0.4, whose `opusic-sys` builds a bundled
libopus with cmake by default. A dependent crate cannot turn that default
off, and environment variables do not either. Every build compiled libopus
again, the packages carried a private copy instead of the distribution's
patched one, and Linux distributions (nixpkgs, Debian, Fedora) expect
packages to link the system library.

Writing our own bindings is not an option: `unsafe` is forbidden in the
workspace.

## Decision

brabbel-audio depends on `opus2` 0.4 under the name `opus`, with only the
`backend-libopus` feature. `opus2` is a fork of `opus` 0.4 with the same
API, so no code changes. Its `libopus_sys` looks for libopus through
pkg-config first and links it dynamically; only when none is found does it
build its vendored copy with cmake.

The Nix flake puts `libopus` in `buildInputs` and has no cmake, so a build
that misses the system library fails instead of silently bundling. The CI
images install `libopus-dev` (Debian) and `opus-devel` (Fedora); the
Flatpak uses the libopus of the GNOME runtime.

## Consequences

- The `.deb` and `.rpm` depend on the distribution's libopus package
  (`$auto` dependency detection picks it up).
- brabbel uses whatever libopus version the system has (1.6 on current
  nixpkgs). The wire format is stable across versions, so interoperability
  with other clients does not depend on it.
- `opus2` is younger and has fewer users than `opus`; if it is abandoned,
  switching back costs a line in `Cargo.toml`.
