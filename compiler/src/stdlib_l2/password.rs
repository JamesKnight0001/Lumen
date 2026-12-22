//! BLAKE2b and Argon2id.

// ============================================================================
// BLAKE2b + RFC 9106 Argon2id (single-lane self-contained pure Rust)
// ============================================================================

pub(super) const B2B_IV: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];

pub(super) const B2B_SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

pub(super) fn b2b_g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

pub(super) fn b2b_compress(h: &mut [u64; 8], block: &[u8; 128], t_lo: u64, t_hi: u64, last: bool) {
    let mut v = [0u64; 16];
    let mut m = [0u64; 16];
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = u64::from_le_bytes(block[i * 8..i * 8 + 8].try_into().unwrap());
    }
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&B2B_IV);
    v[12] ^= t_lo;
    v[13] ^= t_hi;
    if last {
        v[14] = !v[14];
    }
    for sig in &B2B_SIGMA {
        b2b_g(&mut v, 0, 4, 8, 12, m[sig[0]], m[sig[1]]);
        b2b_g(&mut v, 1, 5, 9, 13, m[sig[2]], m[sig[3]]);
        b2b_g(&mut v, 2, 6, 10, 14, m[sig[4]], m[sig[5]]);
        b2b_g(&mut v, 3, 7, 11, 15, m[sig[6]], m[sig[7]]);
        b2b_g(&mut v, 0, 5, 10, 15, m[sig[8]], m[sig[9]]);
        b2b_g(&mut v, 1, 6, 11, 12, m[sig[10]], m[sig[11]]);
        b2b_g(&mut v, 2, 7, 8, 13, m[sig[12]], m[sig[13]]);
        b2b_g(&mut v, 3, 4, 9, 14, m[sig[14]], m[sig[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

pub(super) fn blake2b_hash(out_len: usize, data: &[u8]) -> Vec<u8> {
    let ol = out_len.clamp(1, 64);
    let mut h = B2B_IV;
    h[0] ^= 0x0101_0000 ^ (ol as u64);
    let mut pos = 0usize;
    let mut t: u128 = 0;
    while data.len().saturating_sub(pos) > 128 {
        let mut blk = [0u8; 128];
        blk.copy_from_slice(&data[pos..pos + 128]);
        t += 128;
        b2b_compress(&mut h, &blk, t as u64, (t >> 64) as u64, false);
        pos += 128;
    }
    let mut last = [0u8; 128];
    let rem = data.len() - pos;
    last[..rem].copy_from_slice(&data[pos..]);
    t += rem as u128;
    b2b_compress(&mut h, &last, t as u64, (t >> 64) as u64, true);
    let mut full = [0u8; 64];
    for (i, &w) in h.iter().enumerate() {
        full[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    full[..ol].to_vec()
}

pub(super) fn argon2_h_prime(out_len: usize, input: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + input.len());
    buf.extend_from_slice(&(out_len as u32).to_le_bytes());
    buf.extend_from_slice(input);
    if out_len <= 64 {
        return blake2b_hash(out_len, &buf);
    }
    let mut out = Vec::with_capacity(out_len);
    let mut v = blake2b_hash(64, &buf);
    out.extend_from_slice(&v[..32]);
    let r = out_len.div_ceil(32) - 2;
    for _ in 2..=r {
        v = blake2b_hash(64, &v);
        out.extend_from_slice(&v[..32]);
    }
    let last_len = out_len - 32 * r;
    let last = blake2b_hash(last_len, &v);
    out.extend_from_slice(&last);
    out
}

#[inline]
pub(super) fn a2_flamka(x: u64, y: u64) -> u64 {
    let lo = (x & 0xffff_ffff).wrapping_mul(y & 0xffff_ffff);
    x.wrapping_add(y).wrapping_add(lo.wrapping_mul(2))
}

pub(super) fn a2_g(r: &mut [u64; 128], a: usize, b: usize, c: usize, d: usize) {
    r[a] = a2_flamka(r[a], r[b]);
    r[d] = (r[d] ^ r[a]).rotate_right(32);
    r[c] = a2_flamka(r[c], r[d]);
    r[b] = (r[b] ^ r[c]).rotate_right(24);
    r[a] = a2_flamka(r[a], r[b]);
    r[d] = (r[d] ^ r[a]).rotate_right(16);
    r[c] = a2_flamka(r[c], r[d]);
    r[b] = (r[b] ^ r[c]).rotate_right(63);
}

pub(super) fn a2_perm16(r: &mut [u64; 128], idx: [usize; 16]) {
    a2_g(r, idx[0], idx[4], idx[8], idx[12]);
    a2_g(r, idx[1], idx[5], idx[9], idx[13]);
    a2_g(r, idx[2], idx[6], idx[10], idx[14]);
    a2_g(r, idx[3], idx[7], idx[11], idx[15]);
    a2_g(r, idx[0], idx[5], idx[10], idx[15]);
    a2_g(r, idx[1], idx[6], idx[11], idx[12]);
    a2_g(r, idx[2], idx[7], idx[8], idx[13]);
    a2_g(r, idx[3], idx[4], idx[9], idx[14]);
}

pub(super) fn a2_fill_block(prev: &[u64; 128], ref_b: &[u64; 128], next: &mut [u64; 128], with_xor: bool) {
    let mut r = [0u64; 128];
    for i in 0..128 {
        r[i] = prev[i] ^ ref_b[i];
    }
    let mut z = r;
    for row in 0..8 {
        let s = row * 16;
        a2_perm16(&mut z, [s, s+1, s+2, s+3, s+4, s+5, s+6, s+7, s+8, s+9, s+10, s+11, s+12, s+13, s+14, s+15]);
    }
    for col in 0..8 {
        let s = col * 2;
        a2_perm16(&mut z, [s, s+1, s+16, s+17, s+32, s+33, s+48, s+49, s+64, s+65, s+80, s+81, s+96, s+97, s+112, s+113]);
    }
    for i in 0..128 {
        let val = r[i] ^ z[i];
        next[i] = if with_xor { next[i] ^ val } else { val };
    }
}

pub(crate) fn argon2id(password: &[u8], salt: &[u8], mem_kib: u32, iters: u32, out_len: usize) -> Vec<u8> {
    let m_req = mem_kib.max(8);
    let seg_len = (m_req / 4) as usize;
    let m_blocks = seg_len * 4;
    let t_cost = iters.max(1);
    let ol = out_len.clamp(4, 1024);

    let mut h0_in = Vec::with_capacity(44 + password.len() + salt.len());
    for &w in &[1u32, ol as u32, m_blocks as u32, t_cost, 0x13u32, 2u32, password.len() as u32] {
        h0_in.extend_from_slice(&w.to_le_bytes());
    }
    h0_in.extend_from_slice(password);
    h0_in.extend_from_slice(&(salt.len() as u32).to_le_bytes());
    h0_in.extend_from_slice(salt);
    h0_in.extend_from_slice(&0u32.to_le_bytes());
    h0_in.extend_from_slice(&0u32.to_le_bytes());
    let h0 = blake2b_hash(64, &h0_in);

    let mut mem = vec![[0u64; 128]; m_blocks];
    for (idx, slot) in mem.iter_mut().enumerate().take(2) {
        let mut seed = [0u8; 72];
        seed[..64].copy_from_slice(&h0);
        seed[64..68].copy_from_slice(&(idx as u32).to_le_bytes());
        let blk = argon2_h_prime(1024, &seed);
        for (w, ch) in slot.iter_mut().zip(blk.chunks_exact(8)) {
            *w = u64::from_le_bytes(ch.try_into().unwrap());
        }
    }

    let zero_blk = [0u64; 128];
    for pass in 0..t_cost as usize {
        for slice in 0..4usize {
            let data_indep = pass == 0 && slice < 2;
            let start_idx = if pass == 0 && slice == 0 { 2 } else { 0 };
            let mut addr_in = [0u64; 128];
            let mut addr_blk = [0u64; 128];
            if data_indep {
                addr_in[0] = pass as u64;
                addr_in[1] = 0;
                addr_in[2] = slice as u64;
                addr_in[3] = m_blocks as u64;
                addr_in[4] = t_cost as u64;
                addr_in[5] = 2;
            }
            for idx in start_idx..seg_len {
                let cur = slice * seg_len + idx;
                let prev = if cur == 0 { m_blocks - 1 } else { cur - 1 };
                let j1 = if data_indep {
                    if idx == start_idx || idx % 128 == 0 {
                        addr_in[6] += 1;
                        let mut tmp = [0u64; 128];
                        a2_fill_block(&zero_blk, &addr_in, &mut tmp, false);
                        a2_fill_block(&zero_blk, &tmp, &mut addr_blk, false);
                    }
                    addr_blk[idx % 128] & 0xffff_ffff
                } else {
                    mem[prev][0] & 0xffff_ffff
                };
                let area = if pass == 0 {
                    slice * seg_len + idx - 1
                } else {
                    m_blocks - seg_len + idx - 1
                };
                let start_pos = if pass == 0 { 0 } else { ((slice + 1) % 4) * seg_len };
                let x = (j1 * j1) >> 32;
                let y = ((area as u64) * x) >> 32;
                let zz = (area as u64) - 1 - y;
                let ref_pos = (start_pos + (zz as usize)) % m_blocks;
                let prev_copy = mem[prev];
                let ref_copy = mem[ref_pos];
                a2_fill_block(&prev_copy, &ref_copy, &mut mem[cur], pass > 0);
            }
        }
    }

    let mut final_bytes = [0u8; 1024];
    for (i, &w) in mem[m_blocks - 1].iter().enumerate() {
        final_bytes[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    argon2_h_prime(ol, &final_bytes)
}
