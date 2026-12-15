# Everyday Features Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Identity import/export and registration, automatic reconnect, per-user volume and mute, notifications with tray and background mode, look A, a tidy channel tree and a channel info card for brabbel.

**Architecture:** Protocol and model changes live in `brabbel-session`, per-user gain in the `brabbel-audio` mixer, persistence in `crates/brabbel/src/store.rs`. Pure logic (tree layout, backoff, identicon, notification text) gets its own GTK-free module with unit tests; widgets render its output. `ui/mod.rs` (`App`) stays the only place that connects session, audio and widgets.

**Tech Stack:** Rust 2024, gtk4-rs 0.11 (v4_16), libadwaita 0.9 (v1_6), tokio, rustls, `ksni` (tray), `x509-parser`, `p12-keystore` (fallback `openssl`).

**Spec:** `docs/superpowers/specs/2026-12-15-everyday-features-design.md` (mockups in `docs/superpowers/specs/2026-12-15-mockups/`). Read the spec section named in each task before starting it.

## Global Constraints

- GTK 4.16 / libadwaita 1.6 APIs only; gtk4-rs without relm4 (ADR 0010).
- Conventional Commits, one logical change per commit, every commit compiles; each commit message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Before every commit: `nix develop -c cargo fmt --all`, `nix develop -c cargo clippy --workspace --all-targets --locked -- -D warnings`, `nix develop -c cargo test --workspace --locked` all pass.
- Code, comments and docs in English; UI strings in English.
- Every new config field has a serde default; configs written by 0.1.0 must still load.
- Received HTML (descriptions, comments) only through `crate::rich_text` and `crate::image`; never load remote images.
- The official client's certificate is only read after an explicit user action; every identity replacement writes a backup first.
- Nothing is sent to a server without a user action (registration only after the confirm dialog).
- New ADRs start at `docs/adr/0012-…` and follow `docs/adr/0000-template.md`.
- Flatpak: the only new permission is `--talk-name=org.kde.StatusNotifierWatcher` in `build-aux/flatpak/io.github.devfbe.Brabbel.yml`.
- Never push, tag or open PRs.

## Review Focus

1. **Hostile blobs**: a channel description or comment of several MB, with many `data:` images or deep nesting, must render through `rich_text` without freezing; the info card picks at most one header image. Test in Task 9.
2. **Broken imports**: wrong password, corrupt PKCS#12, a file with a certificate but no key, a PEM with two certificates: clear error, `identity.pem` untouched, no backup written. Tests in Tasks 4 and 5.
3. **Stale reconnects**: the user cancels, connects elsewhere or quits while a retry timer runs; the old timer must not start a connection. Test in Task 11.
4. **Users without certificate / same name**: preferences are keyed only by certificate hash; a user without hash gets session-only settings and never inherits another user's settings by name. Test in Task 10.
5. **The own channel is never hidden**: with filter "With people", inside a folded run of empty channels, or below a collapsed channel, the own user's channel and its path stay visible. Test in Task 8.

---

## Phase 1: foundations (sequential)

### Task 1: Session model hashes, blob requests and self-registration

Spec: sections 1 ("Register on this server") and 7 ("Blobs").

**Files:**
- Modify: `crates/brabbel-session/src/model.rs` (`Channel`, `User`, `apply_channel_state`, `apply_user_state`)
- Modify: `crates/brabbel-session/src/lib.rs` (`Command`)
- Modify: `crates/brabbel-session/src/connection.rs` (`handle_command`)
- Test: unit tests in `model.rs`, integration test in `crates/brabbel-session/tests/server.rs`

**Interfaces:**
- Produces:
  - `Channel.description_hash: Option<Vec<u8>>`
  - `User.comment_hash: Option<Vec<u8>>`, `User.hash: Option<String>` (certificate hash, lowercase hex as sent)
  - `Command::RequestBlob { channels: Vec<u32>, users: Vec<u32> }` → `tcp::RequestBlob { channel_description, session_comment }`
  - `Command::Register` → `tcp::UserState { session: Some(own), user_id: Some(0), .. }`
  - `Channel::description_pending(&self) -> bool` (hash known, text empty); `User::comment_pending(&self) -> bool`

- [ ] **Step 1: Write failing model tests** in `model.rs`:
  - `description_hash_is_kept_and_cleared_text_on_change`: apply `ChannelState { description_hash: Some(h1) }` → `description_pending()`; apply `description: Some("x")` → text "x", not pending; apply `description_hash: Some(h2)` (different) → text cleared, pending again; apply the same `h2` again → text kept.
  - `comment_and_cert_hash_are_tracked`: same pattern for `comment_hash`/`comment`, plus `hash: Some("ab12")` → `user.hash == Some("ab12")`.
- [ ] **Step 2:** Run `nix develop -c cargo test -p brabbel-session model` → FAIL (fields missing).
- [ ] **Step 3:** Implement the fields and merging. A new hash that differs from the stored one clears the stored text; a message carrying text keeps the hash.
- [ ] **Step 4:** Run the model tests → PASS.
- [ ] **Step 5: Write failing integration tests** in `tests/server.rs`, using the existing murmur harness:
  - `long_channel_description_is_fetched_on_request`: put a channel with a 300-byte description in the test server (the same way the harness creates channels; if it cannot set descriptions, set it through the SQLite db the harness writes). After connect, assert the channel has `description_pending()`; send `Command::RequestBlob { channels: vec![id], users: vec![] }`; assert a `ChannelUpdated` arrives with the full 300-byte text.
  - `registering_assigns_a_user_id`: connect with an identity, send `Command::Register`, assert a `UserUpdated` for the own session with `user_id.is_some()`. If the default murmur ACL denies self-registration, grant it in the harness config and note that in the test.
- [ ] **Step 6:** Implement the two commands in `handle_command`. Run `nix develop -c cargo test -p brabbel-session` → PASS.
- [ ] **Step 7:** Commit `feat(session): track blob and certificate hashes, request blobs, self-register`.

### Task 2: Classify transient session errors

Spec: section 2 ("When").

**Files:**
- Modify: `crates/brabbel-session/src/error.rs`, `crates/brabbel-session/src/connection.rs` (`handshake_error`)

**Interfaces:**
- Produces: `SessionError::TlsIo(String)`; `SessionError::is_transient(&self) -> bool`.

- [ ] **Step 1: Write failing tests** in `error.rs`: `transient_errors` asserts `is_transient()` is true for `ConnectionLost`, `Timeout`, `Connect`, `Resolve`, `TlsIo` and false for `Tls`, `TlsSetup`, `Protocol`, `Kicked { ban: false }`, `Kicked { ban: true }`, `Rejected`, `UntrustedCertificate`, `ServerTooOld`.
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3:** Add the variant and method. In `handshake_error`, map an `io::Error` whose kind is `ConnectionReset`, `ConnectionAborted`, `UnexpectedEof`, `BrokenPipe` or `TimedOut` and that does not wrap a `rustls::Error` to `TlsIo`; everything else stays as today. Add a unit test `handshake_io_errors_are_tls_io` for that mapping.
- [ ] **Step 4:** Run `nix develop -c cargo test -p brabbel-session` → PASS. Check `crates/brabbel/src/ui/mod.rs` still compiles (exhaustive matches).
- [ ] **Step 5:** Commit `feat(session): tell transient connection errors apart`.

### Task 3: Config sections for the new features

Spec: sections 3 ("Persistence"), 4 ("Preferences"), 6 (filter).

**Files:**
- Modify: `crates/brabbel/src/store.rs`

**Interfaces:**
- Produces (all `#[serde(default)]`, `Clone, Debug, PartialEq, Serialize, Deserialize`):
  - `Config.notifications: NotificationSettings { keep_running: bool = true, private_messages: bool = true, mentions: bool = true, channel_messages: bool = false, joins: bool = false, only_unfocused: bool = true }`
  - `Config.tree_filter: TreeFilter` with `enum TreeFilter { #[default] All, WithPeople }` (serde `rename_all = "kebab-case"`)
  - `Config.user_prefs: BTreeMap<String, UserPrefs>` keyed by certificate hash; `UserPrefs { volume: f32 = 1.0, muted: bool = false, hide_messages: bool = false }`, `UserPrefs::is_default(&self) -> bool`
  - `Config::set_user_prefs(&mut self, hash: &str, prefs: UserPrefs)` removes the entry when `prefs.is_default()`.

- [ ] **Step 1: Write failing tests**: extend `config_roundtrip_and_defaults` with non-default values of all three sections; add `configs_from_0_1_0_still_load` (the TOML of the existing `configs_from_before_push_to_talk_still_load` plus an `[audio]` with `push_to_talk = true`) asserting the new sections are default; add `default_user_prefs_are_not_stored`.
- [ ] **Step 2:** Run `nix develop -c cargo test -p brabbel store` → FAIL.
- [ ] **Step 3:** Implement. Volume is clamped to 0.0..=2.0 on `set_user_prefs`.
- [ ] **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(store): add notification, tree filter and per-user settings`.

## Phase 2: independent building blocks (Tasks 4–7 may run in parallel worktrees; merge in order)

### Task 4: PKCS#12 and PEM identities

Spec: section 1 ("Export", "Import from a file"), "Left to the builder" (crate choice).

**Files:**
- Modify: `crates/brabbel-session/src/identity.rs`, `crates/brabbel-session/Cargo.toml`
- Create: `crates/brabbel-session/tests/fixtures/legacy-empty-password.p12`, `.../legacy-secret.p12` (password `secret`), `.../cert-only.p12`, `.../two-certs.pem`; a `README.md` in that folder with the exact `openssl` commands that made them (throwaway RSA 2048 keys, `openssl pkcs12 -export -legacy`).
- Create: `docs/adr/0012-identity-import-export-and-registration.md` (amends ADR 0008, which gets "amended by ADR 0012").

**Interfaces:**
- Consumes: existing `Identity { cert_pem, key_pem }`, `IdentityError`.
- Produces:
  - `Identity::from_pkcs12(der: &[u8], password: &str) -> Result<Identity, IdentityError>`
  - `Identity::to_pkcs12(&self, password: &str) -> Result<Vec<u8>, IdentityError>`
  - `Identity::from_pem(pem: &str) -> Result<Identity, IdentityError>` (cert + key in one file; replaces `store::split_identity`, which then calls it)
  - `Identity::details(&self) -> Result<IdentityDetails, IdentityError>` with `IdentityDetails { common_name: Option<String>, key_type: KeyType, not_before: std::time::SystemTime }`, `enum KeyType { Rsa, Ecdsa, Ed25519, Other }`
  - new `IdentityError` variants: `WrongPassword`, `NoKey`, `NoCertificate`, `Pkcs12(String)`, `Unsupported(String)`.

- [ ] **Step 1:** Create the fixtures with `nix shell nixpkgs#openssl -c openssl …` and write the README.
- [ ] **Step 2: Write failing tests** in `identity.rs`:
  - `legacy_pkcs12_with_empty_password_imports` (RSA, `details().key_type == Rsa`, fingerprint has 64 hex chars, `rustls_parts()` works)
  - `pkcs12_password_is_checked`: `legacy-secret.p12` with `""` → `WrongPassword`; with `"secret"` → Ok
  - `pkcs12_without_key_is_refused` → `NoKey`
  - `pkcs12_roundtrip`: generated identity → `to_pkcs12("pw")` → `from_pkcs12(.., "pw")` gives the same fingerprint
  - `pem_with_two_certificates_uses_the_leaf_and_keeps_the_chain_out`: decide and assert: the first certificate is the identity; `from_pem` succeeds
  - `garbage_is_refused` for `b"not a p12"` → `Pkcs12(_)`
- [ ] **Step 3:** Run `nix develop -c cargo test -p brabbel-session identity` → FAIL.
- [ ] **Step 4:** Implement with `p12-keystore` if it passes the legacy fixtures; otherwise switch to the `openssl` crate and say why in the ADR. Use `x509-parser` for `details`.
- [ ] **Step 5:** Run → PASS. Write the ADR (import is explicit, backups, PKCS#12 export for the official client, registration by `user_id: 0`).
- [ ] **Step 6:** Commit `feat(session): import and export identities as PKCS#12 and PEM` (ADR in the same commit).

### Task 5: Identity replacement, backups and the official client's file

Spec: section 1 ("Import from the Mumble client", "Every import").

**Files:**
- Modify: `crates/brabbel/src/store.rs`

**Interfaces:**
- Consumes: Task 4 (`Identity::from_pem`, `from_pkcs12`).
- Produces:
  - `enum IdentitySource { Generated, Mumble, File }` (serde kebab-case)
  - `struct IdentityMeta { source: IdentitySource, since: SystemTime }` in `$XDG_DATA_HOME/brabbel/identity.toml`
  - `Store::identity_meta(&self) -> IdentityMeta` (default `Generated` with the file's mtime)
  - `Store::replace_identity(&self, new: &Identity, source: IdentitySource) -> io::Result<IdentityBackup>`: copies the current `identity.pem` to `identity-backups/<UTC %Y%m%dT%H%M%SZ>.pem` (0600) first, then writes the new one atomically (0600) and the meta
  - `Store::identity_backups(&self) -> Vec<IdentityBackup>`, newest first; `IdentityBackup { path: PathBuf, created: SystemTime, fingerprint: String }`
  - `Store::restore_identity(&self, backup: &IdentityBackup) -> io::Result<IdentityBackup>` (backs up the current one too)
  - `fn mumble_settings_path() -> PathBuf` (`glib::user_config_dir()/Mumble/Mumble/mumble_settings.json`)
  - `fn read_mumble_certificate(path: &Path) -> Result<Identity, MumbleImportError>`; `MumbleImportError { NotFound, NoCertificate, Invalid(IdentityError) }` (thiserror; `NotFound` message: "No Mumble 1.5 certificate found")

- [ ] **Step 1: Write failing tests** (tempdir store):
  - `replacing_keeps_a_private_backup`: create identity A, replace with B → `identity.pem` is B, one backup with A's fingerprint, mode 0600 on both, meta source `File`
  - `restore_swaps_back_and_backs_up_the_current_one`
  - `failed_write_leaves_identity_untouched` (make `identity.pem`'s directory read-only after backup dir exists; expect `Err`, current identity still loads)
  - `mumble_settings_certificate_is_read`: JSON `{"certificate": "<base64 of legacy-empty-password.p12>", "audio": {}}` → Ok; `{}` → `NoCertificate`; missing file → `NotFound`; `"certificate": "!!"` → `Invalid`
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(store): replace identities with backups and read the official client's certificate`.

### Task 6: Per-user gain and local mute in the mixer

Spec: section 3 ("Audio").

**Files:**
- Modify: `crates/brabbel-audio/src/playback.rs` (`Mixer`, `Speaker::mix_into`), `crates/brabbel-audio/src/engine.rs` (`AudioControls`, playback worker)

**Interfaces:**
- Produces:
  - `AudioControls::set_user_gain(&self, session: u32, gain: f32)` (clamped 0.0..=2.0; 0.0 means locally muted), `AudioControls::clear_user_gains(&self)`
  - `Mixer::set_gain(&mut self, session: u32, gain: f32)`; the gain is kept for sessions that have not spoken yet and survives a speaker being dropped as idle.

- [ ] **Step 1: Write failing tests** in `playback.rs` using the existing `encode_stream` helper:
  - `user_gain_scales_the_output`: same stream mixed with gain 1.0 and 0.5; peak of the second is half of the first (±5 %)
  - `zero_gain_is_silent_but_still_reports_talking`
  - `gain_above_one_stays_within_full_scale`: gain 2.0 on a near-full-scale tone, every sample within -1.0..=1.0
  - `gain_set_before_first_packet_applies`
- [ ] **Step 2:** Run `nix develop -c cargo test -p brabbel-audio` → FAIL.
- [ ] **Step 3:** Implement: gain multiplies after the server `volume`, before the existing `soft_clip`. `AudioControls` keeps a `Mutex<HashMap<u32, f32>>` plus an `AtomicU64` generation; the playback worker copies the map into its `Mixer` only when the generation changed (no lock per frame).
- [ ] **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(audio): add per-user volume and local mute`.

### Task 7: Tray service and notification text helpers

Spec: section 4 ("Tray", "Notifications"), constraint on threads.

**Files:**
- Create: `crates/brabbel/src/tray.rs`, `crates/brabbel/src/notify.rs`
- Modify: `crates/brabbel/src/main.rs` (modules), `crates/brabbel/Cargo.toml`, `build-aux/flatpak/io.github.devfbe.Brabbel.yml` (finish-arg)
- Create: `docs/adr/0013-tray-notifications-and-background.md`

**Interfaces:**
- Produces:
  - `pub struct TrayState { pub header: String, pub muted: bool, pub deafened: bool, pub attention: bool }`
  - `pub enum TrayEvent { ToggleWindow, Show, SetMuted(bool), SetDeafened(bool), Disconnect, Quit }`
  - `pub struct Tray`; `Tray::start(state: TrayState, on_event: impl Fn(TrayEvent) + 'static) -> Tray` (events arrive on the GTK main loop via `async-channel` + `glib::spawn_future_local`; the ksni service runs off the main thread); `Tray::update(&self, state: TrayState)`; dropping `Tray` removes the icon. If no `StatusNotifierWatcher` exists, `start` still returns and logs once at info level.
  - `notify::notification_body(html: &str) -> String`: plain text via `crate::html::to_plain_text`, every image as `[picture]`, collapsed whitespace, at most 200 chars with `…`
  - `notify::mentions(text: &str, name: &str) -> bool`: whole word, case-insensitive, Unicode letters and digits count as word characters

- [ ] **Step 1: Write failing tests** in `notify.rs`:
  - `body_replaces_pictures_and_shortens`: `"<b>hi</b> <img src=\"data:image/png;base64,AAAA\"/> there"` → `"hi [picture] there"`; a 500-char text → 200 chars ending with `…`
  - `mentions_whole_words_only`: (`"hey Sam!"`, `"sam"`) true; (`"samstag"`, `"sam"`) false; (`"@sam:"`, `"sam"`) true; (`"Jürgen ok"`, `"jürgen"`) true; (`"xjürgen"`, `"jürgen"`) false; empty name → false
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement `notify.rs`. **Step 4:** Run → PASS.
- [ ] **Step 5:** Implement `tray.rs` with `ksni` (menu and icon per spec section 4; icon name `crate::APP_ID`, overlay `microphone-disabled-symbolic` when muted, status `NeedsAttention` when `attention`). Unit-test what does not need D-Bus: `menu_labels_follow_state` builds the ksni menu from a `TrayState` and checks the check states and the header text.
- [ ] **Step 6:** Add the Flatpak finish-arg, write ADR 0013 (ksni over libappindicator, GNotification over notify-rust, hold-on-close rule from the spec).
- [ ] **Step 7:** Commit `feat(ui): add a tray icon service and notification text helpers`.

## Phase 3: UI (sequential, in this order)

### Task 8: Tidy channel tree layout (pure logic)

Spec: section 6.

**Files:**
- Create: `crates/brabbel/src/ui/tree.rs` (no GTK types)

**Interfaces:**
- Consumes: `ServerModel`, `TreeFilter` (Task 3), `Channel::description_pending` (Task 1).
- Produces:
  - `pub struct TreeView<'a> { pub filter: TreeFilter, pub own: Option<u32>, pub expanded: &'a HashMap<u32, bool>, pub unfolded: &'a HashSet<u32> }` (`unfolded` holds the id of the first channel of an unfolded run)
  - `pub enum Row { Channel { id: u32, depth: usize, people: usize, own_here: bool, state: Expand, hidden_channels: usize, has_info: bool, linked: bool, limit: Option<(usize, u32)> }, User { session: u32, depth: usize }, Folded { first: u32, count: usize, depth: usize } }`
  - `pub enum Expand { Leaf, Expanded, Collapsed }`
  - `pub fn layout(model: &ServerModel, view: &TreeView) -> Vec<Row>`

Rules (from the spec): `people` counts the whole subtree; default expansion is "subtree has people or contains own"; `expanded` overrides; a collapsed channel with children reports `hidden_channels` = number of descendants; ≥2 adjacent siblings with empty subtrees and no own user fold into one `Folded` unless their first id is in `unfolded`; `WithPeople` drops every channel with an empty subtree except root and the own channel's path; users are always listed in full under expanded channels; order as `ServerModel::tree()` today.

- [ ] **Step 1: Write failing tests** with a fixture builder for the coding4.coffee shape (root; `afk` with 3 empty children; `Willkommensraum` with own user; `gaming` → `games` with 12 empty children and `Live` with 1 user; `socializing` → `weltraum` with 7 users, `kaminzimmer` 1, `wohnung` with 26 empty descendants; 3 empty top-level siblings `busy`, `coding`, `reading`):
  - `people_are_counted_per_subtree` (root 9+…; `socializing` = 8)
  - `empty_branches_collapse_and_report_their_size` (`games`: `Collapsed`, `hidden_channels == 12`)
  - `empty_siblings_fold` (`busy`, `coding`, `reading` → one `Folded { count: 3 }`); `unfolding_shows_them`
  - `manual_expansion_wins` (expand `games` → its 12 children appear, folded into one run)
  - `with_people_hides_empty_channels`
  - `own_channel_is_never_hidden` (Review Focus 5): own user moved into an otherwise empty channel inside the `busy`/`coding`/`reading` run, under a manually collapsed parent, and with `WithPeople`: the own channel row and its ancestors are present in all three cases
  - `single_empty_sibling_is_not_folded`
  - `cycles_and_orphans_do_not_loop` (a channel whose parent is missing is ignored as today)
- [ ] **Step 2:** Run `nix develop -c cargo test -p brabbel tree` → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Commit `feat(ui): lay out a tidy channel tree`.

### Task 9: Look A, tree rendering and the channel info card

Spec: sections 5, 6 (rendering, filter switch, single click), 7 (info card).

**Files:**
- Create: `crates/brabbel/src/ui/avatar.rs`, `crates/brabbel/src/ui/channel_info.rs`
- Modify: `crates/brabbel/src/ui/session.rs` (`rebuild_tree`, `add_channel`, `add_user`, row activation), `crates/brabbel/src/ui/chat.rs` (`message_row` gets the avatar), `crates/brabbel/src/ui/style.css`, `crates/brabbel/src/ui/mod.rs` (filter persistence, blob requests)
- Create: `docs/adr/0014-fetching-blobs.md`

**Interfaces:**
- Consumes: Task 8 `layout`, Task 1 `Command::RequestBlob`, `rich_text::render`, `image::texture`.
- Produces:
  - `avatar::color_index(name: &str) -> usize` (0..10, stable FNV-1a over the lowercased name); `avatar::avatar(name: &str, size: i32) -> gtk::Widget`; CSS classes `avatar`, `avatar-<n>`, `talking` (pulse keyframes)
  - `channel_info::split_header_image(html: &str) -> (Option<Vec<u8>>, String)`: the first `data:` image's bytes and the HTML without it
  - `channel_info::channel_link(host: &str, port: u16, path: &[&str]) -> String` (`mumble://host:port/a/b`, path segments percent-encoded)
  - `channel_info::show(parent: &impl IsA<gtk::Widget>, info: ChannelInfo, on_join: impl Fn() + 'static)`; `ChannelInfo { name, path: Vec<String>, people: usize, links: Vec<String>, limit: Option<(usize, u32)>, description: Option<String> /* None = still loading */ }`
  - `SessionAction::RequestChannelBlob(u32)`, `SessionAction::SetTreeFilter(TreeFilter)`, `SessionAction::ToggleChannel(u32)`, `SessionAction::Unfold(u32)`; `SessionPage::update_channel_info(id: u32, description: &str)` refreshes an open card
- [ ] **Step 1: Write failing tests**:
  - `avatar_colors_are_stable` (`color_index("sam") == color_index("SAM")`, values for 3 fixed names pinned after first run, all < 10)
  - `header_image_is_split_off` (description with two images: first returned, second stays in HTML)
  - `hostile_description_stays_bounded` (Review Focus 1): 3 MB of `<b>` nesting plus 50 images → `split_header_image` returns at most one image and finishes in < 1 s; `rich_text::render` on the rest completes
  - `channel_links_are_encoded` (`["socializing", "küche"]` → `mumble://h:64738/socializing/k%C3%BCche`)
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement the helpers. **Step 4:** Run → PASS.
- [ ] **Step 5:** Render the tree from `layout`: disclosure button (`ToggleChannel`), green people badge, `· N channels`, link icon, `n/max`, ℹ button when `has_info`, `Folded` rows (`Unfold`), avatars and status icons on users; filter switch "All / With people" at the top of the sidebar. Row activation joins only for channel rows; the buttons inside rows never activate the row. Expansion and unfold state live in `SessionPage` for the session. When an info card opens for a channel with `description_pending()`, request the blob; cache rendered descriptions by hash in `App` for the session.
- [ ] **Step 6:** Manual check in the Xvfb setup (see "Manual verification" below) with a 120-channel test server: tree matches the mockup variant 1, info card shows header image and text.
- [ ] **Step 7:** Write ADR 0014; commit `feat(ui): show avatars, a tidy channel tree and channel info cards`.

### Task 10: User card with per-user settings

Spec: section 3.

**Files:**
- Create: `crates/brabbel/src/ui/user_card.rs`
- Modify: `crates/brabbel/src/ui/session.rs` (user row click opens the card; icons for volume/mute/hidden), `crates/brabbel/src/ui/mod.rs`

**Interfaces:**
- Consumes: Task 3 `UserPrefs`, `Config::set_user_prefs`; Task 6 `AudioControls::set_user_gain`; Task 1 `User.hash`, `User::comment_pending`, `Command::RequestBlob`.
- Produces:
  - `pub struct UserPrefsBook` in `crates/brabbel/src/ui/user_prefs.rs` (pure): `fn new(saved: &BTreeMap<String, UserPrefs>) -> Self`, `fn get(&self, user: &User) -> UserPrefs`, `fn set(&mut self, user: &User, prefs: UserPrefs) -> Option<(String, UserPrefs)>` (returns the hash entry to persist, `None` for users without hash, whose settings stay in a per-session map keyed by session id)
  - `SessionAction::OpenUserCard(u32)`, `SessionAction::SetUserPrefs { session: u32, prefs: UserPrefs }`
- [ ] **Step 1: Write failing tests** for `UserPrefsBook` (Review Focus 4):
  - `prefs_follow_the_certificate_not_the_name` (user `bob` hash A muted; a new user `bob` with hash B → default)
  - `users_without_hash_get_session_only_prefs` (set returns `None`; `get` for the same session returns it; another session with the same name gets defaults)
  - `renamed_user_keeps_prefs` (same hash, new name)
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Build the popover per spec/mockup: avatar, name, "registered" tag, channel, rich comment (blob requested on open when pending), volume slider 0–200 % with a mark at 100 %, "Mute for me", "Hide chat messages", "Message". Own user: comment only. Apply prefs to `AudioControls` on every `UserUpdated` that brings a known hash and when the card changes; `clear_user_gains` on disconnect. Drop text messages from users with `hide_messages` before `chat` sees them. Tree shows `60 %`, muted-speaker icon, crossed bubble.
- [ ] **Step 6:** Manual check: bot talks, volume 50 % is audibly quieter on the test sink (`pw-record` level), mute silences, settings survive a reconnect.
- [ ] **Step 7:** Commit `feat(ui): add a user card with per-user volume, local mute and hidden messages`.

### Task 11: Automatic reconnect

Spec: section 2.

**Files:**
- Create: `crates/brabbel/src/ui/reconnect.rs`
- Modify: `crates/brabbel/src/ui/mod.rs` (`on_disconnected`, `connect`, `Connection`), `crates/brabbel/src/ui/session.rs` (banner, insensitive state)
- Create: `docs/adr/0015-automatic-reconnect.md`

**Interfaces:**
- Consumes: Task 2 `SessionError::is_transient`.
- Produces:
  - `pub struct Backoff { attempt: u32 }` with `Backoff::next_delay(&mut self) -> Duration` (1, 2, 4, 8, 16, 30, 30, … s) and `Backoff::attempt(&self) -> u32`
  - `pub struct Retry { pub generation: u64, pub backoff: Backoff, pub channel: Option<u32>, pub muted: bool, pub deafened: bool }`
  - `fn should_reconnect(was_connected: bool, user_initiated: bool, err: &SessionError) -> bool`
  - `SessionPage::show_reconnecting(&self, seconds: u32, attempt: u32)`, `SessionPage::hide_reconnecting(&self)`; `SessionAction::ReconnectNow`, `SessionAction::CancelReconnect`
- [ ] **Step 1: Write failing tests**: `backoff_sequence` (first 8 delays), `reconnect_only_after_transient_loss` (matrix over `was_connected`, `user_initiated`, error kinds), `stale_retry_is_ignored` (Review Focus 3: a `Retry` with generation 4 is not acted on when `App`'s generation is 5; test the pure check `Retry::is_current(&self, generation: u64) -> bool`).
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Wire it: keep the session page and the chat on a transient loss, stop the engine, show the `adw::Banner` with countdown ("Now", "Cancel"), grey the tree, make composer and voice controls insensitive; `gio::NetworkMonitor::default()` `network-changed` with `available == true` triggers the next attempt at once; on `Connected` rejoin `channel` if it still exists, restore mute/deaf, toast "Back in <channel>"; a non-transient error during retries ends like a normal disconnect. Any `connect`, `disconnect` or quit bumps the generation.
- [ ] **Step 6:** Manual check: kill and restart the test murmur while connected; banner counts down, reconnects, rejoins the channel; "Cancel" returns to the server list; restarting with a changed server password stops retrying with the password dialog.
- [ ] **Step 7:** Write ADR 0015; commit `feat(ui): reconnect automatically after a lost connection`.

### Task 12: Preferences, identity page and registration

Spec: section 1.

**Files:**
- Create: `crates/brabbel/src/ui/preferences.rs`, `crates/brabbel/src/ui/identicon.rs`
- Modify: `crates/brabbel/src/ui/server_list.rs` (main menu "Preferences", `win.preferences`, Ctrl+,), `crates/brabbel/src/ui/session.rs` (session header menu with "Register on this server…" and "Preferences"), `crates/brabbel/src/ui/mod.rs`, `crates/brabbel/src/ui/dialogs.rs` (confirm dialogs)

**Interfaces:**
- Consumes: Tasks 4 and 5 (`Identity::*`, `Store::replace_identity`, `identity_backups`, `restore_identity`, `identity_meta`, `read_mumble_certificate`, `mumble_settings_path`), Task 1 `Command::Register`.
- Produces:
  - `identicon::pattern(fingerprint_hex: &str) -> Identicon { cells: [[bool; 5]; 5], colors: [u8; 2] /* palette indices */ }` (columns 3–4 mirror 1–0)
  - `identicon::widget(fingerprint_hex: &str, size: i32) -> gtk::Widget` (`gtk::DrawingArea`)
  - `preferences::show(parent: &impl IsA<gtk::Widget>, app: &Rc<App>)` with pages "Identity" (this task) and "Notifications" (Task 13 adds it)
  - `App::identity_changed(&self, identity: Identity)` swaps `App.identity` (becomes `RefCell<Option<Identity>>`) and offers "Reconnect now" when connected
- [ ] **Step 1: Write failing tests**: `identicon_is_mirrored_and_stable` (cells[r][0]==cells[r][4], cells[r][1]==cells[r][3]; same fingerprint → same pattern; two different fingerprints → different patterns).
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Build the Identity page per spec and mockup: identicon, grouped fingerprint, key type, common name, creation date, source; "Export…" (`gtk::FileDialog` save, optional password entry, `to_pkcs12`); "Import ▾" with "From the Mumble client" (outside Flatpak: `read_mumble_certificate(&mumble_settings_path())`; inside Flatpak, detected by `/.flatpak-info`: open `gtk::FileDialog` in `~/.config/Mumble/Mumble/` and read the chosen file with the same parser) and "From a file…" (`.p12`/`.pfx`: try empty password, then ask; `.pem`: `from_pem`). Every import → confirm dialog (new identicon, CN, fingerprint, the warning text from the spec) → `replace_identity` → `identity_changed`. Backups list with "Restore" (same confirm dialog). When a connection is refused with `Rejected { kind: WrongUserPw }` and no password was entered, the dialog explains that the name is registered with a different certificate (for example the official client's) and offers "Import identity…" (opens the Identity page) next to entering a password and cancelling. Session header menu: "Register on this server…" visible while the own user has no `user_id`, dialog text per spec with a button to Export, then `Command::Register`; toast "Registered as <name>" on the `UserUpdated` that sets `user_id`, `PermissionDenied` toasts as today.
- [ ] **Step 6:** Manual check with the fixture `.p12` (not the owner's real file): import, backup appears, restore works, export re-imports, register on the test murmur shows the toast.
- [ ] **Step 7:** Commit `feat(ui): add an identity page with import, export and registration`.

### Task 13: Notifications, tray and background mode

Spec: section 4.

**Files:**
- Modify: `crates/brabbel/src/ui/mod.rs`, `crates/brabbel/src/ui/preferences.rs` (Notifications page), `crates/brabbel/src/ui/chat.rs` (select a conversation by target), `crates/brabbel/src/main.rs` (app action `app.open-conversation`, activate presents the window)

**Interfaces:**
- Consumes: Task 7 (`Tray`, `TrayState`, `TrayEvent`, `notification_body`, `mentions`), Task 3 `NotificationSettings`, Task 11 reconnect state.
- Produces: `ChatView::select(&self, target: TextTarget)`; `App::notify_message(&self, sender: &str, html: &str, target: TextTarget, private: bool)`
- [ ] **Step 1: Write failing tests** for the pure decision `fn should_notify(settings: &NotificationSettings, window_active: bool, kind: NotifyKind) -> bool` with `enum NotifyKind { Private, Mention, Channel, Join, SessionEnded }` in `notify.rs`: defaults notify `Private`/`Mention` only while unfocused; `SessionEnded` always; `only_unfocused = false` notifies while focused. Own messages never get here: the server does not echo them and brabbel shows them through the chat's local echo, not through `on_event`.
- [ ] **Step 2:** Run → FAIL. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Wire notifications (`gio::Notification`, id per conversation `"conv-ch-<id>"` / `"conv-user-<session>"`, default action `app.open-conversation` with a string target; joins use `"join-<channel>"`), the Notifications preferences page (six switches), the tray lifecycle (start on `Connected`, update on mute/deaf/channel/unread changes, header "Reconnecting …" during retries, drop on final disconnect), and background mode: `window.connect_close_request` hides and `app.hold()`s when `keep_running` and connected (including reconnecting); when the session ends for good while hidden, release the hold, drop the tray, present the window on the server list and notify the reason for kick, ban or stopped reconnect; "Quit" disconnects and quits.
- [ ] **Step 6:** Manual check on the owner's KDE is not possible from the agent; in Xvfb check with `dbus-run-session` plus a `StatusNotifierWatcher` stand-in if available (otherwise verify the "no watcher" path logs once and the app keeps working), notifications via `gdbus monitor --session --dest org.freedesktop.Notifications`, hide-on-close keeps the bot audible on the test sink, kicking the test user while hidden presents the window.
- [ ] **Step 7:** Commit `feat(ui): notify about messages, add a tray icon and keep running in the background`.

### Task 14: Documentation

**Files:**
- Modify: `README.md` (feature list, Flatpak permission note, identity import how-to), `docs/prd/0001-brabbel-v1.md` (goals), `data/io.github.devfbe.Brabbel.metainfo.xml` (description bullets only, no new release)
- [ ] **Step 1:** Update the three files; `appstreamcli validate data/io.github.devfbe.Brabbel.metainfo.xml` and `desktop-file-validate` still pass.
- [ ] **Step 2:** Commit `docs: describe identity, reconnect, per-user audio, notifications and the new tree`.

## Manual verification setup (used by Tasks 9–13)

The controller (not the subagents) runs these checks. Never play audio on the owner's speakers or read their microphone. Use the Xvfb display `:77`, `dbus-run-session`, a local `mumble-server` with a test database, the `bot` example from `crates/brabbel-audio/examples/bot.rs`, and route brabbel's PipeWire nodes to a null sink and a silent virtual source. Do not touch the owner's running brabbel instance.
