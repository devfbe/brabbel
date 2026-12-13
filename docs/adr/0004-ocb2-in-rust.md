# ADR 0004: Implement OCB2-AES128 ourselves on top of the `aes` crate

- Status: Accepted
- Date: 2026-12-14

## Context

Mumble's UDP voice channel is encrypted with OCB2-AES128 using the key and
nonces from the `CryptSetup` message. Each datagram carries a 4-byte header:
the low byte of the nonce and the first three bytes of the tag. OCB2 is not
available in RustCrypto (only OCB3) and OCB2 is known to be broken in the
general case (Inoue et al., <https://eprint.iacr.org/2019/311>). Upstream
Mumble mitigates the XEX* attack from section 4.1 of that paper with two
counter-measures, which a compatible client must replicate:

1. On encryption, if the second-to-last block has its first 15 bytes all
   zero, the plaintext's first byte of that block is flipped (`^= 1`) before
   encrypting and checksumming. Digital silence produces such blocks often,
   so refusing them is not an option.
2. On decryption, if the decrypted final (partial) block, before tag
   computation, equals `delta` in its first 15 bytes, the packet is rejected.

## Decision

`brabbel-crypto` implements OCB2 on top of RustCrypto's `aes` block cipher,
mirroring upstream `CryptStateOCB2` byte-for-byte, including the nonce
recovery window for late and lost packets, the replay history, and the
packet statistics (good/late/lost/resync). It is tested with the upstream
test vectors (draft-krovetz-ocb-00), the XEX* attack test, tamper tests and
nonce recovery tests ported from `src/tests/TestCrypt`.

## Consequences

The crypto crate is small, dependency-light and contains no `unsafe`. It
is security-relevant: changes to it require the ported tests to pass and a
review against upstream `src/crypto/CryptStateOCB2.cpp`.
