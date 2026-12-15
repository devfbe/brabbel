# Audio devices and automatic gain control

- Date: 2026-12-15
- Status: Approved

## Intent

brabbel's capture and playback streams always follow the system default
devices (ADR 0005). Whoever uses a headset for calls and speakers for
everything else has to change the system default before each call, and
that changes it for every other program as well. brabbel should let you
pick the microphone and the output for itself.

Quiet microphones are a second problem. The official Mumble client
amplifies the microphone automatically (Speex preprocessor AGC; target
level 30000, maximum gain from "Max. Amplification", by default about
30×). brabbel sends what the microphone delivers, so a quiet headset
sounds quiet to everyone else. brabbel should level the voice the way
Mumble does, without pulling up background noise in pauses.

## Goals

- Choose the input device and the output device separately. Each choice
  defaults to "System default".
- The choice survives restarts and comes back when the device is plugged
  in again.
- An automatic gain control (AGC) for the microphone, on by default. It
  raises quiet speech towards a fixed target level up to an adjustable
  maximum, backs off quickly when speech gets loud, and leaves the gain
  unchanged while nobody speaks.

## Non-goals

- Changing the system default device, or moving other programs' streams.
- Device settings per server.
- Echo cancellation, an equaliser, a master output volume, stereo or
  exclusive device access.
- An adjustable target level. Mumble does not expose one either; only the
  maximum is adjustable.

## Anti-goals (failure even if it "works")

- In silence the gain climbs until room noise or fan hum is sent loudly.
- The AGC clips or distorts loud speech.
- Picking a device in brabbel changes what other programs use.
- The voice-activation threshold the user tuned means something different
  once the AGC is on.
- An unplugged device leaves brabbel silent with no explanation.

## Approaches considered

**Devices.**
1. *brabbel lists the devices itself and sets `target.object` on its
   streams; switching mid-call reconnects only the affected stream.*
   **Chosen.** It is simple, works with any session manager that honours
   `target.object`, and causes a gap of about 0.1 s on a switch.
2. Move the running stream through the session manager's metadata,
   without a gap. Rejected: it depends on WirePlumber behaviour and has
   more ways to fail for a gap nobody will notice.
3. Change the PipeWire default. Rejected: that is the anti-goal.

**AGC.**
1. *Own implementation in Rust that adapts only while RNNoise reports
   speech.* **Chosen.** It needs no new C library, and the speech
   detector we already run is what keeps the gain still in pauses.
2. The Speex preprocessor via `speexdsp`, exactly like Mumble. Rejected:
   it adds another C dependency, and its own detector adapts in silence
   more readily.

The owner approved both choices.

## Device selection

### Behaviour

- brabbel watches PipeWire for audio input nodes (`media.class =
  Audio/Source`, plus `Audio/Source/Virtual`) and output nodes
  (`Audio/Sink`). It shows each by `node.description`, falling back to
  `node.nick` and then `node.name`. The list updates live when devices
  come and go. brabbel's own streams and monitor ports are not offered
  as inputs; monitors of sinks are not listed.
- The stored choice is the node's `node.name` together with its
  `device.name`. "System default" is stored as no value. A node matches
  when its `node.name` is the stored one. Failing that, a node of the same
  kind (input or output) with the stored `device.name` matches. This keeps
  a Bluetooth headset recognised when a profile switch replaces its nodes
  under a new `node.name`. *(Builder-check call.)*
- With "System default", streams are connected without a target, as
  today, so they follow the default when the user changes it in the
  desktop settings.
- With a chosen device, the stream gets `target.object = <node.name>`.
  If PipeWire or the session manager is too old to honour it, the stream
  ends up on the default, which is acceptable.
- If the chosen device is not present, brabbel connects the stream without
  a target, so it uses the system default, regardless of how the session
  manager would treat a missing target.
  The device list shows the stored device as "<name> (not connected)"
  and keeps it selected, and the stored choice is not overwritten. When
  the device appears again while brabbel runs, the affected stream is
  reconnected to it. A device must be gone, or present again, for about
  2 s before brabbel acts. Brief flapping, for example during a
  Bluetooth profile switch, then causes no reconnect and no toast.
  While a session is running, a toast says when brabbel falls back
  ("Headset not connected; using the system default") and when it
  switches back. *(Builder-check call.)*
- Changing the device during a session reconnects only the affected
  stream on the PipeWire thread. The other stream, the session, the ring
  buffers and the capture pipeline (RNNoise, Opus, AGC state) keep
  running. A short glitch is acceptable. If the stream cannot be
  reconnected to the device, brabbel connects it without a target and
  shows a toast. Without a session the choice is only stored.

### Where it lives

- Preferences (Ctrl+,) get a third page, **Audio**, with two combo rows:
  "Microphone" and "Output". Each lists "System default" first, then the
  devices. This works with or without a connection. The other audio
  settings (threshold, noise suppression, push-to-talk, AGC) stay in the
  popover.
- The session's audio popover gets a "Devices…" button that opens
  Preferences on the Audio page.

### Settings

`[audio]` in `config.toml` gets `input_device` and `output_device`. Each
is optional and holds `node` (the `node.name`) and optionally `device`
(the `device.name`). A missing value means system default. Files written by
0.1.0 keep loading unchanged.

## Automatic gain control

### Behaviour

- Position in the capture chain: after noise suppression (or the raw
  frame when suppression is off), before Opus. The level meter and the
  voice-activation threshold keep using the level **before** the AGC,
  so the threshold the user tuned and the marker on the meter keep their
  meaning. The AGC changes only what is sent, and what loopback lets you
  hear.
- The gain adapts only on frames that count as speech for the AGC:
  - with noise suppression on, the RNNoise voice probability is at least
    the cut-off (about 0.5), whatever the threshold;
  - with suppression off, the pre-AGC level is above the voice-activation
    threshold.

  On all other frames the gain stays where it is, including the hold
  frames after speech that are still sent. It never rises in silence.
  The same condition applies in push-to-talk. *(Builder-check call.)*
- The AGC decides how loud speech is sent, not whether it is sent. A
  microphone so quiet that speech stays below the voice-activation
  threshold needs a lower threshold. The level meter shows this, and
  with suppression on the AGC still adapts to that speech meanwhile.
  *(Builder-check call: the threshold keeps its meaning, which the
  owner asked for.)*
- Target: a fixed speech level of about −20 dBFS RMS. Mumble's
  "30000" is a Speex-internal value with no reliable dBFS equivalent, so
  matching it exactly is not a goal. The builder documents the chosen
  value.
- Gain range: 0 dB up to the maximum the user sets. The AGC only
  amplifies. Speech that is already louder than the target stays as it
  is, apart from the limiter that protects against clipping.
  *(Builder-check call.)*
- Speed: lowering is fast (within about 100 ms of a loud word), raising
  is slow (several dB per second), so the voice does not pump. Gain
  changes are smoothed across a frame, without steps.
- A limiter at the output keeps samples within ±1.0 without audible
  distortion on normal speech. A hard clip is the last resort only.
- Push-to-talk uses the same AGC. The speech condition above applies
  there too, so holding the key in silence does not raise the gain.
- The gain persists across frames for the whole engine lifetime. It
  starts at 0 dB when the engine starts and is not stored.

### Controls

- In the audio popover, next to noise suppression:
  - a switch "Automatic gain", on by default;
  - below it, while the switch is on, a slider "Maximum amplification"
    from 0 to 30 dB, default 20 dB, labelled in dB.

  Changes take effect immediately, as the other popover settings do.
- `[audio]` gets `agc = true` and `agc_max_gain_db = 20.0`, with the
  same backward compatibility as above.

## Testing

- **Unit tests for the AGC as a pure processor.** Feed it synthetic
  frames with a voiced flag:
  - quiet speech converges on the target within the maximum;
  - silence after speech leaves the gain unchanged;
  - a long silence never raises it;
  - after amplification, a loud burst brings the gain down fast;
  - output never exceeds ±1.0;
  - with AGC off, the output is bit-identical to the input.
- **Unit tests for device-choice logic (pure).**
  - Given a stored name and the current node list, the result is the
    target (or none), the row list with "System default" first, and the
    "(not connected)" entry.
  - The toast decision on appear and disappear.
- **Config round trip and 0.1.0 compatibility tests.**
- **Manual check by the controller**, using the existing test setup: a
  local mumble-server, Xvfb, null-sink and virtual-source nodes, and
  `PIPEWIRE_AUTOCONNECT=false` where linking is done by hand.
  - The device list shows the test nodes.
  - Choosing the test sink or source links brabbel's streams there. Check
    this with `pw-link -l`.
  - Removing the test source makes brabbel fall back and show the toast;
    re-creating it makes brabbel switch back.
  - AGC: a quiet test tone from the test source arrives louder at the
    bot. Silence stays silent.

  The owner's real devices must never be selected, linked or recorded
  during checks. With autoconnect disabled, "System default" must not be
  used in the check either.

## Documentation

- Amend ADR 0005: brabbel now offers a device choice, and the session
  manager still routes the default.
- New ADR 0016 for the AGC: why it is our own, the speech-only adaptation
  and the placement before Opus but after the meter.
- Add both features to the README and the PRD goals, and the bullets in
  the metainfo.

## Order

The AGC and the device choice are independent. The AGC comes first,
because it is pure and testable. Each is a working step on its own.

## Left to the builder

- The exact AGC constants (target, attack and release rates, voice
  probability cut-off, limiter design), within the behaviour above.
- How the PipeWire device watcher is structured. A registry listener on
  its own thread is one option; sharing the engine's PipeWire thread
  while a session runs is another. It must work without a session.
- Widget details of the combo rows and the popover.
