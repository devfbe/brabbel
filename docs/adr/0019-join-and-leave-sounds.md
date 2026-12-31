# ADR 0019: Sounds for joining and leaving

- Status: Accepted
- Date: 2026-12-31

## Context

In a call the window is usually out of sight, so nobody notices who
enters or leaves the channel. The official client speaks or plays sound
files for this. Spoken texts would need a recording per language.

Ways to make a sound:

- The desktop's sound theme (`libcanberra`, `GSound`). Little code, but it
  sounds different everywhere, the theme may be missing, and it ignores
  the output device chosen in brabbel.
- Sound files played by brabbel. They have to be made, licensed and
  shipped in every package.
- Synthesis in code.

## Decision

`brabbel-audio` synthesises two cues: the notes E5 and A5 going up when
someone enters the own channel, and going down when someone leaves. The
direction carries the meaning, so no language is involved. The timbre is a
marimba: three decaying partials near 1, 4 and 10 times the fundamental,
of which the upper two die out within a few hundredths of a second. The
loudest sample is about -16 dBFS, below normal speech.

The cues are rendered once when the audio engine starts and mixed with the
speakers before the soft clipper, so they use the chosen output device and
cannot overload it. The UI requests a cue through an atomic in
`AudioControls`, which the audio worker reads; the PipeWire callbacks are
not involved (ADR 0006). While a cue sounds, further ones are dropped, so
a group that moves together makes one sound.

Cues are on by default, with a switch in Preferences, and also play while
the window is focused. They are silent while deafened, during the initial
sync, when the user changes channels, and for users whose chat messages
are hidden, who cause no notifications either.

Leaving also gets its own notification switch, off by default like the one
for joining. Both share one notification id per channel, so the latest
change replaces the one before (ADR 0013).

## Consequences

- No sound files, no new dependencies, the same sound in every package.
- Changing the sound means changing numbers in `cue.rs`, not a file.
- There is no volume setting of its own; the cues follow the output
  volume.
