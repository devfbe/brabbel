# ADR 0016: Automatic gain control

- Status: Accepted
- Date: 2026-12-15

## Context

A quiet microphone makes the user hard to hear, and Mumble clients
usually fix this with the Speex preprocessor's automatic gain control.
brabbel has no speexdsp dependency: noise suppression is RNNoise, and
the capture chain is otherwise our own code. Adding a C library for one
feature would also bring its other stages (denoise, VAD, de-reverb) that
we neither want nor can switch off cleanly.

The voice-activation threshold and the level meter are tuned by the user
against the microphone's own level, so the gain must not change what they
mean. A gain that also adapts to silence would pump room noise up.

## Decision

brabbel has its own AGC (`brabbel_audio::Agc`, `crates/brabbel-audio/src/agc.rs`)
instead of speexdsp.

Placement: after noise suppression (or the raw frame when suppression is
off) and before Opus. The level meter and the voice-activation decision
use the level before the AGC. The AGC changes only what is sent and what
loopback plays back. With the AGC off the frame is not touched at all and
the output is bit-identical to the input.

Speech-only adaptation: one case aside, the gain does not rise while you
are silent. That case is a steady sound, such as hum or a whine, that
starts during a pause: it can raise the gain by a few dB once, until it
is recognised as steady, and the gain then stays frozen. Otherwise the
gain adapts only on frames the caller marks as speech: with noise
suppression on, an RNNoise voice probability of at least 0.5; with it
off, a pre-AGC level at or above the threshold. In both cases the
pre-AGC level must also stand at least 10 dB above a slow noise floor,
which follows a falling level at once and rises by 0.5 dB per frame,
because RNNoise rates steady tones as voice. On all other frames,
including the hold frames after speech that are still sent, the gain is
frozen.

Parameters:

- Target: -20 dBFS RMS (`AGC_TARGET_DB`). Mumble's Speex value has no
  reliable dBFS equivalent, so it is not matched.
- Range: 0 dB up to the maximum the user sets (slider 0 to 30 dB, default
  20). The AGC only amplifies; speech louder than the target is left
  alone. At a maximum of 0 dB it never amplifies.
- Rates: the gain falls by up to 2 dB per 10 ms frame (a loud burst is
  tamed within about 100 ms) and rises by at most 0.06 dB per frame
  (6 dB/s), so the voice does not pump. It is ramped linearly across each
  frame, without steps.
- Limiter: a per-frame peak limiter keeps samples within +-0.98 without
  look-ahead and so without added latency. A loud onset can therefore
  step the gain at the start of its frame. Non-finite samples are
  replaced by silence.

The AGC decides how loud speech is sent, not whether it is. A microphone
so quiet that speech stays below the threshold needs a lower threshold.

Both settings live in the `[audio]` table of `config.toml` as `agc`
(default `true`) and `agc_max_gain_db` (default `20.0`); older files load
with these defaults. The audio popover has a switch "Automatic Gain" and,
while it is on, a "Maximum Amplification" slider.

## Consequences

- A quiet microphone is raised to a usable level without a new dependency.
- The threshold and the meter keep their meaning, at the price that very
  quiet speech must still be above the threshold to be sent.
- The gain persists for the engine's lifetime while the AGC stays on, so
  after a long pause the first words are sent at the last gain, and a
  louder onset is caught by the fast fall and the limiter. Switching the
  AGC off and on again starts it from 0 dB.
- Tuning the constants needs no protocol or config change.
