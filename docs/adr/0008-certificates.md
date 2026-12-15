# ADR 0008: Client certificates and server trust on first use

- Status: Accepted, amended by ADR 0012
- Date: 2026-12-14

## Context

Mumble identifies registered users by the hash of their TLS client
certificate. Most community servers use self-signed server certificates, so
WebPKI validation would reject them.

## Decision

- On first start brabbel generates a self-signed client certificate
  (ECDSA P-256, `rcgen`) and stores it as PEM in
  `$XDG_DATA_HOME/brabbel/identity.pem` with mode `0600`.
- Server certificates are first validated against the system WebPKI roots.
  If that fails, the SHA-256 fingerprint of the end-entity certificate is
  compared with the pinned fingerprint for `host:port` in
  `$XDG_DATA_HOME/brabbel/known_servers.toml`. Unknown fingerprints abort
  the connection with an error that carries the fingerprint, so the UI can
  ask the user to trust it and reconnect. A changed fingerprint is reported
  as such and never accepted silently.
- TLS 1.2 and 1.3 via `rustls` with the `ring` provider.

## Consequences

Users keep a stable identity across reinstalls only if they back up
`identity.pem`. Importing certificates from the official client (PKCS#12) is
left for later.
