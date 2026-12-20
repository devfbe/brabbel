# ADR 0017: Opening mumble:// links

- Status: Accepted
- Date: 2026-12-20

## Context

People share servers and channels as `mumble://` links, in chats, on web
pages and in brabbel's own "Copy link" of the channel info card. The
format is the official client's:
`mumble://[user[:password]@]host[:port]/[channel/path]?version=…&title=…`.
brabbel did not register for the scheme, so a click opened the official
client if it was installed, and nothing otherwise; links in brabbel's
own chat went the same way.

A link comes from whoever wrote the message or the page. Opening one must
not connect to a server the user never chose, and must not silently end
a call on another server.

## Decision

brabbel registers as handler for `x-scheme-handler/mumble`
(`Exec=brabbel %u`) and sets `G_APPLICATION_HANDLES_OPEN`, so a running
instance receives the link over D-Bus. Links in received messages, the
welcome text and channel descriptions are opened by brabbel itself
instead of the desktop's handler. Parsing uses `glib::Uri` with the path
kept encoded, so `%2F` stays inside a channel name.

A link's server is matched against the saved servers by host
(case-insensitive) and port, like `ServerEntry::key`:

- **Saved server:** brabbel connects with the saved entry; its username
  wins over the one in the link, because the identity on that server is
  already set up. A password in the link is used as server password.
- **Unknown server:** the "Add Server" dialog opens filled in from the
  link (name from `title`, else the host; username from the link, else
  the login name) with "Add and Connect". Nothing connects before the
  user confirms, and the server is saved, so its certificate can be
  pinned (ADR 0008).
- **Already connected to that server:** brabbel only joins the channel.
- **Connected to another server:** a dialog asks before switching.

Links from outside the app (the desktop handler, the command line, D-Bus)
also ask before they connect to a saved server ("Connect to Server?") or
move the user to another channel on the current one ("Join Channel?"):
with voice activation the microphone is open as soon as the user arrives,
and the link's author chose where. The dialogs name the server by its
saved name, not by the link's `title`. Links clicked inside brabbel (chat,
channel descriptions, comments) skip these two questions; they reach the
app through a widget action group on the window, which GTK does not export
over D-Bus, so other programs cannot use it to skip them.

After the connection is up, the channel path is resolved from the root
by exact name, falling back to a case-insensitive match for links typed
by hand. A missing channel leaves the user in the server's default
channel and says so in a toast. The wish to join survives the trust and
password dialogs on the way, and is dropped when the user connects from
the server list.

`version` is ignored: brabbel speaks only protocol 1.5 (ADR 0002).

## Consequences

- Clicking a `mumble://` link opens brabbel if the user picks it as the
  handler; desktop environments ask or take the last installed one.
- Links to the same server under another name (`localhost` versus
  `127.0.0.1`, an IP versus a host name) count as another server.
- Access tokens in links are not part of the format and stay unsupported.
