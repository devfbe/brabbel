# ADR 0007: GTK4 and libadwaita through relm4

- Status: Superseded by ADR 0010
- Date: 2026-12-14

## Context

The client must look excellent on a modern Linux desktop with as little
custom design work as possible. Options considered: GTK4 + libadwaita,
`iced`, `slint`, `egui`.

## Decision

The UI uses GTK4 and libadwaita via `relm4` (Elm-style components on top of
`gtk4-rs`). libadwaita provides adaptive layouts, dark mode, accent colours
and the GNOME HIG look for free; relm4 keeps UI state handling explicit and
testable.

## Consequences

The client looks native on GNOME and acceptable elsewhere. It depends on
system GTK4 ≥ 4.14 and libadwaita ≥ 1.5. A fully custom look would need a
different toolkit.
