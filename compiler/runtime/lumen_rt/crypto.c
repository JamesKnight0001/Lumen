
/* ---- crypto.* Wave L.2a primitives ------------------------------------- */

static inline uint64_t l2_rotr64(uint64_t x, int n) { return (x >> n) | (x << (64 - n)); }
static inline uint32_t l2_rotr32(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }
static inline uint32_t l2_rotl32(uint32_t x, int n) { return (x << n) | (x >> (32 - n)); }

static void l2_sha512_raw(const uint8_t *msg, size_t len, uint8_t out[64]) {
    static const uint64_t K[80] = {
        0x428a2f98d728ae22ULL,0x7137449123ef65cdULL,0xb5c0fbcfec4d3b2fULL,0xe9b5dba58189dbbcULL,
        0x3956c25bf348b538ULL,0x59f111f1b605d019ULL,0x923f82a4af194f9bULL,0xab1c5ed5da6d8118ULL,
        0xd807aa98a3030242ULL,0x12835b0145706fbeULL,0x243185be4ee4b28cULL,0x550c7dc3d5ffb4e2ULL,
        0x72be5d74f27b896fULL,0x80deb1fe3b1696b1ULL,0x9bdc06a725c71235ULL,0xc19bf174cf692694ULL,
        0xe49b69c19ef14ad2ULL,0xefbe4786384f25e3ULL,0x0fc19dc68b8cd5b5ULL,0x240ca1cc77ac9c65ULL,
        0x2de92c6f592b0275ULL,0x4a7484aa6ea6e483ULL,0x5cb0a9dcbd41fbd4ULL,0x76f988da831153b5ULL,
        0x983e5152ee66dfabULL,0xa831c66d2db43210ULL,0xb00327c898fb213fULL,0xbf597fc7beef0ee4ULL,
        0xc6e00bf33da88fc2ULL,0xd5a79147930aa725ULL,0x06ca6351e003826fULL,0x142929670a0e6e70ULL,
        0x27b70a8546d22ffcULL,0x2e1b21385c26c926ULL,0x4d2c6dfc5ac42aedULL,0x53380d139d95b3dfULL,
        0x650a73548baf63deULL,0x766a0abb3c77b2a8ULL,0x81c2c92e47edaee6ULL,0x92722c851482353bULL,
        0xa2bfe8a14cf10364ULL,0xa81a664bbc423001ULL,0xc24b8b70d0f89791ULL,0xc76c51a30654be30ULL,
        0xd192e819d6ef5218ULL,0xd69906245565a910ULL,0xf40e35855771202aULL,0x106aa07032bbd1b8ULL,
        0x19a4c116b8d2d0c8ULL,0x1e376c085141ab53ULL,0x2748774cdf8eeb99ULL,0x34b0bcb5e19b48a8ULL,
        0x391c0cb3c5c95a63ULL,0x4ed8aa4ae3418acbULL,0x5b9cca4f7763e373ULL,0x682e6ff3d6b2b8a3ULL,
        0x748f82ee5defb2fcULL,0x78a5636f43172f60ULL,0x84c87814a1f0ab72ULL,0x8cc702081a6439ecULL,
        0x90befffa23631e28ULL,0xa4506cebde82bde9ULL,0xbef9a3f7b2c67915ULL,0xc67178f2e372532bULL,
        0xca273eceea26619cULL,0xd186b8c721c0c207ULL,0xeada7dd6cde0eb1eULL,0xf57d4f7fee6ed178ULL,
        0x06f067aa72176fbaULL,0x0a637dc5a2c898a6ULL,0x113f9804bef90daeULL,0x1b710b35131c471bULL,
        0x28db77f523047d84ULL,0x32caab7b40c72493ULL,0x3c9ebe0a15c9bebcULL,0x431d67c49c100d4cULL,
        0x4cc5d4becb3e42b6ULL,0x597f299cfc657e2aULL,0x5fcb6fab3ad6faecULL,0x6c44198c4a475817ULL
    };
    uint64_t h[8] = {
        0x6a09e667f3bcc908ULL,0xbb67ae8584caa73bULL,0x3c6ef372fe94f82bULL,0xa54ff53a5f1d36f1ULL,
        0x510e527fade682d1ULL,0x9b05688c2b3e6c1fULL,0x1f83d9abfb41bd6bULL,0x5be0cd19137e2179ULL
    };
    size_t rem2 = (len + 1 + 16) % 128;
    size_t pad_len = len + 1 + (rem2 ? (128 - rem2) : 0) + 16;
    uint8_t *buf = (uint8_t *)rt_alloc_zero(pad_len, 1);
    if (len) memcpy(buf, msg, len);
    buf[len] = 0x80;
    l2_w64be(buf + pad_len - 8, (uint64_t)len * 8ULL);
    for (size_t off = 0; off < pad_len; off += 128) {
        uint64_t w[80];
        for (int i = 0; i < 16; i++) w[i] = l2_r64be(buf + off + i * 8);
        for (int i = 16; i < 80; i++) {
            uint64_t s0 = l2_rotr64(w[i-15], 1) ^ l2_rotr64(w[i-15], 8) ^ (w[i-15] >> 7);
            uint64_t s1 = l2_rotr64(w[i-2], 19) ^ l2_rotr64(w[i-2], 61) ^ (w[i-2] >> 6);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint64_t a=h[0], b=h[1], c=h[2], d=h[3], e=h[4], f=h[5], g=h[6], hh=h[7];
        for (int i = 0; i < 80; i++) {
            uint64_t s1 = l2_rotr64(e, 14) ^ l2_rotr64(e, 18) ^ l2_rotr64(e, 41);
            uint64_t ch = (e & f) ^ ((~e) & g);
            uint64_t t1 = hh + s1 + ch + K[i] + w[i];
            uint64_t s0 = l2_rotr64(a, 28) ^ l2_rotr64(a, 34) ^ l2_rotr64(a, 39);
            uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint64_t t2 = s0 + maj;
            hh=g; g=f; f=e; e=d+t1; d=c; c=b; b=a; a=t1+t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    free(buf);
    for (int i = 0; i < 8; i++) l2_w64be(out + i * 8, h[i]);
}

LumenVal lumen_crypto_sha1(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "crypto.sha1");
    uint32_t h[5] = {0x67452301u, 0xEFCDAB89u, 0x98BADCFEu, 0x10325476u, 0xC3D2E1F0u};
    /* The data, 0x80, zeros and the length in bits, in blocks of 64 bytes. */
    size_t blocks = (n + 8) / 64 + 1;
    for (size_t b = 0; b < blocks; b++) {
        uint8_t block[64] = {0};
        uint32_t w[80], v[5];
        size_t at = b * 64;
        if (at < n) memcpy(block, d + at, n - at < 64 ? n - at : 64);
        if (n >= at && n - at < 64) block[n - at] = 0x80;
        if (b == blocks - 1)
            for (int i = 0; i < 8; i++) block[56 + i] = (uint8_t)(((uint64_t)n * 8) >> (56 - 8 * i));
        for (int i = 0; i < 16; i++)
            w[i] = (uint32_t)block[4 * i] << 24 | (uint32_t)block[4 * i + 1] << 16
                | (uint32_t)block[4 * i + 2] << 8 | block[4 * i + 3];
        for (int i = 16; i < 80; i++) w[i] = l2_rotl32(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        memcpy(v, h, sizeof v);
        for (int i = 0; i < 80; i++) {
            uint32_t f = i < 20 ? ((v[1] & v[2]) | (~v[1] & v[3])) + 0x5A827999u
                : i < 40 ? (v[1] ^ v[2] ^ v[3]) + 0x6ED9EBA1u
                : i < 60 ? ((v[1] & v[2]) | (v[1] & v[3]) | (v[2] & v[3])) + 0x8F1BBCDCu
                : (v[1] ^ v[2] ^ v[3]) + 0xCA62C1D6u;
            uint32_t next = l2_rotl32(v[0], 5) + f + v[4] + w[i];
            v[4] = v[3];
            v[3] = v[2];
            v[2] = l2_rotl32(v[1], 30);
            v[1] = v[0];
            v[0] = next;
        }
        for (int i = 0; i < 5; i++) h[i] += v[i];
    }
    rt_scratch_free(d);
    uint8_t out[20];
    for (int i = 0; i < 20; i++) out[i] = (uint8_t)(h[i / 4] >> (24 - 8 * (i % 4)));
    return rt_bytes_to_hex_val(out, 20);
}

LumenVal lumen_crypto_sha512(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "crypto.sha512");
    uint8_t dig[64]; l2_sha512_raw(d, n, dig); rt_scratch_free(d);
    return rt_bytes_to_hex_val(dig, 64);
}

static void l2_b3_g(uint32_t s[16], size_t a, size_t b, size_t c, size_t d, uint32_t mx, uint32_t my) {
    s[a] = s[a] + s[b] + mx; s[d] = l2_rotr32(s[d] ^ s[a], 16);
    s[c] = s[c] + s[d];      s[b] = l2_rotr32(s[b] ^ s[c], 12);
    s[a] = s[a] + s[b] + my; s[d] = l2_rotr32(s[d] ^ s[a], 8);
    s[c] = s[c] + s[d];      s[b] = l2_rotr32(s[b] ^ s[c], 7);
}
static void l2_b3_compress(const uint32_t cv[8], const uint8_t blk[64], uint64_t ctr, uint32_t blen, uint32_t flags, uint32_t out[16]) {
    static const uint32_t IV[8] = {0x6A09E667U,0xBB67AE85U,0x3C6EF372U,0xA54FF53AU,0x510E527FU,0x9B05688CU,0x1F83D9ABU,0x5BE0CD19U};
    static const uint8_t PERM[16] = {2,6,3,10,7,0,4,13,1,11,12,5,9,14,15,8};
    uint32_t m[16], s[16];
    for (int i = 0; i < 16; i++) m[i] = l2_r32le(blk + i * 4);
    for (int i = 0; i < 8; i++) s[i] = cv[i];
    for (int i = 0; i < 4; i++) s[8 + i] = IV[i];
    s[12] = (uint32_t)ctr; s[13] = (uint32_t)(ctr >> 32); s[14] = blen; s[15] = flags;
    for (int r = 0; r < 7; r++) {
        l2_b3_g(s,0,4,8,12,m[0],m[1]); l2_b3_g(s,1,5,9,13,m[2],m[3]); l2_b3_g(s,2,6,10,14,m[4],m[5]); l2_b3_g(s,3,7,11,15,m[6],m[7]);
        l2_b3_g(s,0,5,10,15,m[8],m[9]); l2_b3_g(s,1,6,11,12,m[10],m[11]); l2_b3_g(s,2,7,8,13,m[12],m[13]); l2_b3_g(s,3,4,9,14,m[14],m[15]);
        uint32_t nm[16]; for (int i = 0; i < 16; i++) nm[i] = m[PERM[i]]; memcpy(m, nm, sizeof m);
    }
    for (int i = 0; i < 8; i++) { s[i] ^= s[i + 8]; s[i + 8] ^= cv[i]; }
    memcpy(out, s, sizeof s);
}

static void l2_blake3_raw(const uint8_t *inp, size_t len, uint8_t out[32]) {
    static const uint32_t IV[8] = {0x6A09E667U,0xBB67AE85U,0x3C6EF372U,0xA54FF53AU,0x510E527FU,0x9B05688CU,0x1F83D9ABU,0x5BE0CD19U};
    uint32_t stack[64][8]; size_t sp = 0;
    size_t nchunks = len ? ((len + 1023) / 1024) : 1;
    uint32_t out_cv[8] = {0}, out_w[16] = {0}; uint8_t last_blk[64]; uint64_t last_ctr = 0; uint32_t last_len = 0, last_flg = 0;
    for (size_t ci = 0; ci < nchunks; ci++) {
        size_t cs = ci * 1024, ce = cs + 1024; if (ce > len) ce = len;
        size_t clen = ce - cs;
        uint32_t cv[8]; memcpy(cv, IV, sizeof cv);
        size_t nb = clen ? ((clen + 63) / 64) : 1;
        for (size_t bi = 0; bi < nb; bi++) {
            size_t bs = cs + bi * 64, be = bs + 64; if (be > ce) be = ce;
            uint32_t flg = 0;
            if (bi == 0) flg |= 1U;
            if (bi + 1 == nb) flg |= 2U;
            uint8_t blk[64]; memset(blk, 0, sizeof blk);
            if (be > bs) memcpy(blk, inp + bs, be - bs);
            if (ci + 1 == nchunks && nchunks == 1 && bi + 1 == nb) {
                memcpy(out_cv, cv, sizeof cv); memcpy(last_blk, blk, 64);
                last_ctr = (uint64_t)ci; last_len = (uint32_t)(be - bs); last_flg = flg | 8U;
            } else {
                uint32_t res[16]; l2_b3_compress(cv, blk, (uint64_t)ci, (uint32_t)(be - bs), flg, res);
                memcpy(cv, res, sizeof cv);
            }
        }
        if (nchunks == 1) break;
        uint64_t total = (uint64_t)(ci + 1);
        uint32_t cur[8]; memcpy(cur, cv, sizeof cur);
        if (ci + 1 < nchunks) {
            while ((total & 1ULL) == 0ULL) {
                uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
                uint8_t pblk[64];
                for (int i = 0; i < 8; i++) { l2_w32le(pblk + i * 4, left[i]); l2_w32le(pblk + 32 + i * 4, cur[i]); }
                uint32_t res[16]; l2_b3_compress(IV, pblk, 0, 64, 4U, res); memcpy(cur, res, sizeof cur);
                total >>= 1;
            }
            memcpy(stack[sp++], cur, sizeof cur);
        } else {
            while (sp > 1) {
                uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
                uint8_t pblk[64];
                for (int i = 0; i < 8; i++) { l2_w32le(pblk + i * 4, left[i]); l2_w32le(pblk + 32 + i * 4, cur[i]); }
                uint32_t res[16]; l2_b3_compress(IV, pblk, 0, 64, 4U, res); memcpy(cur, res, sizeof cur);
            }
            uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
            memcpy(out_cv, IV, sizeof IV);
            for (int i = 0; i < 8; i++) { l2_w32le(last_blk + i * 4, left[i]); l2_w32le(last_blk + 32 + i * 4, cur[i]); }
            last_ctr = 0; last_len = 64; last_flg = 4U | 8U;
        }
    }
    l2_b3_compress(out_cv, last_blk, last_ctr, last_len, last_flg, out_w);
    for (int i = 0; i < 8; i++) l2_w32le(out + i * 4, out_w[i]);
}

LumenVal lumen_crypto_blake3(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "crypto.blake3");
    uint8_t dig[32]; l2_blake3_raw(d, n, dig); rt_scratch_free(d);
    return rt_bytes_to_hex_val(dig, 32);
}

LumenVal lumen_crypto_hkdf_sha256(LumenVal ikmv, LumenVal saltv, LumenVal infov, LumenVal lenv) {
    size_t ikl=0, sl=0, il=0;
    uint8_t *ikm = rt_extract_bytes(ikmv, &ikl, "crypto.hkdf_sha256");
    uint8_t *salt = rt_extract_bytes(saltv, &sl, "crypto.hkdf_sha256");
    uint8_t *info = rt_extract_bytes(infov, &il, "crypto.hkdf_sha256");
    int64_t olen = lumen_to_int(lenv); if (olen < 0) olen = 0;
    /* RFC 5869: at most 255 blocks of 32 bytes. */
    if (olen > 255 * 32) lumen_die("crypto.hkdf_sha256: the length must be at most 8160 bytes");
    uint8_t zsalt[32] = {0}, prk[32];
    l2_hmac_sha256_raw(sl ? salt : zsalt, sl ? sl : 32, ikm, ikl, prk);
    uint8_t *okm = (uint8_t *)rt_alloc((size_t)olen ? (size_t)olen : 1);
    uint8_t t[32]; size_t tlen = 0, got = 0; uint8_t cnt = 1;
    uint8_t *blk = (uint8_t *)rt_alloc(32 + il + 1);
    while (got < (size_t)olen) {
        if (tlen) memcpy(blk, t, tlen);
        if (il) memcpy(blk + tlen, info, il);
        blk[tlen + il] = cnt++;
        l2_hmac_sha256_raw(prk, 32, blk, tlen + il + 1, t);
        tlen = 32;
        size_t take = (size_t)olen - got; if (take > 32) take = 32;
        memcpy(okm + got, t, take); got += take;
    }
    LumenVal v = l2_bytes_to_list(okm, (size_t)olen);
    free(blk); free(okm); rt_scratch_free(ikm); rt_scratch_free(salt); rt_scratch_free(info); return v;
}

LumenVal lumen_crypto_pbkdf2_sha256(LumenVal pv, LumenVal sv, LumenVal itv, LumenVal dklv) {
    size_t pl=0, sl=0;
    uint8_t *pass = rt_extract_bytes(pv, &pl, "crypto.pbkdf2_sha256");
    uint8_t *salt = rt_extract_bytes(sv, &sl, "crypto.pbkdf2_sha256");
    int64_t iters = lumen_to_int(itv); if (iters < 1) iters = 1;
    int64_t dklen = lumen_to_int(dklv); if (dklen < 0) dklen = 0;
    if (dklen > 1 << 20) lumen_die("crypto.pbkdf2_sha256: the length must be at most 1048576 bytes");
    if (dklen && iters > 20000000 / ((dklen + 31) / 32))
        lumen_die("crypto.pbkdf2_sha256: too much work: the rounds times the length in blocks of 32 bytes must be at most 20000000");
    uint8_t *out = (uint8_t *)rt_alloc((size_t)dklen ? (size_t)dklen : 1);
    uint8_t *sb = (uint8_t *)rt_alloc(sl + 4);
    if (sl) memcpy(sb, salt, sl);
    size_t blocks = ((size_t)dklen + 31) / 32, off = 0;
    for (size_t b = 1; b <= blocks; b++) {
        l2_w32be(sb + sl, (uint32_t)b);
        uint8_t u[32], t[32];
        l2_hmac_sha256_raw(pass, pl, sb, sl + 4, u);
        memcpy(t, u, 32);
        for (int64_t it = 1; it < iters; it++) {
            l2_hmac_sha256_raw(pass, pl, u, 32, u);
            for (int k = 0; k < 32; k++) t[k] ^= u[k];
        }
        size_t take = (size_t)dklen - off; if (take > 32) take = 32;
        memcpy(out + off, t, take); off += take;
    }
    LumenVal v = l2_bytes_to_list(out, (size_t)dklen);
    free(sb); free(out); rt_scratch_free(pass); rt_scratch_free(salt); return v;
}

/* BLAKE2b + RFC 9106 Argon2id */
static void l2_b2b_g(uint64_t v[16], int a, int b, int c, int d, uint64_t x, uint64_t y) {
    v[a] += v[b] + x; v[d] = l2_rotr64(v[d] ^ v[a], 32);
    v[c] += v[d];     v[b] = l2_rotr64(v[b] ^ v[c], 24);
    v[a] += v[b] + y; v[d] = l2_rotr64(v[d] ^ v[a], 16);
    v[c] += v[d];     v[b] = l2_rotr64(v[b] ^ v[c], 63);
}
static void l2_blake2b(size_t out_len, const uint8_t *data, size_t len, uint8_t *out) {
    static const uint64_t IV[8] = {
        0x6a09e667f3bcc908ULL,0xbb67ae8584caa73bULL,0x3c6ef372fe94f82bULL,0xa54ff53a5f1d36f1ULL,
        0x510e527fade682d1ULL,0x9b05688c2b3e6c1fULL,0x1f83d9abfb41bd6bULL,0x5be0cd19137e2179ULL
    };
    static const uint8_t SIG[12][16] = {
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15},{14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3},
        {11,8,12,0,5,2,15,13,10,14,3,6,7,1,9,4},{7,9,3,1,13,12,11,14,2,6,5,10,4,0,15,8},
        {9,0,5,7,2,4,10,15,14,1,11,12,6,8,3,13},{2,12,6,10,0,11,8,3,4,13,7,5,15,14,1,9},
        {12,5,1,15,14,13,4,10,0,7,6,3,9,2,8,11},{13,11,7,14,12,1,3,9,5,0,15,4,8,6,2,10},
        {6,15,14,9,11,3,0,8,12,2,13,7,1,4,10,5},{10,2,8,4,7,6,1,5,15,11,9,14,3,12,13,0},
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15},{14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3}
    };
    size_t ol = out_len < 1 ? 1 : (out_len > 64 ? 64 : out_len);
    uint64_t h[8]; memcpy(h, IV, sizeof h);
    h[0] ^= 0x01010000ULL ^ (uint64_t)ol;
    size_t pos = 0; uint64_t t = 0;
    while (len - pos > 128) {
        t += 128;
        uint64_t v[16], m[16];
        for (int i = 0; i < 16; i++) m[i] = l2_r64le(data + pos + i * 8);
        for (int i = 0; i < 8; i++) { v[i] = h[i]; v[8+i] = IV[i]; }
        v[12] ^= t;
        for (int r = 0; r < 12; r++) {
            l2_b2b_g(v,0,4,8,12,m[SIG[r][0]],m[SIG[r][1]]); l2_b2b_g(v,1,5,9,13,m[SIG[r][2]],m[SIG[r][3]]);
            l2_b2b_g(v,2,6,10,14,m[SIG[r][4]],m[SIG[r][5]]); l2_b2b_g(v,3,7,11,15,m[SIG[r][6]],m[SIG[r][7]]);
            l2_b2b_g(v,0,5,10,15,m[SIG[r][8]],m[SIG[r][9]]); l2_b2b_g(v,1,6,11,12,m[SIG[r][10]],m[SIG[r][11]]);
            l2_b2b_g(v,2,7,8,13,m[SIG[r][12]],m[SIG[r][13]]); l2_b2b_g(v,3,4,9,14,m[SIG[r][14]],m[SIG[r][15]]);
        }
        for (int i = 0; i < 8; i++) h[i] ^= v[i] ^ v[i+8];
        pos += 128;
    }
    uint8_t last[128] = {0}; size_t rem = len - pos;
    if (rem) memcpy(last, data + pos, rem);
    t += rem;
    uint64_t v[16], m[16];
    for (int i = 0; i < 16; i++) m[i] = l2_r64le(last + i * 8);
    for (int i = 0; i < 8; i++) { v[i] = h[i]; v[8+i] = IV[i]; }
    v[12] ^= t; v[14] = ~v[14];
    for (int r = 0; r < 12; r++) {
        l2_b2b_g(v,0,4,8,12,m[SIG[r][0]],m[SIG[r][1]]); l2_b2b_g(v,1,5,9,13,m[SIG[r][2]],m[SIG[r][3]]);
        l2_b2b_g(v,2,6,10,14,m[SIG[r][4]],m[SIG[r][5]]); l2_b2b_g(v,3,7,11,15,m[SIG[r][6]],m[SIG[r][7]]);
        l2_b2b_g(v,0,5,10,15,m[SIG[r][8]],m[SIG[r][9]]); l2_b2b_g(v,1,6,11,12,m[SIG[r][10]],m[SIG[r][11]]);
        l2_b2b_g(v,2,7,8,13,m[SIG[r][12]],m[SIG[r][13]]); l2_b2b_g(v,3,4,9,14,m[SIG[r][14]],m[SIG[r][15]]);
    }
    for (int i = 0; i < 8; i++) h[i] ^= v[i] ^ v[i+8];
    uint8_t full[64];
    for (int i = 0; i < 8; i++) l2_w64le(full + i * 8, h[i]);
    memcpy(out, full, ol);
}

static void l2_argon2_h_prime(size_t out_len, const uint8_t *inp, size_t in_len, uint8_t *out) {
    uint8_t *buf = (uint8_t *)rt_alloc(4 + in_len);
    l2_w32le(buf, (uint32_t)out_len);
    if (in_len) memcpy(buf + 4, inp, in_len);
    if (out_len <= 64) { l2_blake2b(out_len, buf, 4 + in_len, out); free(buf); return; }
    uint8_t v[64]; l2_blake2b(64, buf, 4 + in_len, v); free(buf);
    memcpy(out, v, 32);
    size_t pos = 32, r = ((out_len + 31) / 32) - 2;
    for (size_t i = 2; i <= r; i++) {
        l2_blake2b(64, v, 64, v);
        memcpy(out + pos, v, 32); pos += 32;
    }
    size_t last_len = out_len - 32 * r;
    l2_blake2b(last_len, v, 64, out + pos);
}

static inline uint64_t l2_flamka(uint64_t x, uint64_t y) {
    return x + y + 2ULL * ((x & 0xffffffffULL) * (y & 0xffffffffULL));
}
static void l2_a2_g(uint64_t r[128], int a, int b, int c, int d) {
    r[a] = l2_flamka(r[a], r[b]); r[d] = l2_rotr64(r[d] ^ r[a], 32);
    r[c] = l2_flamka(r[c], r[d]); r[b] = l2_rotr64(r[b] ^ r[c], 24);
    r[a] = l2_flamka(r[a], r[b]); r[d] = l2_rotr64(r[d] ^ r[a], 16);
    r[c] = l2_flamka(r[c], r[d]); r[b] = l2_rotr64(r[b] ^ r[c], 63);
}
static void l2_a2_perm16(uint64_t r[128], const int *idx) {
    l2_a2_g(r,idx[0],idx[4],idx[8],idx[12]); l2_a2_g(r,idx[1],idx[5],idx[9],idx[13]);
    l2_a2_g(r,idx[2],idx[6],idx[10],idx[14]); l2_a2_g(r,idx[3],idx[7],idx[11],idx[15]);
    l2_a2_g(r,idx[0],idx[5],idx[10],idx[15]); l2_a2_g(r,idx[1],idx[6],idx[11],idx[12]);
    l2_a2_g(r,idx[2],idx[7],idx[8],idx[13]); l2_a2_g(r,idx[3],idx[4],idx[9],idx[14]);
}
static void l2_a2_fill(const uint64_t prev[128], const uint64_t refb[128], uint64_t next[128], int with_xor) {
    uint64_t r[128], z[128];
    for (int i = 0; i < 128; i++) { r[i] = prev[i] ^ refb[i]; z[i] = r[i]; }
    for (int row = 0; row < 8; row++) {
        int s = row * 16;
        int idx[16] = {s,s+1,s+2,s+3,s+4,s+5,s+6,s+7,s+8,s+9,s+10,s+11,s+12,s+13,s+14,s+15};
        l2_a2_perm16(z, idx);
    }
    for (int col = 0; col < 8; col++) {
        int s = col * 2;
        int idx[16] = {s,s+1,s+16,s+17,s+32,s+33,s+48,s+49,s+64,s+65,s+80,s+81,s+96,s+97,s+112,s+113};
        l2_a2_perm16(z, idx);
    }
    for (int i = 0; i < 128; i++) next[i] = with_xor ? (next[i] ^ r[i] ^ z[i]) : (r[i] ^ z[i]);
}

LumenVal lumen_crypto_argon2id(LumenVal pv, LumenVal sv, LumenVal mv, LumenVal itv, LumenVal olv) {
    size_t pl = 0, sl = 0;
    uint8_t *pwd = rt_extract_bytes(pv, &pl, "crypto.argon2id");
    uint8_t *salt = rt_extract_bytes(sv, &sl, "crypto.argon2id");
    int64_t m_req = lumen_to_int(mv); if (m_req < 8) m_req = 8;
    size_t seg_len = (size_t)(m_req / 4), m_blocks = seg_len * 4;
    int64_t t_cost = lumen_to_int(itv); if (t_cost < 1) t_cost = 1;
    /* 2 GiB is the larger of the two settings that RFC 9106 advises. */
    if (m_req > 1 << 21) lumen_die("crypto.argon2id: the memory must be at most 2097152 KiB");
    if (t_cost > (1 << 23) / m_req)
        lumen_die("crypto.argon2id: too much work: the memory in KiB times the rounds must be at most 8388608");
    int64_t ol = lumen_to_int(olv); if (ol < 4) ol = 4; if (ol > 1024) ol = 1024;

    uint8_t *h0_in = (uint8_t *)rt_alloc(44 + pl + sl);
    uint32_t hdr_w[7] = {1U, (uint32_t)ol, (uint32_t)m_blocks, (uint32_t)t_cost, 0x13U, 2U, (uint32_t)pl};
    for (int i = 0; i < 7; i++) l2_w32le(h0_in + i * 4, hdr_w[i]);
    if (pl) memcpy(h0_in + 28, pwd, pl);
    l2_w32le(h0_in + 28 + pl, (uint32_t)sl);
    if (sl) memcpy(h0_in + 32 + pl, salt, sl);
    l2_w32le(h0_in + 32 + pl + sl, 0); l2_w32le(h0_in + 36 + pl + sl, 0);
    uint8_t h0[64]; l2_blake2b(64, h0_in, 40 + pl + sl, h0); free(h0_in);

    uint64_t (*mem)[128] = (uint64_t (*)[128])rt_alloc_zero(m_blocks, sizeof(uint64_t[128]));
    for (int idx = 0; idx < 2; idx++) {
        uint8_t seed[72] = {0}, blk[1024];
        memcpy(seed, h0, 64); l2_w32le(seed + 64, (uint32_t)idx);
        l2_argon2_h_prime(1024, seed, 72, blk);
        for (int w = 0; w < 128; w++) mem[idx][w] = l2_r64le(blk + w * 8);
    }
    uint64_t zero_blk[128] = {0};
    for (int64_t pass = 0; pass < t_cost; pass++) {
        for (size_t slice = 0; slice < 4; slice++) {
            int data_indep = (pass == 0 && slice < 2);
            size_t start_idx = (pass == 0 && slice == 0) ? 2 : 0;
            uint64_t addr_in[128] = {0}, addr_blk[128] = {0};
            if (data_indep) {
                addr_in[0] = (uint64_t)pass; addr_in[1] = 0; addr_in[2] = slice;
                addr_in[3] = m_blocks; addr_in[4] = (uint64_t)t_cost; addr_in[5] = 2;
            }
            for (size_t idx = start_idx; idx < seg_len; idx++) {
                size_t cur = slice * seg_len + idx;
                size_t prev = (cur == 0) ? (m_blocks - 1) : (cur - 1);
                uint64_t j1;
                if (data_indep) {
                    if (idx == start_idx || idx % 128 == 0) {
                        addr_in[6]++;
                        uint64_t tmp[128];
                        l2_a2_fill(zero_blk, addr_in, tmp, 0);
                        l2_a2_fill(zero_blk, tmp, addr_blk, 0);
                    }
                    j1 = addr_blk[idx % 128] & 0xffffffffULL;
                } else {
                    j1 = mem[prev][0] & 0xffffffffULL;
                }
                size_t area = (pass == 0) ? (slice * seg_len + idx - 1) : (m_blocks - seg_len + idx - 1);
                size_t start_pos = (pass == 0) ? 0 : (((slice + 1) % 4) * seg_len);
                uint64_t x = (j1 * j1) >> 32;
                uint64_t y = ((uint64_t)area * x) >> 32;
                uint64_t zz = (uint64_t)area - 1 - y;
                size_t ref_pos = (start_pos + (size_t)zz) % m_blocks;
                uint64_t prev_c[128], ref_c[128];
                memcpy(prev_c, mem[prev], sizeof prev_c); memcpy(ref_c, mem[ref_pos], sizeof ref_c);
                l2_a2_fill(prev_c, ref_c, mem[cur], pass > 0);
            }
        }
    }
    uint8_t fin[1024];
    for (int i = 0; i < 128; i++) l2_w64le(fin + i * 8, mem[m_blocks - 1][i]);
    free(mem); rt_scratch_free(pwd); rt_scratch_free(salt);
    uint8_t *out = (uint8_t *)rt_alloc((size_t)ol);
    l2_argon2_h_prime((size_t)ol, fin, 1024, out);
    LumenVal res = l2_bytes_to_list(out, (size_t)ol);
    free(out);
    return res;
}

/* AES-128/256-GCM */
static void l2_aes_expand(const uint8_t *key, size_t klen, uint32_t rk[60], int *nr) {
    static const uint8_t SB[256] = {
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
        0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
    };
    static const uint32_t RCON[11] = {0,0x01000000,0x02000000,0x04000000,0x08000000,0x10000000,0x20000000,0x40000000,0x80000000,0x1b000000,0x36000000};
    int nk = (int)(klen / 4); *nr = nk + 6;
    for (int i = 0; i < nk; i++) rk[i] = l2_r32be(key + i * 4);
    for (int i = nk; i < 4 * (*nr + 1); i++) {
        uint32_t tmp = rk[i - 1];
        if (i % nk == 0) {
            uint32_t r = (tmp << 8) | (tmp >> 24);
            tmp = ((uint32_t)SB[r>>24]<<24) | ((uint32_t)SB[(r>>16)&0xff]<<16) | ((uint32_t)SB[(r>>8)&0xff]<<8) | SB[r&0xff];
            tmp ^= RCON[i / nk];
        } else if (nk > 6 && i % nk == 4) {
            tmp = ((uint32_t)SB[tmp>>24]<<24) | ((uint32_t)SB[(tmp>>16)&0xff]<<16) | ((uint32_t)SB[(tmp>>8)&0xff]<<8) | SB[tmp&0xff];
        }
        rk[i] = rk[i - nk] ^ tmp;
    }
}
static void l2_aes_encrypt_block(const uint32_t *rk, int nr, const uint8_t in[16], uint8_t out[16]) {
    static const uint8_t SB[256] = {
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
        0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
    };
    uint8_t s[16]; memcpy(s, in, 16);
    for (int i = 0; i < 4; i++) { uint32_t w = l2_r32be(s + i*4) ^ rk[i]; l2_w32be(s + i*4, w); }
    for (int r = 1; r <= nr; r++) {
        for (int i = 0; i < 16; i++) s[i] = SB[s[i]];
        uint8_t t = s[1]; s[1]=s[5]; s[5]=s[9]; s[9]=s[13]; s[13]=t;
        t = s[2]; s[2]=s[10]; s[10]=t; t = s[6]; s[6]=s[14]; s[14]=t;
        t = s[15]; s[15]=s[11]; s[11]=s[7]; s[7]=s[3]; s[3]=t;
        if (r < nr) {
            for (int c = 0; c < 4; c++) {
                uint8_t a0=s[c*4], a1=s[c*4+1], a2=s[c*4+2], a3=s[c*4+3];
                #define XT(x) (uint8_t)(((x) << 1) ^ (((x) & 0x80) ? 0x1b : 0))
                s[c*4]   = XT(a0)^XT(a1)^a1^a2^a3;
                s[c*4+1] = a0^XT(a1)^XT(a2)^a2^a3;
                s[c*4+2] = a0^a1^XT(a2)^XT(a3)^a3;
                s[c*4+3] = XT(a0)^a0^a1^a2^XT(a3);
                #undef XT
            }
        }
        for (int i = 0; i < 4; i++) { uint32_t w = l2_r32be(s + i*4) ^ rk[r*4 + i]; l2_w32be(s + i*4, w); }
    }
    memcpy(out, s, 16);
}
static void l2_ghash_mul(uint8_t x[16], const uint8_t y[16]) {
    uint64_t zh = 0, zl = 0;
    uint64_t vh = l2_r64be(y), vl = l2_r64be(y + 8);
    uint64_t xh = l2_r64be(x), xl = l2_r64be(x + 8);
    for (int i = 0; i < 128; i++) {
        uint64_t bit = (i < 64) ? ((xh >> (63 - i)) & 1ULL) : ((xl >> (127 - i)) & 1ULL);
        if (bit) { zh ^= vh; zl ^= vl; }
        uint64_t lsb = vl & 1ULL;
        vl = (vl >> 1) | (vh << 63); vh >>= 1;
        if (lsb) vh ^= 0xe100000000000000ULL;
    }
    l2_w64be(x, zh); l2_w64be(x + 8, zl);
}
static void l2_ghash_auth(const uint8_t h[16], const uint8_t *aad, size_t alen, const uint8_t *ct, size_t clen, uint8_t tag[16]) {
    memset(tag, 0, 16);
    for (size_t off = 0; off < alen; off += 16) {
        size_t take = alen - off < 16 ? alen - off : 16;
        for (size_t i = 0; i < take; i++) tag[i] ^= aad[off + i];
        l2_ghash_mul(tag, h);
    }
    for (size_t off = 0; off < clen; off += 16) {
        size_t take = clen - off < 16 ? clen - off : 16;
        for (size_t i = 0; i < take; i++) tag[i] ^= ct[off + i];
        l2_ghash_mul(tag, h);
    }
    uint8_t lens[16]; l2_w64be(lens, (uint64_t)alen * 8ULL); l2_w64be(lens + 8, (uint64_t)clen * 8ULL);
    for (int i = 0; i < 16; i++) tag[i] ^= lens[i];
    l2_ghash_mul(tag, h);
}

/* The copies made by rt_extract_bytes need no release before lumen_die: they
   are scratch memory, which goes when the error is caught. */
static void l2_check_aes_key(size_t len) {
    if (len != 16 && len != 24 && len != 32) lumen_die("crypto.aes_gcm: key must be 16, 24 or 32 bytes");
}

LumenVal lumen_crypto_aes_gcm_encrypt(LumenVal kv, LumenVal nv, LumenVal pv, LumenVal av) {
    size_t kl=0, nl=0, pl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl, "crypto.aes_gcm"), *nonce=rt_extract_bytes(nv,&nl, "crypto.aes_gcm"), *pt=rt_extract_bytes(pv,&pl, "crypto.aes_gcm"), *aad=rt_extract_bytes(av,&al, "crypto.aes_gcm");
    l2_check_aes_key(kl);
    if (nl != 12) lumen_die("crypto.aes_gcm: nonce must be 12 bytes");
    uint32_t rk[60]; int nr = 0; l2_aes_expand(key, kl, rk, &nr);
    uint8_t z[16] = {0}, h[16], j0[16] = {0}; l2_aes_encrypt_block(rk, nr, z, h);
    memcpy(j0, nonce, 12); j0[15] = 1;
    uint8_t *out = (uint8_t *)rt_alloc(pl + 16);
    memset(out + pl, 0, 16);
    for (size_t off = 0, ctr = 2; off < pl; off += 16, ctr++) {
        uint8_t cb[16], ks[16]; memcpy(cb, j0, 12); l2_w32be(cb + 12, (uint32_t)ctr);
        l2_aes_encrypt_block(rk, nr, cb, ks);
        size_t take = pl - off < 16 ? pl - off : 16;
        for (size_t i = 0; i < take; i++) out[off + i] = pt[off + i] ^ ks[i];
    }
    uint8_t s[16], e0[16]; l2_ghash_auth(h, aad, al, out, pl, s); l2_aes_encrypt_block(rk, nr, j0, e0);
    for (int i = 0; i < 16; i++) out[pl + i] = s[i] ^ e0[i];
    LumenVal v = l2_bytes_to_list(out, pl + 16);
    free(out); rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(pt); rt_scratch_free(aad); return v;
}

LumenVal lumen_crypto_aes_gcm_decrypt(LumenVal kv, LumenVal nv, LumenVal ctv, LumenVal av) {
    size_t kl=0, nl=0, ctl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl, "crypto.aes_gcm"), *nonce=rt_extract_bytes(nv,&nl, "crypto.aes_gcm"), *ct_tag=rt_extract_bytes(ctv,&ctl, "crypto.aes_gcm"), *aad=rt_extract_bytes(av,&al, "crypto.aes_gcm");
    l2_check_aes_key(kl);
    if (nl != 12 || ctl < 16) { rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct_tag); rt_scratch_free(aad); return lumen_nil(); }
    uint32_t rk[60]; int nr = 0; l2_aes_expand(key, kl, rk, &nr);
    uint8_t z[16] = {0}, h[16], j0[16] = {0}; l2_aes_encrypt_block(rk, nr, z, h);
    memcpy(j0, nonce, 12); j0[15] = 1;
    size_t clen = ctl - 16;
    uint8_t exp[16], e0[16]; l2_ghash_auth(h, aad, al, ct_tag, clen, exp); l2_aes_encrypt_block(rk, nr, j0, e0);
    uint8_t diff = 0; for (int i = 0; i < 16; i++) diff |= (uint8_t)((exp[i] ^ e0[i]) ^ ct_tag[clen + i]);
    if (diff != 0) { rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct_tag); rt_scratch_free(aad); return lumen_nil(); }
    uint8_t *pt = (uint8_t *)rt_alloc(clen ? clen : 1);
    for (size_t off = 0, ctr = 2; off < clen; off += 16, ctr++) {
        uint8_t cb[16], ks[16]; memcpy(cb, j0, 12); l2_w32be(cb + 12, (uint32_t)ctr);
        l2_aes_encrypt_block(rk, nr, cb, ks);
        size_t take = clen - off < 16 ? clen - off : 16;
        for (size_t i = 0; i < take; i++) pt[off + i] = ct_tag[off + i] ^ ks[i];
    }
    LumenVal v = l2_bytes_to_list(pt, clen);
    free(pt); rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct_tag); rt_scratch_free(aad); return v;
}

/* ChaCha20-Poly1305 RFC 8439 */
static void l2_cc_qr(uint32_t s[16], int a, int b, int c, int d) {
    s[a]+=s[b]; s[d]=l2_rotl32(s[d]^s[a],16); s[c]+=s[d]; s[b]=l2_rotl32(s[b]^s[c],12);
    s[a]+=s[b]; s[d]=l2_rotl32(s[d]^s[a],8);  s[c]+=s[d]; s[b]=l2_rotl32(s[b]^s[c],7);
}
static void l2_chacha20_block(const uint8_t key[32], uint32_t ctr, const uint8_t nonce[12], uint8_t out[64]) {
    uint32_t st[16] = {0x61707865U,0x3320646eU,0x79622d32U,0x6b206574U,0,0,0,0,0,0,0,0,ctr,0,0,0}, w[16];
    for (int i = 0; i < 8; i++) st[4 + i] = l2_r32le(key + i * 4);
    for (int i = 0; i < 3; i++) st[13 + i] = l2_r32le(nonce + i * 4);
    memcpy(w, st, sizeof st);
    for (int r = 0; r < 10; r++) {
        l2_cc_qr(w,0,4,8,12); l2_cc_qr(w,1,5,9,13); l2_cc_qr(w,2,6,10,14); l2_cc_qr(w,3,7,11,15);
        l2_cc_qr(w,0,5,10,15); l2_cc_qr(w,1,6,11,12); l2_cc_qr(w,2,7,8,13); l2_cc_qr(w,3,4,9,14);
    }
    for (int i = 0; i < 16; i++) l2_w32le(out + i * 4, w[i] + st[i]);
}
static void l2_poly1305_mac(const uint8_t key[32], const uint8_t *aad, size_t alen, const uint8_t *ct, size_t clen, uint8_t tag[16]) {
    uint32_t t0=l2_r32le(key)&0x0fffffffU, t1=l2_r32le(key+4)&0x0ffffffcU, t2=l2_r32le(key+8)&0x0ffffffcU, t3=l2_r32le(key+12)&0x0ffffffcU;
    uint32_t r0=t0&0x3ffffffU, r1=((t0>>26)|(t1<<6))&0x3ffff03U, r2=((t1>>20)|(t2<<12))&0x3ffc0ffU, r3=((t2>>14)|(t3<<18))&0x3f03fffU, r4=(t3>>8)&0x00fffffU;
    uint32_t s1=r1*5, s2=r2*5, s3=r3*5, s4=r4*5;
    uint32_t h0=0, h1=0, h2=0, h3=0, h4=0;
    size_t apad = (16 - (alen % 16)) % 16, cpad = (16 - (clen % 16)) % 16;
    size_t tot = alen + apad + clen + cpad + 16;
    uint8_t *buf = (uint8_t *)rt_alloc_zero(tot, 1);
    if (alen) memcpy(buf, aad, alen);
    if (clen) memcpy(buf + alen + apad, ct, clen);
    l2_w64le(buf + alen + apad + clen + cpad, (uint64_t)alen);
    l2_w64le(buf + alen + apad + clen + cpad + 8, (uint64_t)clen);
    for (size_t off = 0; off < tot; off += 16) {
        h0 += l2_r32le(buf + off) & 0x3ffffffU;
        h1 += (l2_r32le(buf + off + 3) >> 2) & 0x3ffffffU;
        h2 += (l2_r32le(buf + off + 6) >> 4) & 0x3ffffffU;
        h3 += (l2_r32le(buf + off + 9) >> 6) & 0x3ffffffU;
        h4 += (l2_r32le(buf + off + 12) >> 8) | (1U << 24);
        uint64_t d0 = (uint64_t)h0*r0 + (uint64_t)h1*s4 + (uint64_t)h2*s3 + (uint64_t)h3*s2 + (uint64_t)h4*s1;
        uint64_t d1 = (uint64_t)h0*r1 + (uint64_t)h1*r0 + (uint64_t)h2*s4 + (uint64_t)h3*s3 + (uint64_t)h4*s2;
        uint64_t d2 = (uint64_t)h0*r2 + (uint64_t)h1*r1 + (uint64_t)h2*r0 + (uint64_t)h3*s4 + (uint64_t)h4*s3;
        uint64_t d3 = (uint64_t)h0*r3 + (uint64_t)h1*r2 + (uint64_t)h2*r1 + (uint64_t)h3*r0 + (uint64_t)h4*s4;
        uint64_t d4 = (uint64_t)h0*r4 + (uint64_t)h1*r3 + (uint64_t)h2*r2 + (uint64_t)h3*r1 + (uint64_t)h4*r0;
        uint32_t c = (uint32_t)(d0 >> 26); h0 = (uint32_t)d0 & 0x3ffffffU;
        d1 += c; c = (uint32_t)(d1 >> 26); h1 = (uint32_t)d1 & 0x3ffffffU;
        d2 += c; c = (uint32_t)(d2 >> 26); h2 = (uint32_t)d2 & 0x3ffffffU;
        d3 += c; c = (uint32_t)(d3 >> 26); h3 = (uint32_t)d3 & 0x3ffffffU;
        d4 += c; c = (uint32_t)(d4 >> 26); h4 = (uint32_t)d4 & 0x3ffffffU;
        h0 += c * 5U; c = h0 >> 26; h0 &= 0x3ffffffU; h1 += c;
    }
    free(buf);
    uint32_t c = h1 >> 26; h1 &= 0x3ffffffU; h2 += c; c = h2 >> 26; h2 &= 0x3ffffffU;
    h3 += c; c = h3 >> 26; h3 &= 0x3ffffffU; h4 += c; c = h4 >> 26; h4 &= 0x3ffffffU;
    h0 += c * 5U; c = h0 >> 26; h0 &= 0x3ffffffU; h1 += c;
    uint32_t g0=h0+5U; c=g0>>26; g0&=0x3ffffffU; uint32_t g1=h1+c; c=g1>>26; g1&=0x3ffffffU;
    uint32_t g2=h2+c; c=g2>>26; g2&=0x3ffffffU; uint32_t g3=h3+c; c=g3>>26; g3&=0x3ffffffU;
    uint32_t g4=h4+c-(1U<<26), mask=(g4>>31)-1U;
    h0=(h0&~mask)|(g0&mask); h1=(h1&~mask)|(g1&mask); h2=(h2&~mask)|(g2&mask); h3=(h3&~mask)|(g3&mask); h4=(h4&~mask)|(g4&mask);
    uint64_t f0 = ((uint64_t)((h0)|(h1<<26))) + l2_r32le(key+16);
    uint64_t f1 = ((uint64_t)((h1>>6)|(h2<<20))) + l2_r32le(key+20) + (f0>>32);
    uint64_t f2 = ((uint64_t)((h2>>12)|(h3<<14))) + l2_r32le(key+24) + (f1>>32);
    uint64_t f3 = ((uint64_t)((h3>>18)|(h4<<8))) + l2_r32le(key+28) + (f2>>32);
    l2_w32le(tag,(uint32_t)f0); l2_w32le(tag+4,(uint32_t)f1); l2_w32le(tag+8,(uint32_t)f2); l2_w32le(tag+12,(uint32_t)f3);
}

LumenVal lumen_crypto_chacha20_poly1305_encrypt(LumenVal kv, LumenVal nv, LumenVal pv, LumenVal av) {
    size_t kl=0, nl=0, pl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl, "crypto.chacha20"), *nonce=rt_extract_bytes(nv,&nl, "crypto.chacha20"), *pt=rt_extract_bytes(pv,&pl, "crypto.chacha20"), *aad=rt_extract_bytes(av,&al, "crypto.chacha20");
    if (kl != 32) lumen_die("crypto.chacha20_poly1305: key must be 32 bytes");
    if (nl != 12) lumen_die("crypto.chacha20_poly1305: nonce must be 12 bytes");
    uint8_t otk[64]; l2_chacha20_block(key, 0, nonce, otk);
    uint8_t *out = (uint8_t *)rt_alloc(pl + 16);
    for (size_t off = 0, ctr = 1; off < pl; off += 64, ctr++) {
        uint8_t ks[64]; l2_chacha20_block(key, (uint32_t)ctr, nonce, ks);
        size_t take = pl - off < 64 ? pl - off : 64;
        for (size_t i = 0; i < take; i++) out[off + i] = pt[off + i] ^ ks[i];
    }
    l2_poly1305_mac(otk, aad, al, out, pl, out + pl);
    LumenVal v = l2_bytes_to_list(out, pl + 16);
    free(out); rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(pt); rt_scratch_free(aad); return v;
}

LumenVal lumen_crypto_chacha20_poly1305_decrypt(LumenVal kv, LumenVal nv, LumenVal ctv, LumenVal av) {
    size_t kl=0, nl=0, ctl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl, "crypto.chacha20"), *nonce=rt_extract_bytes(nv,&nl, "crypto.chacha20"), *ct=rt_extract_bytes(ctv,&ctl, "crypto.chacha20"), *aad=rt_extract_bytes(av,&al, "crypto.chacha20");
    if (kl != 32) lumen_die("crypto.chacha20_poly1305: key must be 32 bytes");
    if (nl != 12 || ctl < 16) { rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct); rt_scratch_free(aad); return lumen_nil(); }
    uint8_t otk[64], exp[16]; l2_chacha20_block(key, 0, nonce, otk);
    size_t clen = ctl - 16; l2_poly1305_mac(otk, aad, al, ct, clen, exp);
    uint8_t diff = 0; for (int i = 0; i < 16; i++) diff |= (uint8_t)(exp[i] ^ ct[clen + i]);
    if (diff != 0) { rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct); rt_scratch_free(aad); return lumen_nil(); }
    uint8_t *pt = (uint8_t *)rt_alloc(clen ? clen : 1);
    for (size_t off = 0, ctr = 1; off < clen; off += 64, ctr++) {
        uint8_t ks[64]; l2_chacha20_block(key, (uint32_t)ctr, nonce, ks);
        size_t take = clen - off < 64 ? clen - off : 64;
        for (size_t i = 0; i < take; i++) pt[off + i] = ct[off + i] ^ ks[i];
    }
    LumenVal v = l2_bytes_to_list(pt, clen);
    free(pt); rt_scratch_free(key); rt_scratch_free(nonce); rt_scratch_free(ct); rt_scratch_free(aad); return v;
}

/* Curve25519 + Ed25519 (TweetNaCl 64-bit gf) */
typedef int64_t l2_gf[16];
static void l2_gf_car(l2_gf o) {
    for (int i = 0; i < 16; i++) { o[i] += 65536LL; int64_t c = o[i] >> 16; o[(i+1)*(i<15)] += c - 1 + 37 * (c - 1) * (i == 15); o[i] -= c << 16; }
}
static void l2_gf_sel(l2_gf p, l2_gf q, int b) {
    int64_t c = ~(b - 1);
    for (int i = 0; i < 16; i++) { int64_t t = c & (p[i] ^ q[i]); p[i] ^= t; q[i] ^= t; }
}
static void l2_gf_add(l2_gf o, const l2_gf a, const l2_gf b) { for (int i = 0; i < 16; i++) o[i] = a[i] + b[i]; }
static void l2_gf_sub(l2_gf o, const l2_gf a, const l2_gf b) { for (int i = 0; i < 16; i++) o[i] = a[i] - b[i]; }
static void l2_gf_mul(l2_gf o, const l2_gf a, const l2_gf b) {
    int64_t t[31] = {0};
    for (int i = 0; i < 16; i++) for (int j = 0; j < 16; j++) t[i + j] += a[i] * b[j];
    for (int i = 0; i < 15; i++) t[i] += 38 * t[i + 16];
    for (int i = 0; i < 16; i++) o[i] = t[i];
    l2_gf_car(o); l2_gf_car(o);
}
static void l2_gf_unpack(l2_gf o, const uint8_t n[32]) {
    for (int i = 0; i < 16; i++) o[i] = (int64_t)n[2*i] + ((int64_t)n[2*i+1] << 8);
    o[15] &= 0x7fff;
}
static void l2_gf_pack(uint8_t o[32], const l2_gf n) {
    l2_gf t, m; memcpy(t, n, sizeof t); l2_gf_car(t); l2_gf_car(t); l2_gf_car(t);
    for (int j = 0; j < 2; j++) {
        m[0] = t[0] - 0xffed;
        for (int i = 1; i < 15; i++) { m[i] = t[i] - 0xffff - ((m[i-1] >> 16) & 1); m[i-1] &= 0xffff; }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        int b = (int)((m[15] >> 16) & 1); m[14] &= 0xffff;
        l2_gf_sel(t, m, 1 - b);
    }
    for (int i = 0; i < 16; i++) { o[2*i] = (uint8_t)(t[i] & 0xff); o[2*i+1] = (uint8_t)(t[i] >> 8); }
}
static void l2_gf_inv(l2_gf o, const l2_gf inp) {
    l2_gf c; memcpy(c, inp, sizeof c);
    for (int a = 253; a >= 0; a--) { l2_gf_mul(c, c, c); if (a != 2 && a != 4) l2_gf_mul(c, c, inp); }
    memcpy(o, c, sizeof c);
}
static void l2_gf_pow2523(l2_gf o, const l2_gf inp) {
    l2_gf c; memcpy(c, inp, sizeof c);
    for (int a = 250; a >= 0; a--) { l2_gf_mul(c, c, c); if (a != 1) l2_gf_mul(c, c, inp); }
    memcpy(o, c, sizeof c);
}
static int l2_gf_neq(const l2_gf a, const l2_gf b) {
    uint8_t c[32], d[32]; l2_gf_pack(c, a); l2_gf_pack(d, b);
    int r = 0; for (int i = 0; i < 32; i++) r |= (c[i] ^ d[i]); return r != 0;
}

static void l2_x25519_raw(const uint8_t n[32], const uint8_t p[32], uint8_t out[32]) {
    uint8_t z[32]; memcpy(z, n, 32); z[0] &= 248; z[31] = (z[31] & 127) | 64;
    l2_gf x, x2={1}, z2={0}, x3, z3={1}, e;
    static const l2_gf C121665 = {0xdb41, 1};
    l2_gf_unpack(x, p);
    memcpy(x3, x, sizeof x);
    for (int i = 254; i >= 0; i--) {
        int r = (z[i >> 3] >> (i & 7)) & 1;
        l2_gf_sel(x2, x3, r); l2_gf_sel(z2, z3, r);
        l2_gf_add(e, x2, z2); l2_gf_sub(x2, x2, z2); l2_gf_add(z2, x3, z3); l2_gf_sub(z3, x3, z3);
        l2_gf da, cb, aa2, bb2, ee;
        l2_gf_mul(da, z3, e); l2_gf_mul(cb, z2, x2);
        l2_gf_add(x3, da, cb); l2_gf_mul(x3, x3, x3);
        l2_gf_sub(z3, da, cb); l2_gf_mul(z3, z3, z3); l2_gf_mul(z3, z3, x);
        l2_gf_mul(aa2, e, e); l2_gf_mul(bb2, x2, x2);
        l2_gf_mul(x2, aa2, bb2);
        l2_gf_sub(ee, aa2, bb2);
        l2_gf_mul(z2, ee, C121665); l2_gf_add(z2, z2, aa2); l2_gf_mul(z2, ee, z2);
        l2_gf_sel(x2, x3, r); l2_gf_sel(z2, z3, r);
    }
    l2_gf_inv(z2, z2); l2_gf_mul(x2, x2, z2); l2_gf_pack(out, x2);
}

LumenVal lumen_crypto_x25519_keypair(void) {
    uint8_t sk[32], pk[32], bp[32] = {9};
    if (!rt_csprng(sk, 32)) lumen_die("crypto.x25519_keypair: OS CSPRNG failed");
    sk[0] &= 248; sk[31] = (sk[31] & 127) | 64;
    l2_x25519_raw(sk, bp, pk);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("public"), l2_bytes_to_list(pk, 32));
    lumen_map_set(m, lumen_str_new("secret"), l2_bytes_to_list(sk, 32));
    return m;
}
LumenVal lumen_crypto_x25519_shared(LumenVal skv, LumenVal pkv) {
    size_t skl=0, pkl=0;
    uint8_t *sk = rt_extract_bytes(skv, &skl, "crypto.x25519_shared"), *pk = rt_extract_bytes(pkv, &pkl, "crypto.x25519_shared");
    if (skl != 32 || pkl != 32) lumen_die("crypto.x25519_shared: keys must be 32 bytes");
    uint8_t sh[32]; l2_x25519_raw(sk, pk, sh);
    rt_scratch_free(sk); rt_scratch_free(pk);
    return l2_bytes_to_list(sh, 32);
}

static const l2_gf L2_GF1 = {1};
static const l2_gf L2_D  = {0x78a3,0x1359,0x4dca,0x75eb,0xd8ab,0x4141,0x0a4d,0x0070,0xe898,0x7779,0x4079,0x8cc7,0xfe73,0x2b6f,0x6cee,0x5203};
static const l2_gf L2_D2 = {0xf159,0x26b2,0x9b94,0xebd6,0xb156,0x8283,0x149a,0x00e0,0xd130,0xeef3,0x80f2,0x198e,0xfce7,0x56df,0xd9dc,0x2406};
static const l2_gf L2_X  = {0xd51a,0x8f25,0x2d60,0xc956,0xa7b2,0x9525,0xc760,0x692c,0xdc5c,0xfdd6,0xe231,0xc0a4,0x53fe,0xcd6e,0x36d3,0x2169};
static const l2_gf L2_Y  = {0x6658,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666};
static const l2_gf L2_I  = {0xa0b0,0x4a0e,0x1b27,0xc4ee,0xe478,0xad2f,0x1806,0x2f43,0xd7a7,0x3dfb,0x0099,0x2b4d,0xdf0b,0x4fc1,0x2480,0x2b83};

static void l2_ed_cswap(l2_gf p[4], l2_gf q[4], int b) { for (int i=0;i<4;i++) l2_gf_sel(p[i],q[i],b); }
static void l2_ed_add(l2_gf p[4], l2_gf q[4]) {
    l2_gf a,b,c,d,t,e,f,g,h;
    l2_gf_sub(a,p[1],p[0]); l2_gf_sub(t,q[1],q[0]); l2_gf_mul(a,a,t);
    l2_gf_add(b,p[0],p[1]); l2_gf_add(t,q[0],q[1]); l2_gf_mul(b,b,t);
    l2_gf_mul(c,p[3],q[3]); l2_gf_mul(c,c,L2_D2);
    l2_gf_mul(d,p[2],q[2]); l2_gf_add(d,d,d);
    l2_gf_sub(e,b,a); l2_gf_sub(f,d,c); l2_gf_add(g,d,c); l2_gf_add(h,b,a);
    l2_gf_mul(p[0],e,f); l2_gf_mul(p[1],h,g); l2_gf_mul(p[2],g,f); l2_gf_mul(p[3],e,h);
}
static void l2_ed_scalarmult(l2_gf p[4], l2_gf q[4], const uint8_t s[32]) {
    memset(p[0],0,sizeof(l2_gf)); memcpy(p[1],L2_GF1,sizeof(l2_gf));
    memcpy(p[2],L2_GF1,sizeof(l2_gf)); memset(p[3],0,sizeof(l2_gf));
    for (int i = 255; i >= 0; i--) {
        int b = (s[i >> 3] >> (i & 7)) & 1;
        l2_ed_cswap(p, q, b); l2_ed_add(q, p); l2_ed_add(p, p); l2_ed_cswap(p, q, b);
    }
}
static void l2_ed_scalarbase(l2_gf p[4], const uint8_t s[32]) {
    l2_gf q[4];
    memcpy(q[0],L2_X,sizeof(l2_gf)); memcpy(q[1],L2_Y,sizeof(l2_gf));
    memcpy(q[2],L2_GF1,sizeof(l2_gf)); l2_gf_mul(q[3],L2_X,L2_Y);
    l2_ed_scalarmult(p, q, s);
}
static void l2_ed_pack(uint8_t r[32], l2_gf p[4]) {
    l2_gf tx, ty, zi; l2_gf_inv(zi, p[2]); l2_gf_mul(tx, p[0], zi); l2_gf_mul(ty, p[1], zi);
    l2_gf_pack(r, ty); uint8_t xb[32]; l2_gf_pack(xb, tx);
    r[31] ^= (uint8_t)((xb[0] & 1) << 7);
}
static int l2_ed_unpackneg(l2_gf r[4], const uint8_t p[32]) {
    l2_gf t, chk, num, den, den2, den4, den7, base;
    memcpy(r[2], L2_GF1, sizeof(l2_gf)); l2_gf_unpack(r[1], p);
    l2_gf_mul(num, r[1], r[1]); l2_gf_mul(den, num, L2_D);
    l2_gf_sub(num, num, r[2]); l2_gf_add(den, r[2], den);
    l2_gf_mul(den2, den, den); l2_gf_mul(den4, den2, den2);
    l2_gf_mul(den7, den4, den2); l2_gf_mul(den7, den7, den);
    l2_gf_mul(base, num, den7); l2_gf_pow2523(t, base);
    l2_gf_mul(r[0], num, den2); l2_gf_mul(r[0], r[0], den); l2_gf_mul(r[0], r[0], t);
    l2_gf_mul(chk, r[0], r[0]); l2_gf_mul(chk, chk, den);
    if (l2_gf_neq(chk, num)) l2_gf_mul(r[0], r[0], L2_I);
    l2_gf_mul(chk, r[0], r[0]); l2_gf_mul(chk, chk, den);
    if (l2_gf_neq(chk, num)) return 0;
    uint8_t parity[32]; l2_gf_pack(parity, r[0]);
    if ((parity[0] & 1) == (p[31] >> 7)) { l2_gf z={0}; l2_gf_sub(r[0], z, r[0]); }
    l2_gf_mul(r[3], r[0], r[1]);
    return 1;
}
static void l2_ed_modl(uint8_t r[32], int64_t x[64]) {
    static const uint8_t L[32] = {0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0x10};
    for (int i = 63; i >= 32; i--) {
        int64_t carry = 0;
        for (int j = i - 32; j < i - 12; j++) {
            x[j] += carry - 16 * x[i] * (int64_t)L[j - (i - 32)];
            carry = (x[j] + 128) >> 8; x[j] -= carry * 256;
        }
        x[i - 12] += carry; x[i] = 0;
    }
    int64_t carry = 0;
    for (int j = 0; j < 32; j++) { x[j] += carry - (x[31] >> 4) * (int64_t)L[j]; carry = x[j] >> 8; x[j] &= 255; }
    for (int j = 0; j < 32; j++) x[j] -= carry * (int64_t)L[j];
    for (int i = 0; i < 32; i++) { x[i + 1] += x[i] >> 8; r[i] = (uint8_t)(x[i] & 255); }
}
static void l2_ed_reduce(uint8_t r[64]) {
    int64_t x[64]; for (int i = 0; i < 64; i++) x[i] = r[i];
    memset(r, 0, 64); l2_ed_modl(r, x);
}

LumenVal lumen_crypto_ed25519_keypair(void) {
    uint8_t seed[32], h[64], pk[32], sk[64];
    if (!rt_csprng(seed, 32)) lumen_die("crypto.ed25519_keypair: OS CSPRNG failed");
    l2_sha512_raw(seed, 32, h);
    h[0] &= 248; h[31] = (h[31] & 63) | 64;
    l2_gf p[4]; l2_ed_scalarbase(p, h); l2_ed_pack(pk, p);
    memcpy(sk, seed, 32); memcpy(sk + 32, pk, 32);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("public"), l2_bytes_to_list(pk, 32));
    lumen_map_set(m, lumen_str_new("secret"), l2_bytes_to_list(sk, 64));
    return m;
}

LumenVal lumen_crypto_ed25519_sign(LumenVal skv, LumenVal mv) {
    size_t skl=0, ml=0; uint8_t *sk=rt_extract_bytes(skv,&skl, "crypto.ed25519_sign"), *msg=rt_extract_bytes(mv,&ml, "crypto.ed25519_sign");
    if (skl != 32 && skl != 64) lumen_die("crypto.ed25519_sign: secret key must be 32 or 64 bytes");
    uint8_t d[64], pk[32]; l2_sha512_raw(sk, 32, d);
    d[0] &= 248; d[31] = (d[31] & 63) | 64;
    if (skl == 64) memcpy(pk, sk + 32, 32);
    else { l2_gf bp[4]; l2_ed_scalarbase(bp, d); l2_ed_pack(pk, bp); }
    uint8_t *rbuf = (uint8_t *)rt_alloc(32 + ml);
    memcpy(rbuf, d + 32, 32); if (ml) memcpy(rbuf + 32, msg, ml);
    uint8_t r[64]; l2_sha512_raw(rbuf, 32 + ml, r); free(rbuf); l2_ed_reduce(r);
    l2_gf p[4]; l2_ed_scalarbase(p, r); uint8_t sig[64]; l2_ed_pack(sig, p);
    uint8_t *hbuf = (uint8_t *)rt_alloc(64 + ml);
    memcpy(hbuf, sig, 32); memcpy(hbuf + 32, pk, 32); if (ml) memcpy(hbuf + 64, msg, ml);
    uint8_t h[64]; l2_sha512_raw(hbuf, 64 + ml, h); free(hbuf); l2_ed_reduce(h);
    int64_t x[64] = {0};
    for (int i = 0; i < 32; i++) x[i] = r[i];
    for (int i = 0; i < 32; i++) for (int j = 0; j < 32; j++) x[i + j] += (int64_t)h[i] * (int64_t)d[j];
    l2_ed_modl(sig + 32, x);
    rt_scratch_free(sk); rt_scratch_free(msg);
    return l2_bytes_to_list(sig, 64);
}

LumenVal lumen_crypto_ed25519_verify(LumenVal pkv, LumenVal mv, LumenVal sigv) {
    size_t pkl=0, ml=0, sigl=0;
    uint8_t *pk=rt_extract_bytes(pkv,&pkl, "crypto.ed25519_verify"), *msg=rt_extract_bytes(mv,&ml, "crypto.ed25519_verify"), *sig=rt_extract_bytes(sigv,&sigl, "crypto.ed25519_verify");
    if (pkl != 32 || sigl != 64) { rt_scratch_free(pk); rt_scratch_free(msg); rt_scratch_free(sig); return lumen_false(); }
    l2_gf p[4], q[4];
    if (!l2_ed_unpackneg(q, pk)) { rt_scratch_free(pk); rt_scratch_free(msg); rt_scratch_free(sig); return lumen_false(); }
    uint8_t *hbuf = (uint8_t *)rt_alloc(64 + ml);
    memcpy(hbuf, sig, 32); memcpy(hbuf + 32, pk, 32); if (ml) memcpy(hbuf + 64, msg, ml);
    uint8_t h[64]; l2_sha512_raw(hbuf, 64 + ml, h); free(hbuf); l2_ed_reduce(h);
    l2_ed_scalarmult(p, q, h);
    l2_ed_scalarbase(q, sig + 32); l2_ed_add(p, q);
    uint8_t t[32]; l2_ed_pack(t, p);
    uint8_t diff = 0; for (int i = 0; i < 32; i++) diff |= (uint8_t)(t[i] ^ sig[i]);
    rt_scratch_free(pk); rt_scratch_free(msg); rt_scratch_free(sig);
    return lumen_bool(diff == 0);
}

LumenVal lumen_crypto_zeroize(LumenVal xv) {
    if (lumen_is_ptr(xv)) {
        LumenObj *o = (LumenObj *)unbox_ptr(xv);
        if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            LumenLock *held = change_begin(l, &l->state);
            for (size_t i = 0; i < l->len; i++) l->items[i] = lumen_from_int(0);
            change_end(held, &l->state);
        } else if (o->kind == OBJ_CBUF) {
            LumenCBuf *cb = (LumenCBuf *)o;
            volatile uint8_t *vp = (volatile uint8_t *)cb->data;
            for (size_t i = 0; i < cb->len; i++) vp[i] = 0;
        }
    }
    return lumen_nil();
}
