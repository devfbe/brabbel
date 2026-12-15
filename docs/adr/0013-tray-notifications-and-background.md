# ADR 0013: Tray, notifications and running in the background

- Status: Accepted
- Date: 2026-12-15

## Context

A voice client is used while other windows have focus, and often with its
window closed. Users want to see who writes to them, mute from the panel
and keep a call running without a window.

Libraries for the pieces:

- Tray: `libappindicator` (a C library with GTK3 dependencies, awkward
  in a GTK4 program) or `ksni`, a pure Rust StatusNotifierItem
  implementation over D-Bus.
- Notifications: `notify-rust`, or `gio::Notification` through
  `GApplication`.

## Decision

The tray uses `ksni` with its blocking API. The service registers on its
own thread, so a missing or slow StatusNotifierWatcher never blocks the
GTK main loop. Menu clicks travel through an `async-channel` to a future
on the main loop; the service thread never touches widgets. The service
reports through the same channel whether a watcher shows the icon, also
when a watcher appears, restarts or goes away later. Inside Flatpak it
registers without a well-known bus name, which the sandbox would refuse.
Flatpak gets
`--talk-name=org.kde.StatusNotifierWatcher`, the only new permission.

The icon is drawn with cairo and handed over as pixmaps instead of an icon
name: hosts look icon names up in their own theme, which does not know
brabbel's icon outside an installed package, and a pixmap needs no theme
at all. It is the speech bubble of the app icon on a disc: grey while the
microphone is open, green while it sends (voice activation or push to
talk), red and crossed out when muted, with a headphones badge when
deafened, faded while waiting to reconnect, and with a blue dot for unread
private messages. The colors read on light and dark panels alike.

Notifications use `gio::Notification`. They go through the portal in a
sandbox, carry the application icon and can trigger an application action
(`app.open-conversation`) when clicked. One notification id per
conversation lets new messages replace old ones. Bodies are plain text
(images shown as `[picture]`, at most 200 characters); `&`, `<` and `>`
are escaped when GLib uses its freedesktop backend, whose servers may read
the body as markup, and not for the portal or GNOME Shell's
`org.gtk.Notifications`. A mention is the own name as a whole word,
case-insensitive.

Hold-on-close: when "Keep running when the window is closed" is on (the
default), a session is connected (including the reconnect wait) and the
tray icon is shown, closing the window hides it and the application holds
itself alive. Without a tray icon, closing disconnects and quits, so a
call never goes on with nothing on screen to return to; if the icon goes
away while the window is hidden, the window is shown again. When
the session ends for good, the hold is released, the tray removed and the
window shown on the server list. Without a session, closing quits.

## Consequences

- The tray works on KDE, and on GNOME with the AppIndicator extension;
  elsewhere closing the window ends the call as before.
- `ksni` pulls in `zbus` 5 next to the `zbus` 6 used by `ashpd`.
- `gio::Notification` has no reply or action buttons beyond the default
  click, which is enough for opening a conversation.
