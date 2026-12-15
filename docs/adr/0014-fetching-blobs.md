# ADR 0014: Fetching blobs

- Status: Accepted
- Date: 2026-12-15

## Context

Mumble servers send channel descriptions and user comments longer than
128 bytes only as a SHA-1 hash (`ChannelState.description_hash`,
`UserState.comment_hash`). A client gets the text with a `RequestBlob`
message; the server answers with a `ChannelState` or `UserState` that
carries the full text. Descriptions often embed a picture as a `data:`
URI, so a single blob can be several megabytes.

A server like mumble.coding4.coffee has about 120 channels, many with a
description. Fetching all of them on connect would cost bandwidth and
memory for text that is rarely read, and any blob is untrusted input that
can be large, deeply nested or full of pictures.

## Decision

Blobs are fetched lazily. The session crate keeps the hashes in its model
(`Channel::description_pending()`, `User::comment_pending()`) and offers
`Command::RequestBlob { channels, users }`; it never requests anything on
its own.

The UI requests a channel description only when the user opens its info
card, and only if the model has no text and the session cache has no
entry for the hash. At most one request per channel is outstanding; it is
settled by the first `ChannelState` for that channel whose description is
no longer pending. The cache maps description hashes to texts and lives as
long as the connection, so a description that comes back under a known
hash is never fetched again. Nothing is persisted.

The card takes the first embedded `data:` picture as its header image
(`channel_info::split_header_image`, a single linear pass over the HTML)
and renders the rest through `rich_text`, keeping at most four of its
pictures ("N more pictures" stands for the others). Splitting, rendering
and dropping the extra pictures run on a worker thread
(`gio::spawn_blocking`); a spinner fills the card until the blob has
arrived and is rendered. When the description of a channel with an open
card changes, the card asks for it again. Pictures are decoded only through
`crate::image`, and remote pictures are never loaded.

## Consequences

- Connecting stays as cheap as before; a card shows a short spinner the
  first time it is opened.
- A server that never answers leaves the card on its spinner; reopening
  the card does not send a second request in the same connection.
- A hostile description costs one worker-thread rendering when the user
  opens its card, not a frozen window.
- User comments are meant to follow the same pattern when the user card
  opens, with `User::comment_pending()`.
