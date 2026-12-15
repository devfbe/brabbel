# Audio Devices and AGC Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a microphone AGC like Mumble's and a separate choice of input and output device to brabbel.

**Architecture:** The AGC is a pure processor in `brabbel-audio` (`agc.rs`). It is applied in `CapturePipeline` after noise suppression and after the level and VAD measurement, and only adapts on speech frames. Devices are modelled purely in `brabbel-audio` (`devices.rs`: classify, resolve, debounce). A `DeviceMonitor` thread watches the PipeWire registry. `AudioEngine` connects its streams with an optional `target.object` and can retarget one stream at runtime. The GTK app (`ui/devices.rs`) joins the monitor, the stored choice and the engine, and shows the choice on a new Preferences page "Audio".

**Tech Stack:** Rust, pipewire 0.10.1 (feature v0_3_49), nnnoiseless, opus, GTK4 / adw 0.9 (gtk4-rs 0.11, no relm4), serde/toml.

**Spec:** `docs/superpowers/specs/2026-12-15-audio-devices-and-agc-design.md`

## Global Constraints

- Work happens directly on `main` (the owner asked). Commit after each task with a Conventional Commits subject. Every commit compiles and ends with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never push.
- Run commands through the dev shell. Before each commit, run `nix develop -c cargo fmt --all`, `nix develop -c cargo clippy --workspace --all-targets --locked -- -D warnings` and `nix develop -c cargo test --workspace --locked`, and make sure all pass.
- The PipeWire process callbacks never block, lock or allocate (ADR 0005). Retargeting happens on the PipeWire thread, outside the process callbacks.
- Never change the system default device, and never move other programs' streams.
- Tests and examples must never select, link or record the owner's real devices. Unit tests do not touch PipeWire.
- UI text is English. Code, comments and docs are English.
- Config compatibility: a `config.toml` without the new keys loads with the defaults `agc = true` and `agc_max_gain_db = 20.0`, with no devices chosen.
- AGC: target −20 dBFS RMS. Gain range 0 dB … `max_gain_db` (slider 0–30 dB, default 20). It adapts only on AGC speech frames:
  - noise suppression on: voice probability ≥ 0.5;
  - noise suppression off: pre-AGC level ≥ threshold.

  Gain is frozen on all other frames, including hold frames. It falls within about 100 ms and rises slowly at several dB per second. Output stays within ±1.0. With the AGC off, the output is bit-identical to the input. The meter and VAD use the pre-AGC level.
- Devices: the stored choice is `node.name` plus optional `device.name`. A node matches on the same kind and `node.name`, or failing that on the same kind and `device.name`. A missing device means the stream connects without a target. A change in presence must be stable for 2 s before brabbel acts. brabbel's own nodes are never offered.

## Review Focus

1. A device that disappears mid-session must not leave the stream silent. The stream goes to the default without a target (Task 7 test `missing_choice_resolves_to_default`).
2. A config written before this feature loads with `agc = true`, 20 dB and no devices (Task 3 test `old_config_gets_agc_defaults`, Task 7 test `old_config_has_no_devices`).
3. A Bluetooth profile switch renames the node but keeps `device.name`, and brabbel must still find the device (Task 4 test `matches_by_device_name_when_node_renamed`).
4. Hostile or extreme input to the AGC (NaN, ±inf, full-scale square wave) must give finite output within ±1.0 (Task 1 test `extreme_input_stays_bounded`).
5. The max-gain slider at 0 dB must make the AGC never amplify (Task 1 test `zero_max_gain_never_amplifies`).

---

### Task 1: AGC processor

**Files:**
- Create: `crates/brabbel-audio/src/agc.rs`
- Modify: `crates/brabbel-audio/src/lib.rs` (add `mod agc; pub use agc::Agc;`)

**Interfaces:**
- Produces:
  - `pub struct Agc`
  - `Agc::new() -> Agc`: gain 0 dB.
  - `Agc::process(&mut self, frame: &mut [f32; FRAME], speech: bool, max_gain_db: f32)`
  - `Agc::gain_db(&self) -> f32`
  - `pub const AGC_TARGET_DB: f32 = -20.0`

- [ ] **Step 1: Write the failing tests** in `agc.rs`. Use helpers `tone(amplitude)` (a 220 Hz sine frame) and `level_db`.
  - `quiet_speech_reaches_target`: amplitude 0.01 (about −43 dBFS), speech, max 30 dB. After 500 frames, `level_db(out)` is within 2 dB of `AGC_TARGET_DB`.
  - `gain_is_capped_by_max`: amplitude 0.001, speech, max 20 dB. After 1000 frames, `gain_db() <= 20.0 + 1e-3`.
  - `silence_freezes_gain`: reach a gain on speech, then 3000 frames with `speech = false` (amplitude 0.0001). `gain_db()` is unchanged (±1e-6).
  - `never_rises_without_speech`: fresh Agc, 3000 non-speech frames. `gain_db() == 0.0`.
  - `loud_burst_lowers_gain_fast`:
    - reach 20 dB on amplitude 0.01;
    - feed amplitude 0.5 as speech;
    - within 10 frames (100 ms), every output sample is within ±1.0 and `gain_db()` is at least 10 dB lower than before.
  - `zero_max_gain_never_amplifies`: max 0 dB, amplitude 0.01, speech, 500 frames. Output equals input (±1e-6).
  - `extreme_input_stays_bounded`: frames of NaN, +inf, −inf and a ±1.0 square wave, speech, max 30. Every output sample is finite and within ±1.0, and `gain_db()` is finite.
  - `gain_changes_without_steps`: while the gain changes, the gain applied to consecutive samples moves linearly within the frame. Check that no adjacent sample ratio jumps by more than 0.5 dB on a constant-amplitude input.
- [ ] **Step 2: Run** `nix develop -c cargo test -p brabbel-audio agc`. Expected: compile failure (`Agc` missing).
- [ ] **Step 3: Implement** `Agc`.
  - On speech frames, move `gain_db` towards `AGC_TARGET_DB - level_db(frame)`, clamped to `0 ..= max_gain_db`. Falling is fast (about 2 dB per frame), rising slow (about 0.06 dB per frame, i.e. 6 dB/s).
  - Clamp `gain_db` to `max_gain_db` on every frame, so lowering the slider takes effect at once.
  - Ramp linearly from the previous frame's gain to the new one across the frame.
  - Peak limiter: if `peak × gain > 0.98`, lower the frame's gain to fit before ramping.
  - Replace non-finite samples with 0.0 before measuring.
  - Document the constants in the module doc.
- [ ] **Step 4: Run** the tests. Expected: all pass.
- [ ] **Step 5: Commit** `feat(audio): add an automatic gain control processor`.

### Task 2: AGC in the capture chain

**Files:**
- Modify: `crates/brabbel-audio/src/capture.rs`, `crates/brabbel-audio/src/engine.rs`

**Interfaces:**
- Consumes: `Agc` (Task 1).
- Produces:
  - `CaptureSettings { …, agc: bool, agc_max_gain_db: f32 }`, default `true` / `20.0`.
  - `AudioControls::set_agc(&self, on: bool)`
  - `AudioControls::set_agc_max_gain_db(&self, db: f32)`, clamped to 0..=30.

- [ ] **Step 1: Write the failing tests** in `capture.rs` tests.
  - `agc_off_leaves_signal_alone`: suppression off, `agc: false`, a quiet tone above the threshold for 300 frames. `agc_gain_db()` stays 0.0, and the packets are byte-identical to those of a second pipeline with `agc: true` and max 0 dB (the tone stays below the limiter).
  - `meter_level_is_before_agc`: AGC on, max 30, tone 0.01, suppression off, threshold −60. After 300 frames, `FrameResult.level_db` is still about `level_db(tone)` (±1 dB).
  - `agc_freezes_on_hold_frames`: speech, then frames below the threshold that are still transmitted (hold). The pipeline's AGC gain does not change. Expose `CapturePipeline::agc_gain_db(&self) -> f32` for tests and diagnostics.
- [ ] **Step 2: Run** `nix develop -c cargo test -p brabbel-audio capture`. Expected: compile failure.
- [ ] **Step 3: Implement.**
  - In `process`, compute `level` and `voiced` as today.
  - Then `agc_speech = match voice_probability { Some(p) => p >= 0.5, None => level >= settings.threshold_db }`, and only when not muted.
  - If `settings.agc`, call `self.agc.process(&mut self.denoised, agc_speech, settings.agc_max_gain_db)` before `encode`.
  - Add the two atomics to `AudioControls` and map them in `capture_settings()`.
- [ ] **Step 4: Run** the tests, including the existing capture tests. Expected: pass.
- [ ] **Step 5: Commit** `feat(audio): level the microphone with the AGC before encoding`.

### Task 3: AGC settings and controls

**Files:**
- Modify: `crates/brabbel/src/store.rs` (`AudioSettings`), `crates/brabbel/src/ui/session.rs` (`AudioSettingsView`, `SessionAction`, `reset`), `crates/brabbel/src/ui/mod.rs` (apply at engine start and on actions)
- Create: `docs/adr/0016-automatic-gain-control.md`

**Interfaces:**
- Consumes: `AudioControls::set_agc` and `set_agc_max_gain_db` (Task 2).
- Produces:
  - `AudioSettings { …, agc: bool, agc_max_gain_db: f32 }` with serde defaults `true` / `20.0`;
  - `SessionAction::SetAgc(bool)` and `SessionAction::SetAgcMaxGain(f32)`.

- [ ] **Step 1: Write the failing tests** in `store.rs`.
  - `old_config_gets_agc_defaults`: parse `"[audio]\nthreshold_db = -40.0\n"`. Then `agc == true` and `agc_max_gain_db == 20.0`.
  - `agc_settings_round_trip`: `agc = false`, 12.5 dB. Save, then load, and the values are equal.
- [ ] **Step 2: Run** `nix develop -c cargo test -p brabbel store`. Expected: compile failure.
- [ ] **Step 3: Implement** the fields.
- [ ] **Step 4: Add the controls** to the popover, below "Noise suppression":
  - an `adw::SwitchRow` "Automatic gain", subtitle "Raises a quiet microphone while you speak";
  - an `adw::ActionRow` "Maximum amplification" with a `gtk::Scale` from 0 to 30, step 1, and a value label "N dB". This row is visible only while the switch is on.

  Wire both like the threshold, with the `updating` guard. Apply the values in `reset` and at engine start. Persist via the existing debounced config save.
- [ ] **Step 5: Write ADR 0016.** Cover:
  - the own implementation versus speexdsp;
  - speech-only adaptation;
  - the placement after meter/VAD and before Opus;
  - the target, the rates and the limiter.
- [ ] **Step 6: Run** fmt, clippy and the tests. **Commit** `feat(ui): add automatic gain to the audio settings`.
- [ ] **Step 7: Manual check (controller).** Xvfb test setup:
  - a quiet 220 Hz tone (about −45 dBFS) on the test source;
  - the bot's received level with the AGC on is at least 15 dB higher than with it off;
  - silence on the test source stays silent.

### Task 4: Device model

**Files:**
- Create: `crates/brabbel-audio/src/devices.rs`
- Modify: `crates/brabbel-audio/src/lib.rs` (`pub mod devices;`)

**Interfaces:**
- Produces:
  - `pub enum DeviceKind { Input, Output }`
  - `pub struct AudioDevice { pub kind: DeviceKind, pub node_name: String, pub device_name: Option<String>, pub label: String }` (Clone, PartialEq, Debug)
  - `pub fn classify(props: &dyn Fn(&str) -> Option<String>) -> Option<AudioDevice>`
    - `Audio/Source` and `Audio/Source/Virtual` give `Input`; `Audio/Sink` gives `Output`.
    - The label is `node.description`, else `node.nick`, else `node.name`.
    - It returns `None` when `node.name` is missing, starts with `brabbel-`, or `application.name == "brabbel"`.
  - `pub fn resolve<'a>(kind: DeviceKind, node: &str, device: Option<&str>, devices: &'a [AudioDevice]) -> Option<&'a AudioDevice>`
  - `pub struct Debounce`
    - `Debounce::new(present: bool) -> Debounce`
    - `Debounce::update(&mut self, present: bool, now: std::time::Instant) -> Option<bool>`: returns `Some(new_state)` once a changed presence has held for `DEBOUNCE` (2 s).
  - `pub const DEBOUNCE: Duration`

- [ ] **Step 1: Write the failing tests.**
  - `classifies_sources_and_sinks`
  - `skips_own_and_unnamed_nodes`
  - `label_falls_back_to_nick_then_name`
  - `matches_by_node_name`
  - `matches_by_device_name_when_node_renamed`: node `bluez_output.AA.1` is stored, the list has `bluez_output.AA.a2dp-sink` with the same `device.name`, and it matches.
  - `does_not_match_other_kind`
  - `missing_device_resolves_none`
  - `debounce_ignores_flapping`: a gone/back blip under 2 s yields `None`.
  - `debounce_reports_after_two_seconds`
- [ ] **Step 2: Run** `nix develop -c cargo test -p brabbel-audio devices`. Expected: compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: pass.
- [ ] **Step 5: Commit** `feat(audio): model audio devices and how a stored choice matches them`.

### Task 5: Device monitor

**Files:**
- Modify: `crates/brabbel-audio/src/devices.rs`
- Create: `crates/brabbel-audio/examples/devices.rs`

**Interfaces:**
- Consumes: `classify` (Task 4).
- Produces:
  - `pub struct DeviceMonitor`. Dropping it stops the thread.
  - `DeviceMonitor::start(on_change: impl Fn(Vec<AudioDevice>) + Send + 'static) -> Result<DeviceMonitor, AudioError>`

- [ ] **Step 1: Implement** a thread with its own PipeWire main loop and a registry listener.
  - On `global` of type Node, run `classify` on its props. On `global_remove`, drop the id.
  - After each change, call `on_change` with the full sorted list: inputs first, then by label.
  - Quit through a `pw::channel` like the engine.
  - If PipeWire is not available, return an error.
- [ ] **Step 2: Write the example** `devices`. It prints the list once after 1 s and exits. It only reads the registry; it never creates streams or links.
- [ ] **Step 3: Run** `nix develop -c cargo build -p brabbel-audio --examples` and clippy. The controller runs the example.
- [ ] **Step 4: Commit** `feat(audio): watch PipeWire for input and output devices`.

### Task 6: Stream targets in the engine

**Files:**
- Modify: `crates/brabbel-audio/src/backend.rs`, `crates/brabbel-audio/src/engine.rs`

**Interfaces:**
- Consumes: `DeviceKind` (Task 4).
- Produces:
  - `pub struct StreamTargets { pub input: Option<String>, pub output: Option<String> }` (Default, Clone)
  - `AudioEngine::start(session, incoming, controls, targets: StreamTargets)`
  - `AudioEngine::set_target(&self, kind: DeviceKind, node: Option<String>)`
  - `AudioEvent::TargetFailed(DeviceKind)`

- [ ] **Step 1: Implement.**
  - Streams get `target.object = <node>` only when a target is set.
  - `set_target` sends a message over a `pw::channel` to the PipeWire thread. The thread disconnects that stream, updates its properties (`target.object`, removed for `None`), and connects it again with the same flags and format.
  - If a connect fails, reconnect without a target and send `TargetFailed(kind)`.
  - The ring buffers and the worker are untouched.
  - Adapt all `AudioEngine::start` callers, the examples included, to pass `StreamTargets::default()`.
- [ ] **Step 2: Add a test for the pure helper** `stream_props(kind, target: Option<&str>)`, which builds the property list: `target_object_only_when_set`.
- [ ] **Step 3: Run** fmt, clippy and the tests. **Commit** `feat(audio): connect streams to a chosen device and retarget them live`.

### Task 7: Device choice in the app

**Files:**
- Modify: `crates/brabbel/src/store.rs`, `crates/brabbel/src/ui/preferences.rs`, `crates/brabbel/src/ui/session.rs` (button "Devices…"), `crates/brabbel/src/ui/mod.rs`
- Create: `crates/brabbel/src/ui/devices.rs`
- Modify: `docs/adr/0005-pipewire-only.md`: an amendment

**Interfaces:**
- Consumes: `DeviceMonitor`, `resolve`, `Debounce` (Tasks 4–5), and `AudioEngine::set_target`, `StreamTargets`, `AudioEvent::TargetFailed` (Task 6).
- Produces:
  - `pub struct DeviceSetting { pub node: String, pub device: Option<String> }` (serde)
  - `AudioSettings { …, input_device: Option<DeviceSetting>, output_device: Option<DeviceSetting> }`
  - `ui::devices::Devices`, owned by `App`:
    - it starts the monitor at app start; if that fails, it logs once and the page shows only "System default";
    - it keeps the latest list and a `Debounce` per kind;
    - it computes the effective target with `effective_target(kind, setting, devices) -> Option<String>` (pure);
    - it calls `engine.set_target` on settled changes;
    - it toasts during a session: "<label> not connected; using the system default" and "Using <label> again".
  - `preferences::show_page(parent, app, page: &str)`. `show` delegates to it with `"identity"`.

- [ ] **Step 1: Write the failing tests.**
  - `old_config_has_no_devices`
  - `device_setting_round_trip`
  - `missing_choice_resolves_to_default`: a stored setting not in the list gives `None`.
  - `rows_list_default_first_and_missing_entry`: pure `device_rows(kind, setting, devices) -> (Vec<String>, usize)`. The labels are "System default", then the devices, then "<stored label or node> (not connected)" when the stored device is missing. The returned index is the selected row.
- [ ] **Step 2: Run** the tests. Expected: compile failure.
- [ ] **Step 3: Implement.**
  - The Preferences page "Audio" (icon `audio-speakers-symbolic`) has `adw::ComboRow`s "Microphone" and "Output". They are rebuilt on list changes without firing a selection change.
  - Choosing a row stores the setting and applies it live. "System default" stores `None`. The "(not connected)" row keeps the stored choice.
  - The engine starts with the current effective targets.
  - `TargetFailed` shows a toast.
  - The popover button "Devices…" opens `show_page(…, "audio")`.
- [ ] **Step 4: Amend ADR 0005**: brabbel now offers a device choice (`target.object`), and "System default" still leaves routing to the session manager.
- [ ] **Step 5: Run** fmt, clippy and the tests. **Commit** `feat(ui): choose the microphone and output device`.
- [ ] **Step 6: Manual check (controller).**
  - The list shows the test nodes.
  - Choosing the test sink or source links brabbel there (`pw-link -l`).
  - Destroying the test source falls back after about 2 s with a toast; re-creating it switches back.
  - Never choose real devices.

### Task 8: Documentation

**Files:**
- Modify: `README.md`, `docs/prd/0001-brabbel-v1.md`, `data/io.github.devfbe.Brabbel.metainfo.xml` (description bullets only)

- [ ] **Step 1: Describe** device choice (Preferences → Audio, "Devices…" in the popover, fallback) and automatic gain (popover, default on, max amplification). `appstreamcli validate --no-net` must pass (`nix shell nixpkgs#appstream`).
- [ ] **Step 2: Commit** `docs: describe device choice and automatic gain`.

## Manual verification setup (used by Tasks 3 and 7)

The controller (not the subagents) runs these checks. Use the following:
- Xvfb `:77`;
- `dbus-run-session`;
- a local `mumble-server`;
- the `bot` example;
- `PIPEWIRE_AUTOCONNECT=false`;
- the test null sink and virtual source, linked by hand.

Never play audio on the owner's speakers, never read their microphone, never choose their devices in brabbel, and leave their own brabbel instance alone.
