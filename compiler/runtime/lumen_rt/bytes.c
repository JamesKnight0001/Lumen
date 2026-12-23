
/* ---- bytes.* ------------------------------------------------------------ */

static LumenVal rt_bytes_to_hex_val(const uint8_t *d, size_t n) {
    static const char HEX[] = "0123456789abcdef";
    char *out = (char *)rt_alloc(n * 2 + 1);
    for (size_t i = 0; i < n; i++) {
        out[i * 2] = HEX[(d[i] >> 4) & 0xF];
        out[i * 2 + 1] = HEX[d[i] & 0xF];
    }
    out[n * 2] = '\0';
    LumenVal v = lumen_str_new_len(out, n * 2);
    free(out);
    return v;
}

static int rt_hex_nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

LumenVal lumen_bytes_from_str(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((uint8_t)s[i]));
    return lst;
}

LumenVal lumen_bytes_to_str(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "bytes.to_str");
    LumenVal v = lumen_str_new_len((const char *)d, n);
    rt_scratch_free(d);
    return v;
}

LumenVal lumen_bytes_to_hex(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "bytes.to_hex");
    LumenVal v = rt_bytes_to_hex_val(d, n);
    rt_scratch_free(d);
    return v;
}

LumenVal lumen_bytes_from_hex(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    if (n % 2 != 0) return lumen_nil();
    LumenVal lst = lumen_list_new((int64_t)(n / 2));
    for (size_t i = 0; i < n; i += 2) {
        int hi = rt_hex_nibble(s[i]);
        int lo = rt_hex_nibble(s[i + 1]);
        if (hi < 0 || lo < 0) return lumen_nil();
        lumen_list_push(lst, lumen_from_int((hi << 4) | lo));
    }
    return lst;
}

LumenVal lumen_bytes_b64_encode(LumenVal xv) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "bytes.b64_encode");
    size_t cap = ((n + 2) / 3) * 4 + 1;
    char *out = (char *)rt_alloc(cap);
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        uint32_t a = d[i];
        uint32_t b = (i + 1 < n) ? d[i + 1] : 0;
        uint32_t c = (i + 2 < n) ? d[i + 2] : 0;
        uint32_t v = (a << 16) | (b << 8) | c;
        out[j++] = TBL[(v >> 18) & 63];
        out[j++] = TBL[(v >> 12) & 63];
        out[j++] = (i + 1 < n) ? TBL[(v >> 6) & 63] : '=';
        out[j++] = (i + 2 < n) ? TBL[v & 63] : '=';
    }
    out[j] = '\0';
    LumenVal res = lumen_str_new_len(out, j);
    free(out);
    rt_scratch_free(d);
    return res;
}

static int rt_b64_idx(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

static uint8_t *rt_b64_decode_raw(const char *s, size_t n, size_t *out_len, int *ok) {
    char *clean = (char *)rt_alloc(n + 1);
    size_t cn = 0;
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (c != ' ' && c != '\n' && c != '\r' && c != '\t') clean[cn++] = c;
    }
    if (cn % 4 != 0) { free(clean); *ok = 0; *out_len = 0; return NULL; }
    uint8_t *out = (uint8_t *)rt_alloc((cn / 4) * 3 + 1);
    size_t j = 0;
    for (size_t i = 0; i < cn; i += 4) {
        int is_last = (i + 4 == cn);
        int pad = (clean[i + 2] == '=' && clean[i + 3] == '=') ? 2 : (clean[i + 3] == '=' ? 1 : 0);
        if (pad > 0 && !is_last) { free(clean); free(out); *ok = 0; *out_len = 0; return NULL; }
        int a = rt_b64_idx(clean[i]);
        int b = rt_b64_idx(clean[i + 1]);
        int c = (pad == 2) ? 0 : rt_b64_idx(clean[i + 2]);
        int d = (pad >= 1) ? 0 : rt_b64_idx(clean[i + 3]);
        if (a < 0 || b < 0 || c < 0 || d < 0) { free(clean); free(out); *ok = 0; *out_len = 0; return NULL; }
        uint32_t v = ((uint32_t)a << 18) | ((uint32_t)b << 12) | ((uint32_t)c << 6) | (uint32_t)d;
        out[j++] = (uint8_t)((v >> 16) & 0xFF);
        if (pad < 2) out[j++] = (uint8_t)((v >> 8) & 0xFF);
        if (pad < 1) out[j++] = (uint8_t)(v & 0xFF);
    }
    free(clean);
    *ok = 1;
    *out_len = j;
    return out;
}

LumenVal lumen_bytes_b64_decode(LumenVal sv) {
    size_t n = 0, on = 0;
    int ok = 0;
    const char *s = rt_str_ptr(sv, &n);
    uint8_t *d = rt_b64_decode_raw(s, n, &on, &ok);
    if (!ok) return lumen_nil();
    LumenVal v = lumen_str_new_len((const char *)d, on);
    free(d);
    return v;
}

LumenVal lumen_bytes_b64_decode_bytes(LumenVal sv) {
    size_t n = 0, on = 0;
    int ok = 0;
    const char *s = rt_str_ptr(sv, &n);
    uint8_t *d = rt_b64_decode_raw(s, n, &on, &ok);
    if (!ok) return lumen_nil();
    LumenVal lst = lumen_list_new((int64_t)on);
    for (size_t i = 0; i < on; i++) lumen_list_push(lst, lumen_from_int(d[i]));
    free(d);
    return lst;
}

/* The compiler replaces fs.embed_text by the text, and the path given to
   fs.embed_bytes by the content of the file in base64. */
LumenVal lumen_fs_embed_text(LumenVal text) { return text; }
LumenVal lumen_fs_embed_bytes(LumenVal content) { return lumen_bytes_b64_decode_bytes(content); }

/* A float is cut to an int, as the interpreter and VM do. */
static int64_t rt_u32_arg(LumenVal v) {
    if (!is_double(v)) return lumen_to_int(v);
    double x = lumen_to_double(v);
    if (x != x) return 0;
    if (x >= 9223372036854775807.0) return INT64_MAX;
    if (x <= -9223372036854775808.0) return INT64_MIN;
    return (int64_t)x;
}

LumenVal lumen_bytes_pack_u32_le(LumenVal nv) {
    uint32_t u = (uint32_t)rt_u32_arg(nv);
    LumenVal lst = lumen_list_new(4);
    lumen_list_push(lst, lumen_from_int(u & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 8) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 16) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 24) & 0xFFU));
    return lst;
}

LumenVal lumen_bytes_pack_u32_be(LumenVal nv) {
    uint32_t u = (uint32_t)rt_u32_arg(nv);
    LumenVal lst = lumen_list_new(4);
    lumen_list_push(lst, lumen_from_int((u >> 24) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 16) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 8) & 0xFFU));
    lumen_list_push(lst, lumen_from_int(u & 0xFFU));
    return lst;
}

LumenVal lumen_bytes_unpack_u32_le(LumenVal xv, LumenVal ov) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len, "bytes.unpack_u32_le");
    int64_t off = rt_u32_arg(ov);
    if (off < 0 || (size_t)off + 4 > len || (size_t)off + 4 < (size_t)off) {
        rt_scratch_free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = (uint32_t)d[o] | ((uint32_t)d[o + 1] << 8) | ((uint32_t)d[o + 2] << 16) | ((uint32_t)d[o + 3] << 24);
    rt_scratch_free(d);
    return lumen_from_int((int64_t)(uint64_t)u);
}

LumenVal lumen_bytes_unpack_u32_be(LumenVal xv, LumenVal ov) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len, "bytes.unpack_u32_be");
    int64_t off = rt_u32_arg(ov);
    if (off < 0 || (size_t)off + 4 > len || (size_t)off + 4 < (size_t)off) {
        rt_scratch_free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = ((uint32_t)d[o] << 24) | ((uint32_t)d[o + 1] << 16) | ((uint32_t)d[o + 2] << 8) | (uint32_t)d[o + 3];
    rt_scratch_free(d);
    return lumen_from_int((int64_t)(uint64_t)u);
}

/* ---- crypto.* ----------------------------------------------------------- */

#define RT_ROTR32(x, n) (((x) >> (n)) | ((x) << (32 - (n))))

static void rt_sha256_raw(const uint8_t *data, size_t len, uint8_t out[32]) {
    static const uint32_t K[64] = {
        0x428a2f98U,0x71374491U,0xb5c0fbcfU,0xe9b5dba5U,0x3956c25bU,0x59f111f1U,0x923f82a4U,0xab1c5ed5U,
        0xd807aa98U,0x12835b01U,0x243185beU,0x550c7dc3U,0x72be5d74U,0x80deb1feU,0x9bdc06a7U,0xc19bf174U,
        0xe49b69c1U,0xefbe4786U,0x0fc19dc6U,0x240ca1ccU,0x2de92c6fU,0x4a7484aaU,0x5cb0a9dcU,0x76f988daU,
        0x983e5152U,0xa831c66dU,0xb00327c8U,0xbf597fc7U,0xc6e00bf3U,0xd5a79147U,0x06ca6351U,0x14292967U,
        0x27b70a85U,0x2e1b2138U,0x4d2c6dfcU,0x53380d13U,0x650a7354U,0x766a0abbU,0x81c2c92eU,0x92722c85U,
        0xa2bfe8a1U,0xa81a664bU,0xc24b8b70U,0xc76c51a3U,0xd192e819U,0xd6990624U,0xf40e3585U,0x106aa070U,
        0x19a4c116U,0x1e376c08U,0x2748774cU,0x34b0bcb5U,0x391c0cb3U,0x4ed8aa4aU,0x5b9cca4fU,0x682e6ff3U,
        0x748f82eeU,0x78a5636fU,0x84c87814U,0x8cc70208U,0x90befffaU,0xa4506cebU,0xbef9a3f7U,0xc67178f2U
    };
    uint32_t h[8] = {
        0x6a09e667U, 0xbb67ae85U, 0x3c6ef372U, 0xa54ff53aU,
        0x510e527fU, 0x9b05688cU, 0x1f83d9abU, 0x5be0cd19U
    };
    size_t plen = len + 1 + ((56 - ((len + 1) % 64) + 64) % 64) + 8;
    uint8_t *pad = (uint8_t *)rt_alloc_zero(1, plen);
    if (len) memcpy(pad, data, len);
    pad[len] = 0x80;
    uint64_t bitlen = (uint64_t)len * 8ULL;
    for (int i = 0; i < 8; i++) pad[plen - 8 + i] = (uint8_t)(bitlen >> (56 - i * 8));

    for (size_t off = 0; off < plen; off += 64) {
        uint32_t w[64];
        for (int i = 0; i < 16; i++) {
            w[i] = ((uint32_t)pad[off + i*4] << 24) | ((uint32_t)pad[off + i*4 + 1] << 16) |
                   ((uint32_t)pad[off + i*4 + 2] << 8) | (uint32_t)pad[off + i*4 + 3];
        }
        for (int i = 16; i < 64; i++) {
            uint32_t s0 = RT_ROTR32(w[i-15], 7) ^ RT_ROTR32(w[i-15], 18) ^ (w[i-15] >> 3);
            uint32_t s1 = RT_ROTR32(w[i-2], 17) ^ RT_ROTR32(w[i-2], 19) ^ (w[i-2] >> 10);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint32_t a=h[0], b=h[1], c=h[2], d=h[3], e=h[4], f=h[5], g=h[6], hh=h[7];
        for (int i = 0; i < 64; i++) {
            uint32_t s1 = RT_ROTR32(e, 6) ^ RT_ROTR32(e, 11) ^ RT_ROTR32(e, 25);
            uint32_t ch = (e & f) ^ ((~e) & g);
            uint32_t t1 = hh + s1 + ch + K[i] + w[i];
            uint32_t s0 = RT_ROTR32(a, 2) ^ RT_ROTR32(a, 13) ^ RT_ROTR32(a, 22);
            uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint32_t t2 = s0 + maj;
            hh = g; g = f; f = e; e = d + t1;
            d = c; c = b; b = a; a = t1 + t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    free(pad);
    for (int i = 0; i < 8; i++) {
        out[i*4]   = (uint8_t)(h[i] >> 24);
        out[i*4+1] = (uint8_t)(h[i] >> 16);
        out[i*4+2] = (uint8_t)(h[i] >> 8);
        out[i*4+3] = (uint8_t)(h[i]);
    }
}

LumenVal lumen_crypto_sha256(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len, "crypto.sha256");
    uint8_t digest[32];
    rt_sha256_raw(d, len, digest);
    rt_scratch_free(d);
    return rt_bytes_to_hex_val(digest, 32);
}

LumenVal lumen_crypto_hmac_sha256(LumenVal kv, LumenVal mv) {
    size_t kl = 0, ml = 0;
    uint8_t *k = rt_extract_bytes(kv, &kl, "crypto.hmac_sha256");
    uint8_t *m = rt_extract_bytes(mv, &ml, "crypto.hmac_sha256");
    uint8_t kb[64];
    memset(kb, 0, sizeof(kb));
    if (kl > 64) rt_sha256_raw(k, kl, kb);
    else if (kl > 0) memcpy(kb, k, kl);
    uint8_t *ipad = (uint8_t *)rt_alloc(64 + ml);
    uint8_t opad[96];
    for (int i = 0; i < 64; i++) {
        ipad[i] = kb[i] ^ 0x36U;
        opad[i] = kb[i] ^ 0x5cU;
    }
    if (ml) memcpy(ipad + 64, m, ml);
    rt_sha256_raw(ipad, 64 + ml, opad + 64);
    uint8_t mac[32];
    rt_sha256_raw(opad, 96, mac);
    free(ipad);
    rt_scratch_free(k);
    rt_scratch_free(m);
    return rt_bytes_to_hex_val(mac, 32);
}

LumenVal lumen_crypto_fnv1a(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len, "crypto.fnv1a");
    uint32_t h = 0x811c9dc5U;
    for (size_t i = 0; i < len; i++) {
        h ^= d[i];
        h *= 0x01000193U;
    }
    rt_scratch_free(d);
    return lumen_from_int((int64_t)(uint64_t)h);
}

LumenVal lumen_crypto_crc32(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len, "crypto.crc32");
    uint32_t crc = 0xFFFFFFFFU;
    for (size_t i = 0; i < len; i++) {
        crc ^= d[i];
        for (int j = 0; j < 8; j++) {
            uint32_t mask = (uint32_t)(-(int32_t)(crc & 1U));
            crc = (crc >> 1) ^ (0xEDB88320U & mask);
        }
    }
    rt_scratch_free(d);
    return lumen_from_int((int64_t)(uint64_t)(~crc));
}

static int rt_csprng(uint8_t *buf, size_t n) {
    if (n == 0) return 1;
#ifdef _WIN32
    /* Of the sources of Windows this one loads by far the fastest. */
    HMODULE hp = system_library("bcryptprimitives.dll");
    if (hp) {
        typedef BOOL (WINAPI *PFN_ProcessPrng)(uint8_t*, SIZE_T);
        PFN_ProcessPrng fn = (PFN_ProcessPrng)(void *)GetProcAddress(hp, "ProcessPrng");
        if (fn && fn(buf, n)) return 1;
    }
    HMODULE hb = system_library("bcrypt.dll");
    if (hb) {
        typedef LONG (WINAPI *PFN_BCryptGenRandom)(void*, uint8_t*, ULONG, ULONG);
        PFN_BCryptGenRandom fn = (PFN_BCryptGenRandom)(void *)GetProcAddress(hb, "BCryptGenRandom");
        if (fn && fn(NULL, buf, (ULONG)n, 2) >= 0) return 1;
    }
    HMODULE ha = system_library("advapi32.dll");
    if (ha) {
        typedef BOOLEAN (WINAPI *PFN_RtlGenRandom)(void*, ULONG);
        PFN_RtlGenRandom fn = (PFN_RtlGenRandom)(void *)GetProcAddress(ha, "SystemFunction036");
        if (fn && fn(buf, (ULONG)n)) return 1;
    }
    return 0;
#else
    FILE *f = fopen("/dev/urandom", "rb");
    if (!f) return 0;
    size_t got = fread(buf, 1, n, f);
    fclose(f);
    return got == n;
#endif
}

LumenVal lumen_crypto_random_bytes(LumenVal nv) {
    int64_t n = lumen_to_int(nv);
    if (n < 0) n = 0;
    if (n > 1 << 24) lumen_die("crypto.random_bytes: the count must be at most 16777216");
    uint8_t *buf = (uint8_t *)rt_alloc((size_t)n ? (size_t)n : 1);
    if (!rt_csprng(buf, (size_t)n)) { free(buf); lumen_die("crypto.random_bytes: OS CSPRNG failed"); }
    LumenVal lst = lumen_list_new(n);
    for (int64_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int(buf[i]));
    free(buf);
    return lst;
}

LumenVal lumen_crypto_random_hex(LumenVal nv) {
    int64_t n = lumen_to_int(nv);
    if (n < 0) n = 0;
    if (n > 1 << 24) lumen_die("crypto.random_hex: the count must be at most 16777216");
    uint8_t *buf = (uint8_t *)rt_alloc((size_t)n ? (size_t)n : 1);
    if (!rt_csprng(buf, (size_t)n)) { free(buf); lumen_die("crypto.random_hex: OS CSPRNG failed"); }
    LumenVal v = rt_bytes_to_hex_val(buf, (size_t)n);
    free(buf);
    return v;
}

LumenVal lumen_crypto_ct_eq(LumenVal av, LumenVal bv) {
    size_t la = 0, lb = 0;
    uint8_t *a = rt_extract_bytes(av, &la, "crypto.ct_eq");
    uint8_t *b = rt_extract_bytes(bv, &lb, "crypto.ct_eq");
    int eq = 0;
    if (la == lb) {
        uint8_t diff = 0;
        for (size_t i = 0; i < la; i++) diff |= (a[i] ^ b[i]);
        eq = (diff == 0);
    }
    rt_scratch_free(a);
    rt_scratch_free(b);
    return lumen_bool(eq);
}
