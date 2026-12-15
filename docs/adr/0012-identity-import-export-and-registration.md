# ADR 0012: Identity import, export and registration

- Status: Accepted
- Date: 2026-12-15

## Context

ADR 0008 left importing the official client's certificate for later. Users
who already have a registered name on a server need to bring that identity
along, and everyone needs a way to back it up, because losing the certificate
loses the registration.

The official Mumble client stores an RSA 2048 key and its certificate in a
PKCS#12 file written by Qt and OpenSSL with the legacy encryption
(PBE-SHA1-3DES for the key, RC2-40 for the certificate, SHA-1 MAC).

## Decision

- Importing is always an explicit user action, from the official client's
  settings or from a file (`.p12`, `.pfx`, `.pem`). The official client's
  files are never read on their own.
- Replacing an identity writes the old `identity.pem` to a backup first
  (`identity-backups/`, mode 0600). A failed import (wrong password, corrupt
  file, no key, no certificate) changes nothing and writes no backup.
- `Identity::from_pkcs12`, `to_pkcs12` and `from_pem` live in
  `brabbel-session`. They use `p12-keystore` (pure Rust, RustCrypto), which
  was checked against fixtures made with `openssl pkcs12 -export -legacy`;
  the `openssl` crate and its system library were not needed, so there is no
  new runtime dependency for packages. `x509-parser` reads the common name,
  key type and start of validity, `pem` encodes and parses PEM.
- Only the leaf certificate is kept; a PEM or PKCS#12 with a chain is reduced
  to its first certificate. Encrypted PEM keys are refused.
- Export writes PKCS#12 with the same legacy encryption (3DES, SHA-1 MAC), an
  optional password, and a key id derived from the certificate, so every
  version of the official client can read it. The result was checked with
  OpenSSL 3.
- Registration sends `UserState { session: own, user_id: 0 }` and only after
  the user confirmed a dialog. The server answers with the new `user_id` or
  `PermissionDenied`.
- Imported RSA keys work with rustls client authentication unchanged, since
  `Identity` keeps PEM.

## Consequences

- The weak legacy algorithms are used on purpose for compatibility; the
  password protects a file the user keeps, not a secret from an attacker with
  the file.
- Exporting keys that are not PKCS#8 (a PEM with a PKCS#1 or SEC1 key) is
  refused as unsupported until needed.
- A server-side registration is bound to the certificate; the UI must say so
  and point to the export.
