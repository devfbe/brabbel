//! OCB2-AES128 crypt state for the Mumble UDP voice channel.
//!
//! This mirrors upstream Mumble's `CryptStateOCB2` byte for byte, including the
//! counter-measures against the XEX* attack from <https://eprint.iacr.org/2019/311>
//! (see ADR 0004). Every datagram carries a 4-byte header: the low byte of the
//! nonce followed by the first three bytes of the authentication tag.

use aes::Aes128;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use zeroize::Zeroize;

/// AES block size and key size in bytes.
pub const BLOCK_SIZE: usize = 16;
/// Bytes prepended to every encrypted datagram.
pub const HEADER_SIZE: usize = 4;

type Block = [u8; BLOCK_SIZE];

/// Packet statistics, as reported to the server in TCP `Ping` messages.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PacketStats {
    pub good: u32,
    pub late: u32,
    pub lost: u32,
    pub resync: u32,
}

/// Error returned when key material from `CryptSetup` has the wrong size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidKeyMaterial;

impl std::fmt::Display for InvalidKeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "key and nonces must be {BLOCK_SIZE} bytes each")
    }
}

impl std::error::Error for InvalidKeyMaterial {}

pub struct CryptState {
    cipher: Aes128,
    raw_key: Block,
    encrypt_iv: Block,
    decrypt_iv: Block,
    decrypt_history: [u8; 256],
    stats: PacketStats,
}

impl Drop for CryptState {
    fn drop(&mut self) {
        self.raw_key.zeroize();
        self.encrypt_iv.zeroize();
        self.decrypt_iv.zeroize();
    }
}

impl std::fmt::Debug for CryptState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CryptState")
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn to_block(bytes: &[u8]) -> Result<Block, InvalidKeyMaterial> {
    bytes.try_into().map_err(|_| InvalidKeyMaterial)
}

impl CryptState {
    /// Creates a crypt state from the `key`, `client_nonce` and `server_nonce`
    /// fields of a `CryptSetup` message. The client encrypts with the client
    /// nonce and decrypts with the server nonce.
    pub fn new(
        key: &[u8],
        encrypt_iv: &[u8],
        decrypt_iv: &[u8],
    ) -> Result<Self, InvalidKeyMaterial> {
        let raw_key = to_block(key)?;
        Ok(Self {
            cipher: Aes128::new(GenericArray::from_slice(&raw_key)),
            raw_key,
            encrypt_iv: to_block(encrypt_iv)?,
            decrypt_iv: to_block(decrypt_iv)?,
            decrypt_history: [0; 256],
            stats: PacketStats::default(),
        })
    }

    pub fn encrypt_iv(&self) -> &[u8; BLOCK_SIZE] {
        &self.encrypt_iv
    }

    pub fn decrypt_iv(&self) -> &[u8; BLOCK_SIZE] {
        &self.decrypt_iv
    }

    /// Applies a server nonce received in a resync `CryptSetup`.
    pub fn set_decrypt_iv(&mut self, iv: &[u8]) -> Result<(), InvalidKeyMaterial> {
        self.decrypt_iv = to_block(iv)?;
        self.stats.resync += 1;
        Ok(())
    }

    pub fn stats(&self) -> PacketStats {
        self.stats
    }

    /// Encrypts one datagram. The result is `HEADER_SIZE` bytes longer than `plain`.
    pub fn encrypt(&mut self, plain: &[u8]) -> Vec<u8> {
        increment(&mut self.encrypt_iv);
        let nonce = self.encrypt_iv;
        let mut out = vec![0u8; HEADER_SIZE + plain.len()];
        let tag = self.ocb_encrypt(plain, &mut out[HEADER_SIZE..], &nonce, true);
        out[0] = nonce[0];
        out[1..HEADER_SIZE].copy_from_slice(&tag.block[..3]);
        out
    }

    /// Decrypts and authenticates one datagram. Returns `None` for packets that
    /// are too short, replayed, too far out of order or fail authentication.
    pub fn decrypt(&mut self, source: &[u8]) -> Option<Vec<u8>> {
        if source.len() < HEADER_SIZE {
            return None;
        }
        let saved_iv = self.decrypt_iv;
        let iv_byte = source[0];
        let iv0 = self.decrypt_iv[0];
        let mut restore = false;
        let mut late: i32 = 0;
        let mut lost: i32 = 0;

        if iv0.wrapping_add(1) == iv_byte {
            // In order as expected.
            if iv_byte > iv0 {
                self.decrypt_iv[0] = iv_byte;
            } else if iv_byte < iv0 {
                self.decrypt_iv[0] = iv_byte;
                increment(&mut self.decrypt_iv[1..]);
            } else {
                return None;
            }
        } else {
            // Out of order or a repeat.
            let mut diff = i32::from(iv_byte) - i32::from(iv0);
            if diff > 128 {
                diff -= 256;
            } else if diff < -128 {
                diff += 256;
            }

            if iv_byte < iv0 && diff > -30 && diff < 0 {
                // Late packet, no wraparound.
                late = 1;
                lost = -1;
                self.decrypt_iv[0] = iv_byte;
                restore = true;
            } else if iv_byte > iv0 && diff > -30 && diff < 0 {
                // Late packet from before the last wraparound.
                late = 1;
                lost = -1;
                self.decrypt_iv[0] = iv_byte;
                decrement(&mut self.decrypt_iv[1..]);
                restore = true;
            } else if iv_byte > iv0 && diff > 0 {
                // Lost a few packets.
                lost = i32::from(iv_byte) - i32::from(iv0) - 1;
                self.decrypt_iv[0] = iv_byte;
            } else if iv_byte < iv0 && diff > 0 {
                // Lost a few packets and wrapped around.
                lost = 256 - i32::from(iv0) + i32::from(iv_byte) - 1;
                self.decrypt_iv[0] = iv_byte;
                increment(&mut self.decrypt_iv[1..]);
            } else {
                return None;
            }

            if self.decrypt_history[usize::from(self.decrypt_iv[0])] == self.decrypt_iv[1] {
                self.decrypt_iv = saved_iv;
                return None;
            }
        }

        let mut plain = vec![0u8; source.len() - HEADER_SIZE];
        let nonce = self.decrypt_iv;
        let tag = self.ocb_decrypt(&source[HEADER_SIZE..], &mut plain, &nonce);

        if !tag.success || !constant_time_eq(&tag.block[..3], &source[1..HEADER_SIZE]) {
            self.decrypt_iv = saved_iv;
            return None;
        }
        self.decrypt_history[usize::from(self.decrypt_iv[0])] = self.decrypt_iv[1];

        if restore {
            self.decrypt_iv = saved_iv;
        }

        self.stats.good += 1;
        apply_delta(&mut self.stats.late, late);
        apply_delta(&mut self.stats.lost, lost);
        Some(plain)
    }

    fn aes_encrypt(&self, block: &Block) -> Block {
        let mut b = GenericArray::from(*block);
        self.cipher.encrypt_block(&mut b);
        b.into()
    }

    fn aes_decrypt(&self, block: &Block) -> Block {
        let mut b = GenericArray::from(*block);
        self.cipher.decrypt_block(&mut b);
        b.into()
    }

    fn ocb_encrypt(
        &self,
        plain: &[u8],
        encrypted: &mut [u8],
        nonce: &Block,
        modify_plain_on_xexstar_attack: bool,
    ) -> Tag {
        debug_assert_eq!(plain.len(), encrypted.len());
        let mut success = true;
        let mut delta = self.aes_encrypt(nonce);
        let mut checksum: Block = [0; BLOCK_SIZE];
        let mut len = plain.len();
        let mut offset = 0;

        while len > BLOCK_SIZE {
            let block = block_at(plain, offset);
            // Counter-cryptanalysis from section 9 of eprint 2019/311: for the attack,
            // the second-to-last block must be all zero except for its last byte.
            let mut flip_a_bit = false;
            if len - BLOCK_SIZE <= BLOCK_SIZE && block[..BLOCK_SIZE - 1].iter().all(|&b| b == 0) {
                if modify_plain_on_xexstar_attack {
                    // Digital silence produces such blocks en masse, so instead of
                    // refusing them the plaintext is changed in an inaudible way.
                    flip_a_bit = true;
                } else {
                    success = false;
                }
            }

            delta = s2(&delta);
            let mut tmp = xor(&delta, &block);
            if flip_a_bit {
                tmp[0] ^= 1;
            }
            tmp = self.aes_encrypt(&tmp);
            encrypted[offset..offset + BLOCK_SIZE].copy_from_slice(&xor(&delta, &tmp));
            checksum = xor(&checksum, &block);
            if flip_a_bit {
                checksum[0] ^= 1;
            }

            len -= BLOCK_SIZE;
            offset += BLOCK_SIZE;
        }

        delta = s2(&delta);
        let pad = self.aes_encrypt(&xor(&length_block(len), &delta));
        let mut tmp = pad;
        tmp[..len].copy_from_slice(&plain[offset..]);
        checksum = xor(&checksum, &tmp);
        let tmp = xor(&pad, &tmp);
        encrypted[offset..].copy_from_slice(&tmp[..len]);

        delta = s3(&delta);
        Tag {
            block: self.aes_encrypt(&xor(&delta, &checksum)),
            success,
        }
    }

    fn ocb_decrypt(&self, encrypted: &[u8], plain: &mut [u8], nonce: &Block) -> Tag {
        debug_assert_eq!(plain.len(), encrypted.len());
        let mut success = true;
        let mut delta = self.aes_encrypt(nonce);
        let mut checksum: Block = [0; BLOCK_SIZE];
        let mut len = encrypted.len();
        let mut offset = 0;

        while len > BLOCK_SIZE {
            delta = s2(&delta);
            let tmp = self.aes_decrypt(&xor(&delta, &block_at(encrypted, offset)));
            let p = xor(&delta, &tmp);
            plain[offset..offset + BLOCK_SIZE].copy_from_slice(&p);
            checksum = xor(&checksum, &p);
            len -= BLOCK_SIZE;
            offset += BLOCK_SIZE;
        }

        delta = s2(&delta);
        let pad = self.aes_encrypt(&xor(&length_block(len), &delta));
        let mut tmp: Block = [0; BLOCK_SIZE];
        tmp[..len].copy_from_slice(&encrypted[offset..]);
        let tmp = xor(&tmp, &pad);
        checksum = xor(&checksum, &tmp);
        plain[offset..].copy_from_slice(&tmp[..len]);

        // Counter-cryptanalysis from section 9 of eprint 2019/311: in an attack the
        // decrypted last block equals `delta ^ len(128)`. `len` only touches the
        // last byte, so all other bytes are compared.
        if tmp[..BLOCK_SIZE - 1] == delta[..BLOCK_SIZE - 1] {
            success = false;
        }

        delta = s3(&delta);
        Tag {
            block: self.aes_encrypt(&xor(&delta, &checksum)),
            success,
        }
    }
}

struct Tag {
    block: Block,
    success: bool,
}

fn block_at(data: &[u8], offset: usize) -> Block {
    let mut block = [0; BLOCK_SIZE];
    block.copy_from_slice(&data[offset..offset + BLOCK_SIZE]);
    block
}

/// Little-endian increment with carry, starting at byte 0.
fn increment(bytes: &mut [u8]) {
    for b in bytes {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}

/// Little-endian decrement with borrow, starting at byte 0.
fn decrement(bytes: &mut [u8]) {
    for b in bytes {
        let old = *b;
        *b = old.wrapping_sub(1);
        if old != 0 {
            break;
        }
    }
}

/// Adds a signed delta to an unsigned counter without wrapping below zero,
/// matching upstream's handling of late packets that were counted as lost.
fn apply_delta(counter: &mut u32, delta: i32) {
    let magnitude = delta.unsigned_abs();
    if delta > 0 {
        *counter = counter.saturating_add(magnitude);
    } else if *counter > magnitude {
        *counter -= magnitude;
    }
}

fn xor(a: &Block, b: &Block) -> Block {
    std::array::from_fn(|i| a[i] ^ b[i])
}

/// Multiplication by two in GF(2^128), big-endian.
fn s2(block: &Block) -> Block {
    let v = u128::from_be_bytes(*block);
    let carry = v >> 127;
    ((v << 1) ^ (carry * 0x87)).to_be_bytes()
}

/// Multiplication by three in GF(2^128), big-endian.
fn s3(block: &Block) -> Block {
    xor(block, &s2(block))
}

fn length_block(len: usize) -> Block {
    (len as u128 * 8).to_be_bytes()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests;
