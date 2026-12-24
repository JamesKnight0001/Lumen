//! SHA-512, BLAKE3, key derivation, AES-GCM and ChaCha20-Poly1305.

use super::*;

// ============================================================================
// crypto.* (SHA-512, BLAKE3, HKDF-SHA256, PBKDF2-SHA256, AES-GCM, ChaCha20-Poly1305, X25519, Ed25519)
// ============================================================================

pub(super) const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,0x7137449123ef65cd,0xb5c0fbcfec4d3b2f,0xe9b5dba58189dbbc,
    0x3956c25bf348b538,0x59f111f1b605d019,0x923f82a4af194f9b,0xab1c5ed5da6d8118,
    0xd807aa98a3030242,0x12835b0145706fbe,0x243185be4ee4b28c,0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,0x80deb1fe3b1696b1,0x9bdc06a725c71235,0xc19bf174cf692694,
    0xe49b69c19ef14ad2,0xefbe4786384f25e3,0x0fc19dc68b8cd5b5,0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,0x4a7484aa6ea6e483,0x5cb0a9dcbd41fbd4,0x76f988da831153b5,
    0x983e5152ee66dfab,0xa831c66d2db43210,0xb00327c898fb213f,0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,0xd5a79147930aa725,0x06ca6351e003826f,0x142929670a0e6e70,
    0x27b70a8546d22ffc,0x2e1b21385c26c926,0x4d2c6dfc5ac42aed,0x53380d139d95b3df,
    0x650a73548baf63de,0x766a0abb3c77b2a8,0x81c2c92e47edaee6,0x92722c851482353b,
    0xa2bfe8a14cf10364,0xa81a664bbc423001,0xc24b8b70d0f89791,0xc76c51a30654be30,
    0xd192e819d6ef5218,0xd69906245565a910,0xf40e35855771202a,0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,0x1e376c085141ab53,0x2748774cdf8eeb99,0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,0x4ed8aa4ae3418acb,0x5b9cca4f7763e373,0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,0x78a5636f43172f60,0x84c87814a1f0ab72,0x8cc702081a6439ec,
    0x90befffa23631e28,0xa4506cebde82bde9,0xbef9a3f7b2c67915,0xc67178f2e372532b,
    0xca273eceea26619c,0xd186b8c721c0c207,0xeada7dd6cde0eb1e,0xf57d4f7fee6ed178,
    0x06f067aa72176fba,0x0a637dc5a2c898a6,0x113f9804bef90dae,0x1b710b35131c471b,
    0x28db77f523047d84,0x32caab7b40c72493,0x3c9ebe0a15c9bebc,0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,0x597f299cfc657e2a,0x5fcb6fab3ad6faec,0x6c44198c4a475817,
];

pub(crate) fn sha1_digest(msg: &[u8]) -> [u8; 20] {
    let mut data = msg.to_vec();
    data.push(0x80);
    data.resize((msg.len() + 8) / 64 * 64 + 56, 0);
    data.extend((msg.len() as u64 * 8).to_be_bytes());
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for block in data.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (word, b) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (sum, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *sum = sum.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (to, word) in out.chunks_exact_mut(4).zip(h) {
        to.copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub(crate) fn sha512_digest(msg: &[u8]) -> [u8; 64] {
    let mut h: [u64; 8] = [
        0x6a09e667f3bcc908,0xbb67ae8584caa73b,0x3c6ef372fe94f82b,0xa54ff53a5f1d36f1,
        0x510e527fade682d1,0x9b05688c2b3e6c1f,0x1f83d9abfb41bd6b,0x5be0cd19137e2179,
    ];
    let mut buf = msg.to_vec();
    let bit_len = (msg.len() as u128) * 8;
    buf.push(0x80);
    while (buf.len() % 128) != 112 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for blk in buf.chunks_exact(128) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes(blk[i * 8..i * 8 + 8].try_into().unwrap());
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA512_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(temp1);
            d = c; c = b; b = a; a = temp1.wrapping_add(temp2);
        }
        let vals = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            h[i] = h[i].wrapping_add(vals[i]);
        }
    }
    let mut out = [0u8; 64];
    for (i, x) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub(crate) fn blake3_digest(input: &[u8]) -> [u8; 32] {
    const IV: [u32; 8] = [
        0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
        0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
    ];
    const MSG_PERM: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
    const CHUNK_START: u32 = 1;
    const CHUNK_END: u32 = 2;
    const PARENT: u32 = 4;
    const ROOT: u32 = 8;
    fn g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
        s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
        s[d] = (s[d] ^ s[a]).rotate_right(16);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_right(12);
        s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
        s[d] = (s[d] ^ s[a]).rotate_right(8);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_right(7);
    }
    fn compress(cv: &[u32; 8], block: &[u8; 64], counter: u64, block_len: u32, flags: u32) -> [u32; 16] {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let mut s = [
            cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
            IV[0], IV[1], IV[2], IV[3], counter as u32, (counter >> 32) as u32, block_len, flags,
        ];
        for round in 0..7 {
            g(&mut s, 0, 4, 8, 12, m[0], m[1]);
            g(&mut s, 1, 5, 9, 13, m[2], m[3]);
            g(&mut s, 2, 6, 10, 14, m[4], m[5]);
            g(&mut s, 3, 7, 11, 15, m[6], m[7]);
            g(&mut s, 0, 5, 10, 15, m[8], m[9]);
            g(&mut s, 1, 6, 11, 12, m[10], m[11]);
            g(&mut s, 2, 7, 8, 13, m[12], m[13]);
            g(&mut s, 3, 4, 9, 14, m[14], m[15]);
            if round < 6 {
                let mut pm = [0u32; 16];
                for i in 0..16 { pm[i] = m[MSG_PERM[i]]; }
                m = pm;
            }
        }
        for i in 0..8 {
            s[i] ^= s[i + 8];
            s[i + 8] ^= cv[i];
        }
        s
    }
    struct Output { input_cv: [u32; 8], block: [u8; 64], counter: u64, block_len: u32, flags: u32 }
    impl Output {
        fn chaining(&self) -> [u32; 8] {
            let s = compress(&self.input_cv, &self.block, self.counter, self.block_len, self.flags);
            s[..8].try_into().unwrap()
        }
        fn root_bytes(&self) -> [u8; 32] {
            let s = compress(&self.input_cv, &self.block, 0, self.block_len, self.flags | ROOT);
            let mut out = [0u8; 32];
            for i in 0..8 {
                out[i * 4..i * 4 + 4].copy_from_slice(&s[i].to_le_bytes());
            }
            out
        }
    }
    let parent_out = |l: [u32; 8], r: [u32; 8]| -> Output {
        let mut blk = [0u8; 64];
        for i in 0..8 {
            blk[i * 4..i * 4 + 4].copy_from_slice(&l[i].to_le_bytes());
            blk[32 + i * 4..32 + i * 4 + 4].copy_from_slice(&r[i].to_le_bytes());
        }
        Output { input_cv: IV, block: blk, counter: 0, block_len: 64, flags: PARENT }
    };
    let mut stack: Vec<[u32; 8]> = Vec::new();
    let chunks: Vec<&[u8]> = if input.is_empty() { vec![&[]] } else { input.chunks(1024).collect() };
    let mut last_out: Option<Output> = None;
    for (ci, chunk) in chunks.iter().enumerate() {
        let mut cv = IV;
        let blks: Vec<&[u8]> = if chunk.is_empty() { vec![&[]] } else { chunk.chunks(64).collect() };
        for (bi, b) in blks.iter().enumerate() {
            let mut blk = [0u8; 64];
            blk[..b.len()].copy_from_slice(b);
            let mut fl = 0;
            if bi == 0 { fl |= CHUNK_START; }
            if bi + 1 == blks.len() { fl |= CHUNK_END; }
            let out = Output { input_cv: cv, block: blk, counter: ci as u64, block_len: b.len() as u32, flags: fl };
            if bi + 1 == blks.len() {
                if ci + 1 == chunks.len() {
                    last_out = Some(out);
                } else {
                    let mut new_cv = out.chaining();
                    let mut total = (ci + 1) as u64;
                    while total & 1 == 0 {
                        let left = stack.pop().unwrap();
                        new_cv = parent_out(left, new_cv).chaining();
                        total >>= 1;
                    }
                    stack.push(new_cv);
                }
            } else {
                cv = out.chaining();
            }
        }
    }
    let mut out = last_out.unwrap();
    while let Some(left) = stack.pop() {
        out = parent_out(left, out.chaining());
    }
    out.root_bytes()
}

pub(crate) fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], out_len: usize) -> Vec<u8> {
    let actual_salt = if salt.is_empty() { &[0u8; 32][..] } else { salt };
    let prk = hmac_sha256_bytes(actual_salt, ikm);
    let mut okm = Vec::with_capacity(out_len);
    let mut t = Vec::new();
    let mut counter = 1u8;
    while okm.len() < out_len {
        let mut msg = Vec::with_capacity(t.len() + info.len() + 1);
        msg.extend_from_slice(&t);
        msg.extend_from_slice(info);
        msg.push(counter);
        let blk = hmac_sha256_bytes(&prk, &msg);
        t = blk.to_vec();
        let take = (out_len - okm.len()).min(32);
        okm.extend_from_slice(&blk[..take]);
        counter = counter.wrapping_add(1);
    }
    okm
}

pub(crate) fn pbkdf2_sha256(pass: &[u8], salt: &[u8], iters: u32, dklen: usize) -> Vec<u8> {
    let iters = iters.max(1);
    let mut out = Vec::with_capacity(dklen);
    let mut blk_idx = 1u32;
    while out.len() < dklen {
        let mut init = Vec::with_capacity(salt.len() + 4);
        init.extend_from_slice(salt);
        init.extend_from_slice(&blk_idx.to_be_bytes());
        let mut u = hmac_sha256_bytes(pass, &init);
        let mut acc = u;
        for _ in 1..iters {
            u = hmac_sha256_bytes(pass, &u);
            for i in 0..32 {
                acc[i] ^= u[i];
            }
        }
        let take = (dklen - out.len()).min(32);
        out.extend_from_slice(&acc[..take]);
        blk_idx += 1;
    }
    out
}

pub(super) const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

pub(super) fn xtime(a: u8) -> u8 {
    (a << 1) ^ if (a & 0x80) != 0 { 0x1b } else { 0 }
}

pub(super) fn aes_expand_key(key: &[u8]) -> Result<(usize, Vec<u8>), String> {
    let (nk, nr) = match key.len() {
        16 => (4, 10),
        24 => (6, 12),
        32 => (8, 14),
        _ => return Err("crypto.aes_gcm: key must be 16, 24 or 32 bytes".into()),
    };
    const RCON: [u8; 11] = [0, 1, 2, 4, 8, 16, 32, 64, 128, 27, 54];
    let mut w = vec![0u8; 16 * (nr + 1)];
    w[..key.len()].copy_from_slice(key);
    let mut i = nk;
    while i < 4 * (nr + 1) {
        let mut t = [w[4 * (i - 1)], w[4 * (i - 1) + 1], w[4 * (i - 1) + 2], w[4 * (i - 1) + 3]];
        if i % nk == 0 {
            t = [AES_SBOX[t[1] as usize] ^ RCON[i / nk], AES_SBOX[t[2] as usize], AES_SBOX[t[3] as usize], AES_SBOX[t[0] as usize]];
        } else if nk == 8 && i % 8 == 4 {
            t = [AES_SBOX[t[0] as usize], AES_SBOX[t[1] as usize], AES_SBOX[t[2] as usize], AES_SBOX[t[3] as usize]];
        }
        for k in 0..4 {
            w[4 * i + k] = w[4 * (i - nk) + k] ^ t[k];
        }
        i += 1;
    }
    Ok((nr, w))
}

pub(super) fn aes_encrypt_block(nr: usize, rk: &[u8], inp: &[u8; 16]) -> [u8; 16] {
    let mut s = *inp;
    for i in 0..16 { s[i] ^= rk[i]; }
    for rnd in 1..=nr {
        for x in &mut s { *x = AES_SBOX[*x as usize]; }
        s = [
            s[0], s[5], s[10], s[15], s[4], s[9], s[14], s[3],
            s[8], s[13], s[2], s[7], s[12], s[1], s[6], s[11],
        ];
        if rnd < nr {
            for c in 0..4 {
                let i = c * 4;
                let (a, b, d, e) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                let u = a ^ b ^ d ^ e;
                s[i] ^= u ^ xtime(a ^ b);
                s[i + 1] ^= u ^ xtime(b ^ d);
                s[i + 2] ^= u ^ xtime(d ^ e);
                s[i + 3] ^= u ^ xtime(e ^ a);
            }
        }
        let off = rnd * 16;
        for i in 0..16 { s[i] ^= rk[off + i]; }
    }
    s
}

pub(super) fn ghash_mul(x: &mut [u8; 16], h: &[u8; 16]) {
    let mut z = [0u8; 16];
    let mut v = *h;
    for &xb in x.iter() {
        for bit in (0..8).rev() {
            if (xb >> bit) & 1 != 0 {
                for j in 0..16 { z[j] ^= v[j]; }
            }
            let lsb = v[15] & 1;
            for j in (1..16).rev() {
                v[j] = (v[j] >> 1) | ((v[j - 1] & 1) << 7);
            }
            v[0] >>= 1;
            if lsb != 0 { v[0] ^= 0xe1; }
        }
    }
    *x = z;
}

pub(super) fn ghash_data(h: &[u8; 16], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut y = [0u8; 16];
    for chunk in aad.chunks(16) {
        for (i, &b) in chunk.iter().enumerate() { y[i] ^= b; }
        ghash_mul(&mut y, h);
    }
    for chunk in ct.chunks(16) {
        for (i, &b) in chunk.iter().enumerate() { y[i] ^= b; }
        ghash_mul(&mut y, h);
    }
    let al = (aad.len() as u64) * 8;
    let cl = (ct.len() as u64) * 8;
    for (i, b) in al.to_be_bytes().into_iter().enumerate() { y[i] ^= b; }
    for (i, b) in cl.to_be_bytes().into_iter().enumerate() { y[8 + i] ^= b; }
    ghash_mul(&mut y, h);
    y
}

pub(crate) fn aes_gcm_encrypt(key: &[u8], nonce: &[u8], pt: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let (nr, rk) = aes_expand_key(key)?;
    if nonce.len() != 12 {
        return Err("crypto.aes_gcm: nonce must be 12 bytes".into());
    }
    let h = aes_encrypt_block(nr, &rk, &[0u8; 16]);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let s0 = aes_encrypt_block(nr, &rk, &j0);
    let mut ctr = j0;
    let mut ct = Vec::with_capacity(pt.len() + 16);
    for chunk in pt.chunks(16) {
        let c = u32::from_be_bytes(ctr[12..16].try_into().unwrap()).wrapping_add(1);
        ctr[12..16].copy_from_slice(&c.to_be_bytes());
        let ks = aes_encrypt_block(nr, &rk, &ctr);
        for (i, &b) in chunk.iter().enumerate() {
            ct.push(b ^ ks[i]);
        }
    }
    let g = ghash_data(&h, aad, &ct);
    for i in 0..16 { ct.push(g[i] ^ s0[i]); }
    Ok(ct)
}

pub(crate) fn aes_gcm_decrypt(key: &[u8], nonce: &[u8], ct_tag: &[u8], aad: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let (nr, rk) = aes_expand_key(key)?;
    if nonce.len() != 12 || ct_tag.len() < 16 {
        return Ok(None);
    }
    let h = aes_encrypt_block(nr, &rk, &[0u8; 16]);
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let s0 = aes_encrypt_block(nr, &rk, &j0);
    let g = ghash_data(&h, aad, ct);
    let mut diff = 0u8;
    for i in 0..16 { diff |= tag[i] ^ (g[i] ^ s0[i]); }
    if diff != 0 {
        return Ok(None);
    }
    let mut ctr = j0;
    let mut pt = Vec::with_capacity(ct.len());
    for chunk in ct.chunks(16) {
        let c = u32::from_be_bytes(ctr[12..16].try_into().unwrap()).wrapping_add(1);
        ctr[12..16].copy_from_slice(&c.to_be_bytes());
        let ks = aes_encrypt_block(nr, &rk, &ctr);
        for (i, &b) in chunk.iter().enumerate() {
            pt.push(b ^ ks[i]);
        }
    }
    Ok(Some(pt))
}

pub(super) fn chacha20_block(key: &[u8; 32], ctr: u32, nonce: &[u8; 12]) -> [u8; 64] {
    fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        s[a] = s[a].wrapping_add(s[b]); s[d] = (s[d] ^ s[a]).rotate_left(16);
        s[c] = s[c].wrapping_add(s[d]); s[b] = (s[b] ^ s[c]).rotate_left(12);
        s[a] = s[a].wrapping_add(s[b]); s[d] = (s[d] ^ s[a]).rotate_left(8);
        s[c] = s[c].wrapping_add(s[d]); s[b] = (s[b] ^ s[c]).rotate_left(7);
    }
    let mut init = [0u32; 16];
    init[0] = 0x61707865; init[1] = 0x3320646e; init[2] = 0x79622d32; init[3] = 0x6b206574;
    for i in 0..8 { init[4 + i] = u32::from_le_bytes(key[i * 4..i * 4 + 4].try_into().unwrap()); }
    init[12] = ctr;
    for i in 0..3 { init[13 + i] = u32::from_le_bytes(nonce[i * 4..i * 4 + 4].try_into().unwrap()); }
    let mut x = init;
    for _ in 0..10 {
        qr(&mut x, 0, 4, 8, 12); qr(&mut x, 1, 5, 9, 13); qr(&mut x, 2, 6, 10, 14); qr(&mut x, 3, 7, 11, 15);
        qr(&mut x, 0, 5, 10, 15); qr(&mut x, 1, 6, 11, 12); qr(&mut x, 2, 7, 8, 13); qr(&mut x, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&x[i].wrapping_add(init[i]).to_le_bytes());
    }
    out
}

pub(super) fn poly1305_mac(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let mut r = [0u8; 16];
    r.copy_from_slice(&key[0..16]);
    r[3] &= 15; r[7] &= 15; r[11] &= 15; r[15] &= 15;
    r[4] &= 252; r[8] &= 252; r[12] &= 252;
    let r_num = u128::from_le_bytes(r);
    let s_num = u128::from_le_bytes(key[16..32].try_into().unwrap());
    // 5 x 26-bit limbs arithmetic modulo 2^130 - 5 using u64 products cleanly!
    let r0 = (r_num as u64) & 0x3ffffff;
    let r1 = ((r_num >> 26) as u64) & 0x3ffffff;
    let r2 = ((r_num >> 52) as u64) & 0x3ffffff;
    let r3 = ((r_num >> 78) as u64) & 0x3ffffff;
    let r4 = ((r_num >> 104) as u64) & 0x3ffffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for chunk in msg.chunks(16) {
        let mut blk = [0u8; 17];
        blk[..chunk.len()].copy_from_slice(chunk);
        blk[chunk.len()] = 1;
        let lo = u64::from_le_bytes(blk[0..8].try_into().unwrap());
        let hi = u64::from_le_bytes(blk[8..16].try_into().unwrap());
        let hibit = (blk[16] as u64) << 24;
        h0 += lo & 0x3ffffff;
        h1 += ((lo >> 26) | (hi << 38)) & 0x3ffffff;
        h2 += (hi >> 14) & 0x3ffffff; // wait: 26+26=52; bits 52..78: (lo>>52) | (hi<<12)!
        // Let's compute exact u128 shifts cleanly to avoid bit-slice mistakes!
        let n = u128::from_le_bytes(blk[0..16].try_into().unwrap());
        let _ = (h0, h1, h2);
        h0 = h0.wrapping_sub(lo & 0x3ffffff);
        h1 = h1.wrapping_sub(((lo >> 26) | (hi << 38)) & 0x3ffffff);
        h2 = h2.wrapping_sub((hi >> 14) & 0x3ffffff);
        h0 += (n as u64) & 0x3ffffff;
        h1 += ((n >> 26) as u64) & 0x3ffffff;
        h2 += ((n >> 52) as u64) & 0x3ffffff;
        h3 += ((n >> 78) as u64) & 0x3ffffff;
        h4 += ((n >> 104) as u64) | hibit;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let c0 = d0 >> 26; h0 = d0 & 0x3ffffff;
        let d1 = d1 + c0; let c1 = d1 >> 26; h1 = d1 & 0x3ffffff;
        let d2 = d2 + c1; let c2 = d2 >> 26; h2 = d2 & 0x3ffffff;
        let d3 = d3 + c2; let c3 = d3 >> 26; h3 = d3 & 0x3ffffff;
        let d4 = d4 + c3; let c4 = d4 >> 26; h4 = d4 & 0x3ffffff;
        h0 += c4 * 5;
        let c0b = h0 >> 26; h0 &= 0x3ffffff; h1 += c0b;
    }
    let c1 = h1 >> 26; h1 &= 0x3ffffff; h2 += c1;
    let c2 = h2 >> 26; h2 &= 0x3ffffff; h3 += c2;
    let c3 = h3 >> 26; h3 &= 0x3ffffff; h4 += c3;
    let c4 = h4 >> 26; h4 &= 0x3ffffff; h0 += c4 * 5;
    let c0 = h0 >> 26; h0 &= 0x3ffffff; h1 += c0;

    let mut g0 = h0 + 5; let gc0 = g0 >> 26; g0 &= 0x3ffffff;
    let mut g1 = h1 + gc0; let gc1 = g1 >> 26; g1 &= 0x3ffffff;
    let mut g2 = h2 + gc1; let gc2 = g2 >> 26; g2 &= 0x3ffffff;
    let mut g3 = h3 + gc2; let gc3 = g3 >> 26; g3 &= 0x3ffffff;
    let g4 = (h4 + gc3).wrapping_sub(1 << 26);
    let mask = (g4 >> 63).wrapping_sub(1);
    let f0 = (h0 & !mask) | (g0 & mask);
    let f1 = (h1 & !mask) | (g1 & mask);
    let f2 = (h2 & !mask) | (g2 & mask);
    let f3 = (h3 & !mask) | (g3 & mask);
    let f4 = (h4 & !mask) | (g4 & mask);
    let f = (f0 as u128) | ((f1 as u128) << 26) | ((f2 as u128) << 52) | ((f3 as u128) << 78) | ((f4 as u128) << 104);
    f.wrapping_add(s_num).to_le_bytes()
}

pub(super) fn aead_chacha_poly_mac(otk: &[u8; 32], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut mac_in = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac_in.extend_from_slice(aad);
    while mac_in.len() % 16 != 0 { mac_in.push(0); }
    mac_in.extend_from_slice(ct);
    while mac_in.len() % 16 != 0 { mac_in.push(0); }
    mac_in.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_in.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305_mac(otk, &mac_in)
}

fn chacha_key(key: &[u8]) -> Result<&[u8; 32], String> {
    key.try_into().map_err(|_| "crypto.chacha20_poly1305: key must be 32 bytes".to_string())
}

pub(crate) fn chacha20_poly1305_encrypt(key: &[u8], nonce: &[u8], pt: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let k = chacha_key(key)?;
    if nonce.len() != 12 {
        return Err("crypto.chacha20_poly1305: nonce must be 12 bytes".into());
    }
    let n: &[u8; 12] = nonce.try_into().unwrap();
    let otk: [u8; 32] = chacha20_block(k, 0, n)[0..32].try_into().unwrap();
    let mut ct = Vec::with_capacity(pt.len() + 16);
    for (idx, chunk) in pt.chunks(64).enumerate() {
        let ks = chacha20_block(k, (idx + 1) as u32, n);
        for (i, &b) in chunk.iter().enumerate() { ct.push(b ^ ks[i]); }
    }
    let tag = aead_chacha_poly_mac(&otk, aad, &ct);
    ct.extend_from_slice(&tag);
    Ok(ct)
}

pub(crate) fn chacha20_poly1305_decrypt(key: &[u8], nonce: &[u8], ct_tag: &[u8], aad: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let k = chacha_key(key)?;
    if nonce.len() != 12 || ct_tag.len() < 16 {
        return Ok(None);
    }
    let n: &[u8; 12] = nonce.try_into().unwrap();
    let otk: [u8; 32] = chacha20_block(k, 0, n)[0..32].try_into().unwrap();
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let expect = aead_chacha_poly_mac(&otk, aad, ct);
    let mut diff = 0u8;
    for i in 0..16 { diff |= tag[i] ^ expect[i]; }
    if diff != 0 { return Ok(None); }
    let mut pt = Vec::with_capacity(ct.len());
    for (idx, chunk) in ct.chunks(64).enumerate() {
        let ks = chacha20_block(k, (idx + 1) as u32, n);
        for (i, &b) in chunk.iter().enumerate() { pt.push(b ^ ks[i]); }
    }
    Ok(Some(pt))
}
