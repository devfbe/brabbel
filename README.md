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

| Saved servers | Trust on first use |
|---|---|
| ![Server list](docs/screenshots/servers.png) | ![Certificate trust dialog](docs/screenshots/trust.png) |
| **Voice and automatic gain** | **Microphone and output** |
| ![Voice activation, noise suppression and automatic gain settings](docs/screenshots/voice.png) | ![Audio device choice in Preferences](docs/screenshots/devices.png) |

## Features

- **Voice**: Opus over encrypted UDP (OCB2-AES128, compatible with Mumble),
  falls back to TCP tunnelling when UDP is blocked
- **Voice activation** with RNNoise noise suppression and a level meter
  that shows when others can hear you, or **push-to-talk** with a global
  shortcut (through the desktop portal, so it works on Wayland) and an
  on-screen talk button
- **PipeWire native** capture and playback, with a jitter buffer and packet
  loss concealment per speaker
- **Device choice**: Preferences → Audio ("Microphone" and "Output", or
  "Devices…" in the session's audio popover) applies at once, also during
  a call. The choice is remembered by device, so a Bluetooth headset that
  changes its profile is still recognised. If the device disappears for
  more than about 2 s, brabbel falls back to the system default and says so,
  and switches back when the device returns
- **Automatic gain** ("Automatic Gain" in the audio popover, on by default)
  raises a quiet microphone toward a steady speaking level. It adapts while
  you speak and does not raise the gain while you are silent; "Maximum
  Amplification" (0–30 dB, default 20 dB) limits it. The meter and the
  voice-activation threshold see the level before the gain
- **Channel tree** with live talking indicators, mute and deafen state;
  click a channel to join it. Avatars get a talking ring, branches show
  how many people are in them, empty branches collapse to "· N channels"
  and runs of empty channels are folded. A filter switches between "All"
  and "With people", and the ℹ button opens a channel info card with its
  header image, description and links to copy
- **`mumble://` links** open in brabbel, from the browser, other apps and
  brabbel's own chat: it connects to the server and joins the linked
  channel. A server that is not saved yet opens a filled-in "Add Server"
  dialog first, and a link to another server asks before leaving the
  current one. Links from outside brabbel also ask before they connect to a
  saved server or move you to another channel (see
  [Opening mumble:// links](#opening-mumble-links))
- **Per-user audio**: click a user for a card with volume (0–200 %),
  "Mute for me" and "Hide chat messages". The settings are remembered by
  certificate, so they survive a name change; users without a certificate
  get session-only settings
- **Automatic reconnect** with backoff (1 s up to 30 s): a banner offers
  "Now" and "Cancel", and brabbel rejoins your channel and
  restores mute and deafen. It stops on errors that retrying cannot fix,
  such as a wrong password or a ban
- **Notifications** for private messages and mentions by default, optional
  for every channel message and for people joining or leaving your channel,
  by default only while the window is not focused; a **tray icon** and
  **keep running when the window is closed** keep a call going in the
  background
- **Join and leave sounds**: two marimba notes going up when someone enters
  your channel and down when someone leaves; can be turned off in
  Preferences → Notifications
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
- **Identity**: Preferences (Ctrl+,) → Identity shows your certificate as
  an identicon with its fingerprint. You can export it as `.p12`
  (optionally with a password) and import one from the official Mumble
  client or from a `.p12`, `.pfx` or `.pem` file. Every replacement asks
  first and keeps a backup that you can restore. "Register on this
  server…" in the session menu registers your name with your certificate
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

### Packages

Every [release](https://github.com/devfbe/brabbel/releases) has a Debian
package, an RPM and a Flatpak bundle for x86_64. Builds of the latest
`main` are attached to the [CI runs](https://github.com/devfbe/brabbel/actions)
as artifacts.

```sh
# Debian 13 (trixie) and newer
sudo apt install ./brabbel_0.3.0-1_amd64.deb

# Fedora 45 and newer
sudo dnf install ./brabbel-0.3.0-1.x86_64.rpm

# Flatpak: the GNOME runtime comes from Flathub
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./brabbel-x86_64.flatpak
flatpak run io.github.devfbe.Brabbel
```

The `.deb` is built on Debian 13 and the `.rpm` on Fedora 45 and depend on
the GTK, libadwaita and PipeWire versions there, so they may not install on
older releases. Use the Flatpak there.

### From source

With Nix (flakes enabled):

```sh
nix run            # build and start the app
nix develop        # shell with all build and test dependencies
cargo run --release
```

Without Nix you need Rust ≥ 1.92, `pkg-config`, `clang` (for
bindgen) and the development files of GTK ≥ 4.16, libadwaita ≥ 1.6,
PipeWire ≥ 0.3.49 and libopus (`libopus-dev` on Debian, `opus-devel` on
Fedora). Without libopus the build falls back to a bundled copy, which needs
`cmake`.

### Building the packages

The packages are built by [`.github/workflows/ci.yml`](.github/workflows/ci.yml);
the steps there also work locally. In short, from the repository root:

```sh
# .deb, with cargo-deb and dpkg-dev installed
cargo deb -p brabbel

# .rpm, with cargo-generate-rpm (and rpm-build for dependency detection)
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release -p brabbel
cargo generate-rpm -p crates/brabbel

# Flatpak: generate the offline cargo sources from Cargo.lock with
# flatpak-cargo-generator (from flatpak-builder-tools), then build
python3 flatpak-cargo-generator.py Cargo.lock -o build-aux/flatpak/cargo-sources.json
flatpak-builder --user --install-deps-from=flathub --force-clean \
  --repo=repo build-dir build-aux/flatpak/io.github.devfbe.Brabbel.yml
flatpak build-bundle repo brabbel-x86_64.flatpak io.github.devfbe.Brabbel
```

## Using your Mumble identity

Servers recognise a registered user by certificate, so to keep a name you
registered with the official Mumble client, import its certificate:

1. Open Preferences (Ctrl+,) → Identity → Import → From the Mumble Client.
   brabbel reads the official client's settings only when you click this.
2. Confirm the replacement. Your current identity is saved as a backup
   first and can be restored on the same page.

In the Flatpak the sandbox hides the official client's files, so brabbel
opens a file chooser titled "Choose the Mumble Settings File" in
`~/.config/Mumble/Mumble`; select `mumble_settings.json` there. This is
a different file from the `.p12` that Import → From a File… takes, which you
use if you exported the certificate from Mumble instead.

If a server refuses a registered name because the certificate differs,
brabbel explains it and offers this import. Nothing is sent to a server
before you confirm.

## Opening mumble:// links

The packages register brabbel for `mumble://` links. If the official Mumble
client is installed too, the desktop may keep opening links there; make
brabbel the default with

```sh
xdg-mime default io.github.devfbe.Brabbel.desktop x-scheme-handler/mumble
```

A link names a server, optionally a channel path and a user name, for example
`mumble://alice@example.org:64738/Games/Among%20Us`. A link to a server that is
not in your list opens "Add Server" filled in from the link; nothing connects
before you add it. For a saved server, a link from outside brabbel asks
"Connect to Server?", and on the server you are connected to it asks "Join
Channel?", because with voice activation your microphone is open as soon as
you arrive. The questions name the server as it is saved in your list, never
by the name the link claims. Links clicked in brabbel's own chat, channel
descriptions and comments connect or move you without asking. The reasoning
is in [ADR 0017](docs/adr/0017-mumble-links.md).

## Tray icon

The tray icon shows whether you are heard, even with the window closed: green
while the microphone sends, grey while it is open and quiet, red when muted or
deafened, and a blue dot for unread private messages.

The tray icon uses the StatusNotifierItem protocol. KDE Plasma shows it out of the
box. On GNOME it needs the AppIndicator extension, otherwise brabbel runs
without a tray icon. Without a tray icon, closing the window disconnects and
quits as before, even with "Keep running when the window is closed" on, since
nothing could bring the window back. The
Flatpak already has the permission
`--talk-name=org.kde.StatusNotifierWatcher`; if you build your own
manifest, add it.

## Files

| path | contents |
|---|---|
| `$XDG_CONFIG_HOME/brabbel/config.toml` | saved servers, audio, notification and per-user settings |
| `$XDG_DATA_HOME/brabbel/identity.pem` | your client certificate and key |
| `$XDG_DATA_HOME/brabbel/identity.toml` | where the identity came from |
| `$XDG_DATA_HOME/brabbel/identity-backups/` | replaced identities, with their private keys |
| `$XDG_DATA_HOME/brabbel/known_servers.toml` | pinned server certificates |

In the Flatpak, `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME` are
`~/.var/app/io.github.devfbe.Brabbel/config` and `…/data`.

Back up `identity.pem` or use Export in Preferences: servers recognise
registered users by this certificate. Replaced identities are kept as
backups next to it.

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
