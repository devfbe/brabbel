# Everyday features: identity, reconnect, per-user audio, notifications and a tidier channel tree

- Date: 2026-12-15
- Status: Draft
- Mockups: see "Look"

## Intent

brabbel 0.1.0 works, but a few things make it hard to use as the only Mumble
client day to day:

- Servers do not recognise you, because brabbel has its own certificate and
  cannot register or take over the identity of the official client.
- A short network hiccup throws you back to the server list.
- You cannot turn a loud or annoying person down, or mute them just for you.
- Nothing tells you about a private message while the window is in the
  background, and closing the window ends the call.
- On real servers the channel tree is mostly empty channels. On
  mumble.coding4.coffee there are about 120 channels up to 8 levels deep,
  but only 12 people, in 6 channels. Finding where people are means
  scrolling through empties. Channel descriptions (often with a picture)
  are not shown at all.

The goal is that the owner can replace the official client with brabbel on
servers like that one.

## Look

The owner looked at HTML mockups and chose:

- direction **A** ("Feinschliff") in
  [`2026-12-15-mockups/look-and-features.html`](2026-12-15-mockups/look-and-features.html),
  which also has the user card, reconnect banner, notification, tray menu,
  notification settings and identity page;
- channel list variant **1** ("Baum, aber aufgeräumt") and info card **I** in
  [`2026-12-15-mockups/channel-list.html`](2026-12-15-mockups/channel-list.html).

The mockups are HTML fragments for a brainstorming viewer; opened directly in
a browser they lack some frame styling but stay readable. They show layout and
mood. Where they and this text disagree, this text wins (for example, the
mockups show a "Reply" button on notifications and "+4 more" in the tree,
both dropped below).

## Goals

1. **Identity**: see your identity, export it, import one (explicitly, from
   the official client or from a file), and register on a server.
2. **Reconnect** automatically after the connection is lost.
3. **Per-user audio**: volume (0–200 %) and local mute per user, and hiding a
   user's chat messages, remembered across sessions.
4. **Notifications and tray**: desktop notifications for private messages and
   mentions, a tray icon, and keeping the call alive when the window is
   closed.
5. **Look A**: coloured initial avatars, a pulsing ring while someone talks,
   small status icons.
6. **Tidy channel tree** (mockup variant 1) with per-subtree people counts and
   collapsed empty branches.
7. **Channel info card** with description and picture, opened from an ℹ
   button; fetching long descriptions and user comments from the server.

## Non-goals

- The other mockup directions (stage tiles, brand-coloured bubbles), quick
  jump (Ctrl+K), a channel search field.
- Inline reply from a notification (`GNotification` cannot do it).
- User avatars (textures), ACL or channel editing, audio device selection,
  echo cancellation.
- Importing settings other than the certificate from the official client.

## Anti-goals

These would make the work a failure even if it technically works:

- Importing the official client's certificate without an explicit user
  action, or replacing an identity without a backup.
- Sending anything to a server the user did not ask for (registration is
  always confirmed in a dialog).
- Loading remote images (unchanged from the chat work: only `data:` URIs).
- Notification spam: by default only private messages and mentions, and only
  while the window is not focused.
- Breaking existing configs: every new config field has a serde default.

## Constraints

- GTK 4.16 / libadwaita 1.6 APIs only (as in the rest of the app); gtk4-rs
  without relm4 (ADR 0010).
- Conventional Commits, one logical change per commit, every commit compiles,
  `cargo clippy --workspace --all-targets -D warnings` and all tests pass.
- Each new decision with lasting consequences gets an ADR in `docs/adr/`
  (next free number is 0012).
- Flatpak builds must keep working; new sandbox permissions only where named
  below.
- Received HTML (descriptions, comments) goes through the existing
  `rich_text` renderer and `image` decoder, never anything else.

## Approaches considered

The owner asked for the work to be built by subagents and left the technical
approach to me. The choices below are my calls, with the alternatives I
dropped.

- **Tray**: StatusNotifierItem through the `ksni` crate (pure Rust D-Bus).
  Works on KDE and most other desktops, on GNOME only with the AppIndicator
  extension. Dropped: `libappindicator` (C library, GTK3 based) and no tray at
  all (the owner wants it).
- **Notifications**: `gio::Notification` sent through the application. It uses
  the notification portal inside Flatpak and `org.freedesktop.Notifications`
  outside. Dropped: `notify-rust` (bypasses the portal).
- **PKCS#12**: the pure-Rust `p12-keystore` crate if it reads the legacy
  encryption the official client writes (PBE-SHA1-3DES for the key,
  RC2-40 for certificates); otherwise the `openssl` crate. The builder
  checks this first (see "Left to the builder").
- **Reconnect**: in the UI layer, which already owns the connection
  lifecycle. Dropped: inside `brabbel-session` (it would need to replay UI
  state such as the joined channel and has no view of user intent).

## The design

### 1. Identity (goal 1)

**Where**: a new "Identity" page in Preferences, and a "Register on this
server…" entry in the session header menu.

**Identity page** (see mockup):

- An identicon: a 5×5 horizontally mirrored grid, cells and two colours
  derived from the certificate's SHA-256 fingerprint. Same identity, same
  picture on every device.
- The fingerprint grouped in blocks of 4 hex digits, the key type (RSA,
  ECDSA), the common name, the creation date and where it came from
  (generated, imported from Mumble, imported from file).
- Buttons "Export…" and "Import ▾" (menu: "From the Mumble client", "From a
  file (.p12, .pfx, .pem)…").
- A list of backups (see below) with "Restore" per entry.

**Export** writes PKCS#12 (`.p12`) with an optional password, readable by the
official client's certificate wizard.

**Import from the Mumble client** reads
`$XDG_CONFIG_HOME/Mumble/Mumble/mumble_settings.json`, key `certificate`:
base64 of a DER PKCS#12 with an empty password (checked on the owner's
machine: a string of 3208 characters decoding to a DER SEQUENCE). Mumble
releases before 1.5 store it in `Mumble.conf`; that is out of scope, and the
dialog says "No Mumble 1.5 certificate found" in that case.

Inside Flatpak the file is not readable. There the entry opens the file
chooser in `~/.config/Mumble/Mumble/` instead (the portal grants access to
the chosen file); no new permission.

**Import from a file**: PKCS#12 (asks for a password if the empty one fails)
or PEM with certificate and private key.

**Every import** shows a confirmation dialog with the new identity's
identicon, common name and fingerprint, and the warning that it replaces the
current identity, which is kept as a backup. On confirm:

1. The current `identity.pem` is copied to
   `$XDG_DATA_HOME/brabbel/identity-backups/<UTC timestamp>.pem` (mode 0600).
2. The new identity is written to `identity.pem` (0600, atomic replace).
3. Metadata (source, import date) is kept in `identity.toml` next to it.
4. If connected, a toast offers "Reconnect now" (the identity is used from
   the next connection on).

RSA keys from the official client must work with rustls client auth; the
existing `Identity` keeps cert and key as PEM, so only the parsing changes.

**Register on this server**: shown when the own user has no `user_id`.
A dialog explains that the name becomes reserved for this identity on this
server and that losing the identity loses the registration (with a link to
Export). On confirm the client sends `UserState { session: own, user_id: 0 }`.
The server answers with a `UserState` carrying the new `user_id` (toast
"Registered as <name>") or `PermissionDenied` (toast with the reason).

### 2. Reconnect (goal 2)

**When**: a `Disconnected(Err(_))` arrives for a session that had reached
`Connected`, and the error is transient. The session crate decides that with
a new `SessionError::is_transient()`:

- transient: `ConnectionLost`, `Timeout`, `Connect`, `Resolve`, and TLS
  failures caused by I/O (connection reset or closed during the handshake);
- not transient: every other TLS failure (including the server rejecting
  the client certificate), `TlsSetup`, `Protocol`, `Kicked` (kick or ban),
  `Rejected`, `UntrustedCertificate`, `ServerTooOld`.

To make that distinction, `Tls(String)` is split so that I/O-caused handshake
failures get their own variant (for example `TlsIo(String)`). This is part
of step 1 of the work split. The user's own disconnect never reconnects.

**How**: delays of 1, 2, 4, 8, 16, 30, 30, … seconds, without a limit until
the user cancels. When `gio::NetworkMonitor` reports the network as
available again, the next attempt starts at once.

**While waiting** (see mockup): the session page stays, with an
`adw::Banner` "Connection lost. Reconnecting in N s … (attempt M)" and the
buttons "Now" and "Cancel". The tree is greyed out, the chat stays readable
(all conversations kept), the composer and voice controls are insensitive,
the audio engine is stopped. "Cancel" returns to the server list.

**After success**: rejoin the previous channel if it still exists, restore
self-mute and self-deaf, keep the chat history, toast "Back in <channel>".
Private conversations whose user is gone stay readable but cannot send, as
today.

If a reconnect attempt fails with one of the "never" errors (say, a
password change), stop retrying and handle the error as a normal
disconnect does today.

### 3. Per-user audio (goal 3)

**User card** (see mockup): clicking a user row opens a popover instead of
directly opening a private chat. It shows:

- avatar, name, "registered" tag, the channel;
- the user's comment, rendered rich (fetched on demand, see goal 7);
- "Volume for you": a slider 0–200 % with a mark at 100 %;
- "Mute for me" and "Hide chat messages" switches;
- buttons "Message" (opens the private chat as before) and nothing else.

For the own user the card shows the comment only, no audio controls.

**Audio**: the playback mixer gets a per-session gain (0.0–2.0) and a mute
flag, set through `AudioControls` (no locking on the real-time path beyond
what the mixer already does). Gains above 1.0 must not wrap or clip harshly:
the mixer already limits the sum; keep that limiter after the gain.

**Hide chat messages**: messages from that user are dropped in the UI (both
channel and private), with no notice.

**Persistence**: keyed by the user's certificate hash (`UserState.hash`), in
the config as `[user_prefs.<hash>] volume = 0.6, muted = true,
hide_messages = false`. Users without a hash (no certificate) get the
settings for this session only. The store crate's tests cover loading old
configs without the section.

**Tree icons**: volume not 100 % shows "🔉 60 %"-style text, local mute a
muted-speaker icon, hidden messages a crossed bubble.

### 4. Notifications, tray and background (goal 4)

**Notifications** via `gio::Notification`:

- Private messages: title = sender, body = plain text of the message
  (images replaced by "[picture]"), max 200 characters.
- Mentions: a channel message containing the own name as a whole word,
  case-insensitive.
- Optional: every channel message; someone joining the own channel.
- Default: only while the window is not active (switch to change).
- One notification id per conversation, so new messages replace the old
  one. Clicking it presents the window and selects the conversation
  (app action `app.open-conversation` with the target as parameter).

**Preferences** (new "Notifications" group): the switches from the mockup:
keep running when closed, private messages, mentions, every channel message,
joins, only while not focused.

**Tray** via `ksni`:

- Icon: the app icon; overlay icon for muted (`microphone-disabled-symbolic`)
  and status `NeedsAttention` while there are unread private messages.
- Tooltip: server and channel.
- Menu: "<server> · <channel>" (insensitive), "Show brabbel", "Mute
  microphone" (check), "Deafen" (check), separator, "Disconnect", "Quit".
- Activate (left click) toggles the window.
- The tray exists only while connected.
- The `ksni` service runs on its own thread; it talks to the GTK side
  through a `glib` channel, never touching widgets directly.
- Flatpak: add `--talk-name=org.kde.StatusNotifierWatcher`.

**Background**: when "Keep running when the window is closed" is on (the
default) and a session is connected, closing the window hides it and the
application holds itself alive; the call continues. Launching brabbel again
or "Show brabbel" presents it. When not connected, closing quits as today.
"Quit" in the tray or the app menu disconnects and quits.

"Connected" includes the reconnect wait: the tray stays (tooltip and menu
header say "Reconnecting …") and the window stays hidden.

When the session ends for good while the window is hidden (kick, ban, a
reconnect stopped by a non-transient error, or "Disconnect" in the tray),
brabbel releases its hold, removes the tray and presents the window on the
server list, with the reason shown there as today. For a kick, ban or
stopped reconnect it also sends a notification with the reason, since the
user may not be looking.

### 5. Look A (goal 5)

- **Avatars**: a circle with the first letter of the name, colour picked from
  the GNOME palette (10 colours) by a stable hash of the name. 20 px in the
  tree, 32 px in the user card and chat.
- **Talking**: a green ring around the avatar with a CSS pulse animation,
  replacing today's icon colour change.
- **Status icons** at the end of the user row: self-muted, self-deafened,
  server-muted, local volume/mute/hidden (goal 3), has comment.
- Chat messages get the sender's avatar to the left.

### 6. Tidy channel tree (goal 6, mockup variant 1)

- Every channel row shows a green badge with the number of people in its
  whole subtree, when not zero.
- A channel is expanded by default if its subtree contains people or the
  own user; otherwise collapsed. Clicking the disclosure triangle toggles
  it; manual choices last for the session.
- A collapsed channel with children shows "· N channels" after its name.
- Two or more adjacent sibling channels whose subtrees are empty are folded
  into one row "▸ N empty channels"; clicking it unfolds them for the
  session.
- A filter switch at the top, "All" / "With people", remembered in the
  config, default "All". "With people" hides every channel whose subtree is
  empty, except the root and the own channel.
- Linked channels show a link icon; channels with a user limit show
  "n/max".
- Users are always shown in full; no "+N more".
- A single click on a channel row joins it, as today. The disclosure
  triangle, the ℹ button and the "N empty channels" row are separate
  click targets that never join.

The tree stays a `gtk::ListBox` rebuilt from the model (as today) unless the
builder finds the rebuild too slow at ~120 channels; then a
`gtk::TreeListModel` is acceptable.

### 7. Channel info card and blobs (goal 7)

**Blobs**: Mumble servers send descriptions and comments over 128 bytes only
as a hash (`ChannelState.description_hash`, `UserState.comment_hash`). The
session crate:

- keeps `description_hash` / `comment_hash` and the certificate `hash` in the
  model (`Channel`, `User`);
- adds `Command::RequestBlob { channels: Vec<u32>, users: Vec<u32> }`, sent
  as `RequestBlob { channel_description, session_comment }`;
- merges the answering `ChannelState` / `UserState` as usual.

The UI requests a blob when it needs it (info card or user card opened) and
caches by hash for the session.

**Info card** (popover on the ℹ button, shown on channels with a description
or description hash):

- If the description contains a picture, the first one is the header
  image (cover-fit, 120 px high), with the channel name over it. Without a
  picture, a plain header.
- The rest of the description rendered with `rich_text` below.
- Chips: path ("socializing › weltraum"), people count, linked channels,
  user limit.
- Buttons "Join channel" and "Copy link" (`mumble://host:port/path`).
- While the blob loads, a spinner in place of the text.

## Work split (for the plan)

The plan should keep shared files (`ui/mod.rs`, `ui/session.rs`, session
model) from being edited by two subagents at the same time. Suggested order:

1. Session crate: model hashes, `RequestBlob`, registration command,
   `SessionError::is_transient()` and the TLS error split.
2. In parallel: audio per-user gain/mute; identity import/export in the
   store and session crates; tray and notification plumbing (no UI wiring).
3. UI, one at a time: look A + tidy tree + info card; user card; reconnect;
   identity page and register; notifications, tray and background wiring.

## Left to the builder

- Whether `p12-keystore` reads the official client's PKCS#12 (generate a test
  file with `openssl pkcs12 -export -legacy` with an empty password); if not,
  use `openssl`.
- Exact widget structure, CSS, icon names, the identicon colour palette.
- Whether to use `ksni`'s blocking or async API.
- Test design, including a fake `StatusNotifierWatcher` if useful.
- ADR texts for: identity import/export and registration, reconnect policy,
  tray and background, blob fetching.
