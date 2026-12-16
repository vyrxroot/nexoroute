// Copyright (c) 2026 Alireza Mohammadi Sani (@vyrxroot). All rights reserved.
// NEXOROUTE Source-Available License v1.0 — see LICENSE. No redistribution.
//! Minimal self-contained crypto: SHA-256, HMAC-SHA256, ChaCha20 stream
//! cipher, and an authenticated encryption envelope for stored secrets
//! (ChaCha20 + HMAC-SHA256, encrypt-then-MAC). No external crates, so the
//! binary stays tiny and dependency-free.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bitlen = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e;
            e = d.wrapping_add(t1);
            d = c; c = b; b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a); h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c); h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e); h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g); h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let d = sha256(key);
        k[..32].copy_from_slice(&d);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    for b in k.iter() { inner.push(b ^ 0x36); }
    inner.extend_from_slice(data);
    let ih = sha256(&inner);
    let mut outer = Vec::with_capacity(64 + 32);
    for b in k.iter() { outer.push(b ^ 0x5c); }
    outer.extend_from_slice(&ih);
    sha256(&outer)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&sha256(data))
}

fn chacha_block(key: &[u8; 32], nonce: &[u8; 12], counter: u32) -> [u8; 64] {
    let mut st = [0u32; 16];
    st[0] = 0x61707865; st[1] = 0x3320646e; st[2] = 0x79622d32; st[3] = 0x6b206574;
    for i in 0..8 {
        st[4 + i] = u32::from_le_bytes([key[i * 4], key[i * 4 + 1], key[i * 4 + 2], key[i * 4 + 3]]);
    }
    for i in 0..3 {
        st[12 + i] = u32::from_le_bytes([nonce[i * 4], nonce[i * 4 + 1], nonce[i * 4 + 2], nonce[i * 4 + 3]]);
    }
    st[12] = counter;
    let mut w = st;
    fn qr(w: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        w[a] = w[a].wrapping_add(w[b]); w[d] ^= w[a]; w[d] = w[d].rotate_left(16);
        w[c] = w[c].wrapping_add(w[d]); w[b] ^= w[c]; w[b] = w[b].rotate_left(12);
        w[a] = w[a].wrapping_add(w[b]); w[d] ^= w[a]; w[d] = w[d].rotate_left(8);
        w[c] = w[c].wrapping_add(w[d]); w[b] ^= w[c]; w[b] = w[b].rotate_left(7);
    }
    for _ in 0..10 {
        qr(&mut w, 0, 4, 8, 12); qr(&mut w, 1, 5, 9, 13); qr(&mut w, 2, 6, 10, 14); qr(&mut w, 3, 7, 11, 15);
        qr(&mut w, 0, 5, 10, 15); qr(&mut w, 1, 6, 11, 12); qr(&mut w, 2, 7, 8, 13); qr(&mut w, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let v = w[i].wrapping_add(st[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn chacha20_xor(key: &[u8; 32], nonce: &[u8; 12], data: &mut [u8]) {
    let mut counter: u32 = 0;
    for chunk in data.chunks_mut(64) {
        let ks = chacha_block(key, nonce, counter);
        for i in 0..chunk.len() {
            chunk[i] ^= ks[i];
        }
        counter = counter.wrapping_add(1);
    }
}

/// Derive a 32-byte key from a passphrase (SHA-256 based KDF, iterated).
pub fn derive_key(passphrase: &str) -> [u8; 32] {
    let mut h = sha256(passphrase.as_bytes());
    for _ in 0..1000 {
        h = sha256(&h);
    }
    h
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 { B64[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[(b[2] & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for c in s.bytes() {
        if c == b'=' { break; }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let mut acc: u32 = 0;
        for &v in chunk { acc = (acc << 6) | v as u32; }
        acc <<= 6 * (4 - chunk.len());
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 { out.push((acc >> 8) as u8); }
        if chunk.len() > 3 { out.push(acc as u8); }
    }
    Some(out)
}

/// Constant-time equality for MACs / secrets.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() { return false; }
    let mut diff: u8 = 0;
    for i in 0..a.len() { diff |= a[i] ^ b[i]; }
    diff == 0
}

/// Random 96-bit nonce from /dev/urandom (xorshift fallback off-Unix).
pub fn random_nonce() -> [u8; 12] {
    let mut nonce = [0u8; 12];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        if f.read_exact(&mut nonce).is_ok() { return nonce; }
    }
    static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let c = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = (crate::util::now_ms() as u64) ^ ((std::process::id() as u64) << 32) ^ c.wrapping_mul(0x9E3779B97F4A7C15);
    let mut x = seed | 1;
    for i in 0..12 { x ^= x << 13; x ^= x >> 7; x ^= x << 17; nonce[i] = x as u8; }
    nonce
}

/// Encrypt a secret: output = "enc:v1:" + b64(nonce || ciphertext || mac32).
pub fn encrypt_secret(key: &[u8; 32], plaintext: &str) -> String {
    let nonce = random_nonce();
    let mut ct = plaintext.as_bytes().to_vec();
    chacha20_xor(key, &nonce, &mut ct);
    let mac = hmac_sha256(key, &nonce);
    let mut mac_input = nonce.to_vec();
    mac_input.extend_from_slice(&ct);
    let mac2 = hmac_sha256(key, &mac_input);
    let _ = mac;
    let mut blob = nonce.to_vec();
    blob.extend_from_slice(&ct);
    blob.extend_from_slice(&mac2);
    format!("enc:v1:{}", b64_encode(&blob))
}

/// Decrypt a secret produced by encrypt_secret. None on tamper/wrong key.
pub fn decrypt_secret(key: &[u8; 32], stored: &str) -> Option<String> {
    let b64 = stored.strip_prefix("enc:v1:")?;
    let blob = b64_decode(b64)?;
    if blob.len() < 12 + 32 {
        return None;
    }
    let (nonce_arr, rest) = blob.split_at(12);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(nonce_arr);
    let (ct, mac_stored) = rest.split_at(rest.len() - 32);
    let mac = hmac_sha256(key, &blob[..12 + ct.len()]);
    if !ct_eq(&mac, mac_stored) {
        return None;
    }
    let mut pt = ct.to_vec();
    chacha20_xor(key, &nonce, &mut pt);
    String::from_utf8(pt).ok()
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vectors() {
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn hmac_vector() {
        // RFC 4231 test case 1
        let key = [0x0bu8; 20];
        assert_eq!(
            hex(&hmac_sha256(&key, b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn chacha_roundtrip() {
        let key = [7u8; 32];
        let nonce = [3u8; 12];
        let mut data = b"hello nexoroute world, this is a longer test string!!".to_vec();
        let orig = data.clone();
        chacha20_xor(&key, &nonce, &mut data);
        assert_ne!(data, orig);
        chacha20_xor(&key, &nonce, &mut data);
        assert_eq!(data, orig);
    }

    #[test]
    fn secret_roundtrip() {
        let key = derive_key("test-passphrase");
        let enc = encrypt_secret(&key, "sk-secret-value-123");
        assert!(enc.starts_with("enc:v1:"));
        assert_eq!(decrypt_secret(&key, &enc).as_deref(), Some("sk-secret-value-123"));
        let wrong = derive_key("other");
        assert!(decrypt_secret(&wrong, &enc).is_none());
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    #[test]
    fn ct_eq_basics() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
        assert!(ct_eq(b"", b""));
    }
    #[test]
    fn nonces_differ() {
        assert_ne!(random_nonce(), random_nonce());
    }
    #[test]
    fn same_plaintext_encrypts_differently() {
        let k = derive_key("pw");
        let a = encrypt_secret(&k, "same-secret");
        let b = encrypt_secret(&k, "same-secret");
        assert_ne!(a, b);
        assert_eq!(decrypt_secret(&k, &a).as_deref(), Some("same-secret"));
        assert_eq!(decrypt_secret(&k, &b).as_deref(), Some("same-secret"));
    }
}

