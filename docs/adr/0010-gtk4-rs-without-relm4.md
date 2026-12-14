# ADR 0010: GTK4 and libadwaita through gtk4-rs, without relm4

- Status: Accepted
- Date: 2026-12-14
- Supersedes: ADR 0007

## Context

ADR 0007 chose GTK4 and libadwaita via `relm4`. When starting the UI it
turned out that the main view, the channel tree, does not fit relm4's
factory model well: it is rebuilt from the session's server model on
structural changes and updated in place for the frequent "is talking"
changes. relm4 also pins specific `gtk4-rs` and `libadwaita` versions,
which adds a coupling we do not need.

## Decision

The UI uses `gtk4-rs` (0.11) and `libadwaita` (0.9) directly, targeting
GTK ≥ 4.16 and libadwaita ≥ 1.6 (AdwDialog, AdwAlertDialog, AdwSpinner,
AdwToolbarView). State lives in one `AppState` behind `Rc<RefCell<_>>` on
the main thread. Session events are consumed by a future on the GLib main
context; the audio meter and audio events are polled by a 30 Hz GLib timer.

The look and feel decision of ADR 0007 (libadwaita, GNOME HIG) stands.

## Consequences

Less framework, more explicit widget code. Minimum system versions rise to
GTK 4.16 and libadwaita 1.6 (Debian 13, Ubuntu 24.10, Fedora 41 and newer).
