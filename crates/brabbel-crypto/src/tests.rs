//! Ported from upstream Mumble `src/tests/TestCrypt/TestCrypt.cpp`.

use super::*;

const RAW_KEY: Block = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
const NONCE: Block = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];
const SECRET: &[u8; 10] = b"abcdefghi\0";

/// An encrypting and a decrypting state sharing a key, with the encrypt IV
/// forced to 0x55.. like upstream's tests.
fn pair() -> (CryptState, CryptState) {
    let key = [0x42; BLOCK_SIZE];
    let enc_iv = [0x55; BLOCK_SIZE];
    let dec_iv = [0x17; BLOCK_SIZE];
    let enc = CryptState::new(&key, &enc_iv, &dec_iv).unwrap();
    let dec = CryptState::new(&key, &dec_iv, &enc_iv).unwrap();
    (enc, dec)
}

#[test]
fn rejects_wrong_key_material_sizes() {
    assert!(CryptState::new(&[0; 15], &[0; 16], &[0; 16]).is_err());
    assert!(CryptState::new(&[0; 16], &[0; 17], &[0; 16]).is_err());
    let mut cs = CryptState::new(&[0; 16], &[0; 16], &[0; 16]).unwrap();
    assert!(cs.set_decrypt_iv(&[0; 3]).is_err());
}

#[test]
fn test_vectors() {
    // Test vectors from draft-krovetz-ocb-00.txt
    let cs = CryptState::new(&RAW_KEY, &RAW_KEY, &RAW_KEY).unwrap();

    let tag = cs.ocb_encrypt(&[], &mut [], &RAW_KEY, true);
    assert!(tag.success);
    assert_eq!(
        tag.block,
        [
            0xBF, 0x31, 0x08, 0x13, 0x07, 0x73, 0xAD, 0x5E, 0xC7, 0x0E, 0xC6, 0x9E, 0x78, 0x75,
            0xA7, 0xB0
        ]
    );

    let source: Vec<u8> = (0..40).collect();
    let mut crypt = [0u8; 40];
    let tag = cs.ocb_encrypt(&source, &mut crypt, &RAW_KEY, true);
    assert!(tag.success);
    assert_eq!(
        tag.block,
        [
            0x9D, 0xB0, 0xCD, 0xF8, 0x80, 0xF7, 0x3E, 0x3E, 0x10, 0xD4, 0xEB, 0x32, 0x17, 0x76,
            0x66, 0x88
        ]
    );
    assert_eq!(
        crypt,
        [
            0xF7, 0x5D, 0x6B, 0xC8, 0xB4, 0xDC, 0x8D, 0x66, 0xB8, 0x36, 0xA2, 0xB0, 0x8B, 0x32,
            0xA6, 0x36, 0x9F, 0x1C, 0xD3, 0xC5, 0x22, 0x8D, 0x79, 0xFD, 0x6C, 0x26, 0x7F, 0x5F,
            0x6A, 0xA7, 0xB2, 0x31, 0xC7, 0xDF, 0xB9, 0xD5, 0x99, 0x51, 0xAE, 0x9C
        ]
    );
}

#[test]
fn authcrypt_roundtrip_all_lengths() {
    for len in 0..128u8 {
        let cs = CryptState::new(&RAW_KEY, &NONCE, &NONCE).unwrap();
        let src: Vec<u8> = (1..=len).collect();
        let mut encrypted = vec![0u8; src.len()];
        let mut decrypted = vec![0u8; src.len()];

        let enc_tag = cs.ocb_encrypt(&src, &mut encrypted, &NONCE, true);
        let dec_tag = cs.ocb_decrypt(&encrypted, &mut decrypted, &NONCE);

        assert!(enc_tag.success && dec_tag.success, "len {len}");
        assert_eq!(enc_tag.block, dec_tag.block, "len {len}");
        assert_eq!(src, decrypted, "len {len}");
    }
}

/// Prevention of the attack from section 4.1 of eprint 2019/311.
#[test]
fn xexstar_attack_is_detected_and_avoided() {
    let cs = CryptState::new(&RAW_KEY, &NONCE, &NONCE).unwrap();

    let mut src = [0u8; 2 * BLOCK_SIZE];
    // First block is `len(secondBlock)`, second block arbitrary.
    src[BLOCK_SIZE - 1] = (BLOCK_SIZE * 8) as u8;
    src[BLOCK_SIZE..].fill(42);

    let mut encrypted = [0u8; 2 * BLOCK_SIZE];
    let enc_tag = cs.ocb_encrypt(&src, &mut encrypted, &NONCE, false);

    // Perform the attack.
    encrypted[BLOCK_SIZE - 1] ^= (BLOCK_SIZE * 8) as u8;
    let forged: Block = std::array::from_fn(|i| src[BLOCK_SIZE + i] ^ encrypted[BLOCK_SIZE + i]);

    let mut decrypted = [0u8; BLOCK_SIZE];
    let dec_tag = cs.ocb_decrypt(&encrypted[..BLOCK_SIZE], &mut decrypted, &NONCE);

    // The forged tag matches, so the attack itself is implemented correctly...
    assert_eq!(forged, dec_tag.block);
    // ...and both sides detect it.
    assert!(!enc_tag.success);
    assert!(!dec_tag.success);

    // With modification enabled the packet goes through, slightly changed.
    let mut decrypted = [0u8; 2 * BLOCK_SIZE];
    let enc_tag = cs.ocb_encrypt(&src, &mut encrypted, &NONCE, true);
    let dec_tag = cs.ocb_decrypt(&encrypted, &mut decrypted, &NONCE);
    assert!(enc_tag.success && dec_tag.success);
    assert_eq!(enc_tag.block, dec_tag.block);
    assert_eq!(src[0], 0);
    assert_eq!(decrypted[0], 1);
}

#[test]
fn tampering_with_any_bit_is_rejected() {
    let mut enc = CryptState::new(&RAW_KEY, &NONCE, &NONCE).unwrap();
    let msg = b"It was a funky funky town!\0";
    let mut encrypted = enc.encrypt(msg);

    for i in 0..msg.len() * 8 {
        let mut dec = CryptState::new(&RAW_KEY, &NONCE, &NONCE).unwrap();
        encrypted[i / 8] ^= 1 << (i % 8);
        assert!(dec.decrypt(&encrypted).is_none(), "bit {i}");
        encrypted[i / 8] ^= 1 << (i % 8);
    }
    let mut dec = CryptState::new(&RAW_KEY, &NONCE, &NONCE).unwrap();
    assert_eq!(dec.decrypt(&encrypted).as_deref(), Some(&msg[..]));
}

#[test]
fn iv_recovery() {
    let (mut enc, mut dec) = pair();

    let crypted = enc.encrypt(SECRET);
    // Can decrypt, correctly.
    assert_eq!(dec.decrypt(&crypted).as_deref(), Some(&SECRET[..]));
    // But refuses to reuse the same IV.
    assert!(dec.decrypt(&crypted).is_none());

    // Recover from lost packets.
    let mut crypted = Vec::new();
    for _ in 0..16 {
        crypted = enc.encrypt(SECRET);
    }
    assert!(dec.decrypt(&crypted).is_some());

    // Wraparound.
    for _ in 0..128 {
        dec.stats.lost = 0;
        for _ in 0..15 {
            crypted = enc.encrypt(SECRET);
        }
        assert!(dec.decrypt(&crypted).is_some());
        assert_eq!(dec.stats.lost, 14);
    }
    assert_eq!(enc.encrypt_iv(), dec.decrypt_iv());

    // Wrap too far.
    for _ in 0..257 {
        crypted = enc.encrypt(SECRET);
    }
    assert!(dec.decrypt(&crypted).is_none());

    // Resync.
    dec.set_decrypt_iv(enc.encrypt_iv().as_ref()).unwrap();
    let crypted = enc.encrypt(SECRET);
    assert!(dec.decrypt(&crypted).is_some());
    assert_eq!(dec.stats().resync, 1);
}

#[test]
fn reverse_recovery_and_replay() {
    let (mut enc, mut dec) = pair();

    // Out-of-order recovery up to 30 packets, but not beyond.
    let crypted: Vec<_> = (0..128).map(|_| enc.encrypt(SECRET)).collect();
    let mut i = 0;
    while i < 30 {
        assert!(dec.decrypt(&crypted[127 - i]).is_some(), "packet {i}");
        i += 1;
    }
    while i < 128 {
        assert!(dec.decrypt(&crypted[127 - i]).is_none(), "packet {i}");
        i += 1;
    }
    for i in 0..30 {
        assert!(dec.decrypt(&crypted[127 - i]).is_none(), "replay {i}");
    }

    // Extensive replay test.
    let crypted: Vec<_> = (0..512).map(|_| enc.encrypt(SECRET)).collect();
    for c in &crypted {
        assert!(dec.decrypt(c).is_some());
    }
    for c in &crypted {
        assert!(dec.decrypt(c).is_none());
    }
}

#[test]
fn late_packets_are_counted() {
    let (mut enc, mut dec) = pair();
    let a = enc.encrypt(SECRET);
    let b = enc.encrypt(SECRET);
    let c = enc.encrypt(SECRET);
    assert!(dec.decrypt(&a).is_some());
    assert!(dec.decrypt(&c).is_some());
    assert_eq!(dec.stats().lost, 1);
    assert!(dec.decrypt(&b).is_some());
    assert_eq!(dec.stats().late, 1);
    // Upstream only takes a lost packet back while the counter stays positive.
    assert_eq!(dec.stats().lost, 1);
    assert_eq!(dec.stats().good, 3);
}

#[test]
fn short_packets_are_rejected() {
    let (_, mut dec) = pair();
    assert!(dec.decrypt(&[1, 2, 3]).is_none());
}
