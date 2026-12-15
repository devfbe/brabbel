# ADR 0015: Automatic reconnect

- Status: Accepted
- Date: 2026-12-15

## Context

Until now a lost connection threw the user back to the server list: the
chat history was gone, and they had to connect, find their channel and
mute themselves again. Connections break for reasons that fix themselves
in seconds (Wi-Fi roaming, a suspended laptop, a server restart), and
for reasons that never will (a kick, a ban, a changed password, a server
that rejects the certificate).

Timers that outlive what they were scheduled for are the main risk: if
the user cancels, connects to another server or quits while a retry
timer runs, that timer must never start a connection.

## Decision

The UI reconnects when a session that had reached `Connected` ends with
an error that `SessionError::is_transient()` accepts (`ConnectionLost`,
`Timeout`, `Connect`, `Resolve`, `TlsIo`). Every other error ends the
session as before, also when it happens during a reconnect attempt: a
password change shows the password dialog, a changed server certificate
the trust dialog. The user's own disconnect never reconnects.

Attempts wait 1, 2, 4, 8, 16 and then 30 seconds, without a limit. A
reconnected session that is lost again within 30 seconds goes on with the
delays where they were, so a server that drops clients right after the
sync is not hit every second; one that lasted longer starts at 1 s. When
`gio::NetworkMonitor` reports the network as available, the next attempt
starts at once; so does the "Now" button. "Cancel", the disconnect button
and replacing the identity end the wait, and so does closing the window
unless it only hides it to keep running in the background (ADR 0013).

While waiting, the session page stays with a banner that counts down.
The chat, its private conversations and the last channel tree stay
readable; the tree, the voice controls and the composer are insensitive,
and the audio engine is stopped. The banner is a revealer with a label
and two buttons, styled like `adw::Banner`, which has room for only one
button.

After a successful attempt the tree is rebuilt from the new server sync.
The UI joins the previous channel if its id still exists (toast "Back in
<channel>", otherwise "Reconnected" where the server put the user), and
restores self-mute and self-deafen. A private conversation moves to the
new session of its user only if a user with the same certificate hash is
back. Every other conversation stays readable but refuses to send: after
a server restart its session id may belong to someone else, and a user
without a certificate cannot be told apart from anyone who takes the
name, so the chat says to open a new conversation instead.

The state lives in `ui::reconnect::Retry`, beside the per-connection
`Connection`. Every wait and every attempt runs in its own app generation
(the counter that already drops events of old sessions). The one-second
countdown is a chain of `glib::timeout_add_local_once` callbacks; each
acts only while the app is still in the generation it was scheduled in
and the retry belongs to that generation (`Retry::is_current`). Starting
an attempt, connecting, disconnecting and quitting all change the
generation, so at most one countdown is ever live. The network monitor
and "Now" start an attempt only while waiting, never while one is in
flight.

## Consequences

- A short outage costs the user a banner and a few seconds; channel,
  mute state and chat survive.
- A server that stays down is retried every 30 seconds until the user
  cancels. Each attempt is one TCP connection, which is cheap for the
  server.
- Users who are gone after the reconnect leave their private
  conversations read-only, as when a user leaves today.
- Per-session user settings (users without a certificate) are dropped on
  the loss, like on a disconnect, and saved settings are applied again as
  users arrive.
- The tray (ADR 0013) counts the reconnect wait as connected.
