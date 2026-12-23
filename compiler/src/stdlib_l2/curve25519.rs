//! X25519 key exchange and Ed25519 signatures.

use super::*;

// --- Curve25519 / X25519 + Ed25519 (TweetNaCl 16x64-bit limbs modulo 2^255 - 19) ---
pub(super) type Gf = [i64; 16];

pub(super) const GF0: Gf = [0; 16];

pub(super) const GF1: Gf = [1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];

pub(super) const D_CONST: Gf = [0x78a3,0x1359,0x4dca,0x75eb,0xd8ab,0x4141,0x0a4d,0x0070,0xe898,0x7779,0x4079,0x8cc7,0xfe73,0x2b6f,0x6cee,0x5203];

pub(super) const D2_CONST: Gf = [0xf159,0x26b2,0x9b94,0xebd6,0xb156,0x8283,0x149a,0x00e0,0xd130,0xeef3,0x80f2,0x198e,0xfce7,0x56df,0xd9dc,0x2406];

pub(super) const X_BASE: Gf = [0xd51a,0x8f25,0x2d60,0xc956,0xa7b2,0x9525,0xc760,0x692c,0xdc5c,0xfdd6,0xe231,0xc0a4,0x53fe,0xcd6e,0x36d3,0x2169];

pub(super) const Y_BASE: Gf = [0x6658,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666];

pub(super) const I_CONST: Gf = [0xa0b0,0x4a0e,0x1b27,0xc4ee,0xe478,0xad2f,0x1806,0x2f43,0xd7a7,0x3dfb,0x0099,0x2b4d,0xdf0b,0x4fc1,0x2480,0x2b83];

pub(super) const ED_L: [u64; 32] = [0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0x10];

pub(super) fn gf_car(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        o[(i + 1) * usize::from(i < 15)] += c - 1 + 37 * (c - 1) * i64::from(i == 15);
        o[i] -= c << 16;
    }
}

pub(super) fn gf_sel(p: &mut Gf, q: &mut Gf, b: i32) {
    let c = !(b as i64 - 1);
    for i in 0..16 { let t = c & (p[i] ^ q[i]); p[i] ^= t; q[i] ^= t; }
}

pub(super) fn gf_pack(o: &mut [u8; 32], n: &Gf) {
    let mut m = [0i64; 16];
    let mut t = *n;
    gf_car(&mut t); gf_car(&mut t); gf_car(&mut t);
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 { m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1); m[i - 1] &= 0xffff; }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = ((m[15] >> 16) & 1) as i32;
        m[14] &= 0xffff;
        gf_sel(&mut t, &mut m, 1 - b);
    }
    for i in 0..16 { o[2 * i] = (t[i] & 0xff) as u8; o[2 * i + 1] = (t[i] >> 8) as u8; }
}

pub(super) fn gf_unpack(n: &[u8; 32]) -> Gf {
    let mut o = GF0;
    for i in 0..16 { o[i] = (n[2 * i] as i64) + ((n[2 * i + 1] as i64) << 8); }
    o[15] &= 0x7fff;
    o
}

pub(super) fn gf_a(a: &Gf, b: &Gf) -> Gf { let mut o = GF0; for i in 0..16 { o[i] = a[i] + b[i]; } o }

pub(super) fn gf_z(a: &Gf, b: &Gf) -> Gf { let mut o = GF0; for i in 0..16 { o[i] = a[i] - b[i]; } o }

pub(super) fn gf_m(a: &Gf, b: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 { for j in 0..16 { t[i + j] += a[i] * b[j]; } }
    for i in 0..15 { t[i] += 38 * t[i + 16]; }
    let mut o = GF0;
    o.copy_from_slice(&t[..16]);
    gf_car(&mut o); gf_car(&mut o); o
}

pub(super) fn gf_s(a: &Gf) -> Gf { gf_m(a, a) }

pub(super) fn gf_inv(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=253).rev() { c = gf_s(&c); if a != 2 && a != 4 { c = gf_m(&c, i); } }
    c
}

pub(super) fn gf_pow2523(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=250).rev() { c = gf_s(&c); if a != 1 { c = gf_m(&c, i); } }
    c
}

pub(super) fn gf_neq(a: &Gf, b: &Gf) -> i32 {
    let (mut c, mut d) = ([0u8; 32], [0u8; 32]);
    gf_pack(&mut c, a); gf_pack(&mut d, b);
    i32::from(c != d)
}

pub(super) fn par25519(a: &Gf) -> u8 { let mut d = [0u8; 32]; gf_pack(&mut d, a); d[0] & 1 }

pub(crate) fn x25519_scalarmult(n: &[u8; 32], p: &[u8; 32]) -> [u8; 32] {
    let mut z = *n;
    z[31] = (n[31] & 127) | 64; z[0] &= 248;
    let x = gf_unpack(p);
    let mut a = GF1; let mut b = x; let mut c = GF0; let mut d = GF1;
    let c121665: Gf = [0xDB41,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
    for i in (0..=254).rev() {
        let r = ((z[i >> 3] >> (i & 7)) & 1) as i32;
        gf_sel(&mut a, &mut b, r); gf_sel(&mut c, &mut d, r);
        let e = gf_a(&a, &c); a = gf_z(&a, &c); c = gf_a(&b, &d); b = gf_z(&b, &d);
        d = gf_s(&e); let f = gf_s(&a); a = gf_m(&c, &a); c = gf_m(&b, &e);
        let e2 = gf_a(&a, &c); a = gf_z(&a, &c); b = gf_s(&a);
        c = gf_z(&d, &f); a = gf_m(&c, &c121665); a = gf_a(&a, &d);
        c = gf_m(&c, &a); a = gf_m(&d, &f); d = gf_m(&b, &x); b = gf_s(&e2);
        gf_sel(&mut a, &mut b, r); gf_sel(&mut c, &mut d, r);
    }
    let inv = gf_inv(&c);
    let mut out = [0u8; 32];
    gf_pack(&mut out, &gf_m(&a, &inv));
    out
}

pub(super) fn ed_add(p: &mut [Gf; 4], q: &[Gf; 4]) {
    let a = gf_m(&gf_z(&p[1], &p[0]), &gf_z(&q[1], &q[0]));
    let b = gf_m(&gf_a(&p[1], &p[0]), &gf_a(&q[1], &q[0]));
    let c = gf_m(&gf_m(&p[3], &q[3]), &D2_CONST);
    let d = gf_m(&gf_a(&p[2], &p[2]), &q[2]);
    let e = gf_z(&b, &a); let f = gf_z(&d, &c);
    let g = gf_a(&d, &c); let h = gf_a(&b, &a);
    p[0] = gf_m(&e, &f); p[1] = gf_m(&h, &g); p[2] = gf_m(&g, &f); p[3] = gf_m(&e, &h);
}

pub(super) fn ed_cswap(p: &mut [Gf; 4], q: &mut [Gf; 4], b: i32) {
    for i in 0..4 { gf_sel(&mut p[i], &mut q[i], b); }
}

pub(super) fn ed_pack(r: &mut [u8; 32], p: &[Gf; 4]) {
    let zi = gf_inv(&p[2]);
    let tx = gf_m(&p[0], &zi);
    let ty = gf_m(&p[1], &zi);
    gf_pack(r, &ty);
    r[31] ^= par25519(&tx) << 7;
}

pub(super) fn ed_scalarmult(p: &mut [Gf; 4], q: &[Gf; 4], s: &[u8; 32]) {
    p[0] = GF0; p[1] = GF1; p[2] = GF1; p[3] = GF0;
    let mut qb = *q;
    for i in (0..=255).rev() {
        let b = ((s[i >> 3] >> (i & 7)) & 1) as i32;
        ed_cswap(p, &mut qb, b);
        let p_copy = *p;
        ed_add(&mut qb, &p_copy);
        ed_add(p, &p_copy);
        ed_cswap(p, &mut qb, b);
    }
}

pub(super) fn ed_scalarbase(p: &mut [Gf; 4], s: &[u8; 32]) {
    let q = [X_BASE, Y_BASE, GF1, gf_m(&X_BASE, &Y_BASE)];
    ed_scalarmult(p, &q, s);
}

pub(super) fn ed_mod_l(r: &mut [u8; 32], x: &mut [i64; 64]) {
    for i in (32..=63).rev() {
        let mut carry = 0i64;
        for j in (i - 32)..(i - 12) {
            x[j] += carry - 16 * x[i] * (ED_L[j - (i - 32)] as i64);
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
        }
        x[i - 12] += carry;
        x[i] = 0;
    }
    let mut carry = 0i64;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * (ED_L[j] as i64);
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 { x[j] -= carry * (ED_L[j] as i64); }
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        r[i] = (x[i] & 255) as u8;
    }
}

pub(super) fn ed_reduce(r: &mut [u8; 64]) {
    let mut x = [0i64; 64];
    for i in 0..64 { x[i] = r[i] as i64; r[i] = 0; }
    let mut out = [0u8; 32];
    ed_mod_l(&mut out, &mut x);
    r[..32].copy_from_slice(&out);
}

pub(super) fn ed_unpackneg(r: &mut [Gf; 4], p: &[u8; 32]) -> Result<(), ()> {
    let t = GF1;
    let mut chk;
    let y = gf_unpack(p);
    let mut num = gf_s(&y);
    let mut den = gf_m(&num, &D_CONST);
    num = gf_z(&num, &t);
    den = gf_a(&den, &t);
    let den2 = gf_s(&den);
    let den4 = gf_s(&den2);
    let den7 = gf_m(&den4, &gf_m(&den2, &den));
    let base = gf_m(&num, &den7);
    let mut rx = gf_m(&gf_m(&num, &gf_m(&den2, &den)), &gf_pow2523(&base));
    chk = gf_m(&gf_s(&rx), &den);
    if gf_neq(&chk, &num) != 0 { rx = gf_m(&rx, &I_CONST); }
    chk = gf_m(&gf_s(&rx), &den);
    if gf_neq(&chk, &num) != 0 { return Err(()); }
    if par25519(&rx) == (p[31] >> 7) { rx = gf_z(&GF0, &rx); }
    r[0] = rx; r[1] = y; r[2] = GF1; r[3] = gf_m(&rx, &y);
    Ok(())
}

pub(crate) fn ed25519_keypair_from_seed(seed: &[u8; 32]) -> ([u8; 32], [u8; 64]) {
    let mut d = sha512_digest(seed);
    d[0] &= 248; d[31] &= 127; d[31] |= 64;
    let mut p = [GF0; 4];
    let s: [u8; 32] = d[..32].try_into().unwrap();
    ed_scalarbase(&mut p, &s);
    let mut pk = [0u8; 32];
    ed_pack(&mut pk, &p);
    let mut sk = [0u8; 64];
    sk[..32].copy_from_slice(seed);
    sk[32..64].copy_from_slice(&pk);
    (pk, sk)
}

pub(crate) fn ed25519_sign(sk: &[u8], msg: &[u8]) -> Result<[u8; 64], String> {
    if !matches!(sk.len(), 32 | 64) {
        return Err("crypto.ed25519_sign: secret key must be 32 or 64 bytes".into());
    }
    let seed: [u8; 32] = sk[..32].try_into().unwrap();
    let (pk, _) = if sk.len() == 64 {
        (sk[32..64].try_into().unwrap(), [0u8; 64])
    } else {
        ed25519_keypair_from_seed(&seed)
    };
    let mut d = sha512_digest(&seed);
    d[0] &= 248; d[31] &= 127; d[31] |= 64;
    let mut r_in = Vec::with_capacity(32 + msg.len());
    r_in.extend_from_slice(&d[32..64]);
    r_in.extend_from_slice(msg);
    let mut r = sha512_digest(&r_in);
    ed_reduce(&mut r);
    let r_scalar: [u8; 32] = r[..32].try_into().unwrap();
    let mut p = [GF0; 4];
    ed_scalarbase(&mut p, &r_scalar);
    let mut sig = [0u8; 64];
    let mut r_bytes = [0u8; 32];
    ed_pack(&mut r_bytes, &p);
    sig[..32].copy_from_slice(&r_bytes);
    let mut h_in = Vec::with_capacity(64 + msg.len());
    h_in.extend_from_slice(&r_bytes);
    h_in.extend_from_slice(&pk);
    h_in.extend_from_slice(msg);
    let mut h = sha512_digest(&h_in);
    ed_reduce(&mut h);
    let mut x = [0i64; 64];
    for i in 0..32 { x[i] = r[i] as i64; }
    for i in 0..32 { for j in 0..32 { x[i + j] += (h[i] as i64) * (d[j] as i64); } }
    let mut s_out = [0u8; 32];
    ed_mod_l(&mut s_out, &mut x);
    sig[32..64].copy_from_slice(&s_out);
    Ok(sig)
}

pub(crate) fn ed25519_verify(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    if pk.len() != 32 || sig.len() != 64 || (sig[63] & 224) != 0 {
        return false;
    }
    let mut p = [GF0; 4];
    let pk_arr: [u8; 32] = pk.try_into().unwrap();
    if ed_unpackneg(&mut p, &pk_arr).is_err() {
        return false;
    }
    let mut h_in = Vec::with_capacity(64 + msg.len());
    h_in.extend_from_slice(&sig[..32]);
    h_in.extend_from_slice(pk);
    h_in.extend_from_slice(msg);
    let mut h = sha512_digest(&h_in);
    ed_reduce(&mut h);
    let mut q = [GF0; 4];
    let mut r = [GF0; 4];
    let h_arr: [u8; 32] = h[..32].try_into().unwrap();
    let s_arr: [u8; 32] = sig[32..64].try_into().unwrap();
    ed_scalarmult(&mut q, &p, &h_arr);
    ed_scalarbase(&mut r, &s_arr);
    ed_add(&mut q, &r);
    let mut t = [0u8; 32];
    ed_pack(&mut t, &q);
    t == sig[..32]
}
