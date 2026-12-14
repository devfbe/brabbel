# ADR 0009: Voice activation instead of push-to-talk

- Status: Accepted, amended by ADR 0011
- Date: 2026-12-14

## Context

Push-to-talk needs global hotkeys, which Wayland only offers through the
`GlobalShortcuts` portal with uneven compositor support. The product scope
(PRD 0001) excludes push-to-talk.

## Decision

Transmission is controlled by voice activity detection on the noise-
suppressed signal: RNNoise's voice probability combined with an RMS level
gate whose threshold is the single user-facing sensitivity slider. A hold
time of 250 ms after the last active frame avoids chopping word endings.
Self-mute stops transmission completely.

## Consequences

No global input handling is needed. Users in loud environments rely on
noise suppression and the sensitivity slider.
