
/* Growable byte buffer. Its block is recorded as scratch (see
   rt_scratch_add), so a raise while it is being filled frees it: release it
   with rt_scratch_free, or rt_scratch_forget it when handing it on. */
typedef struct { uint8_t *p; size_t len, cap; } L2BBuf;
static void l2b_init(L2BBuf *b) {
    b->cap = 64; b->len = 0;
    b->p = (uint8_t *)malloc(b->cap);
    if (!b->p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    rt_scratch_add(b->p);
}
static void l2b_grow(L2BBuf *b, size_t add) {
    if (b->len + add > b->cap) {
        while (b->cap < b->len + add) b->cap *= 2;
        uint8_t *q = (uint8_t *)realloc(b->p, b->cap);
        if (!q) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
        rt_scratch_moved(b->p, q);
        b->p = q;
    }
}
static void l2b_push(L2BBuf *b, uint8_t v) { l2b_grow(b, 1); b->p[b->len++] = v; }
static void l2b_mem(L2BBuf *b, const void *d, size_t n) { if (n) { l2b_grow(b, n); memcpy(b->p + b->len, d, n); b->len += n; } }

static void l2_mp_enc(LumenVal v, L2BBuf *b) {
    if (lumen_is_nil(v)) { l2b_push(b, 0xc0); }
    else if (lumen_is_bool(v)) { l2b_push(b, (v & 1) ? 0xc3 : 0xc2); }
    else if (is_int(v)) {
        int64_t x = lumen_to_int(v);
        if (x >= 0 && x <= 127) l2b_push(b, (uint8_t)x);
        else if (x >= -32 && x < 0) l2b_push(b, (uint8_t)(int8_t)x);
        else if (x >= 0 && x <= 0xff) { l2b_push(b, 0xcc); l2b_push(b, (uint8_t)x); }
        else if (x >= 0 && x <= 0xffff) { uint8_t t[3] = { 0xcd, (uint8_t)(x >> 8), (uint8_t)x }; l2b_mem(b, t, 3); }
        else if (x >= INT32_MIN && x <= INT32_MAX) { uint8_t t[5]; t[0] = 0xd2; l2_w32be(t + 1, (uint32_t)(int32_t)x); l2b_mem(b, t, 5); }
        else { uint8_t t[9]; t[0] = 0xd3; l2_w64be(t + 1, (uint64_t)x); l2b_mem(b, t, 9); }
    } else if (is_double(v)) {
        double d = lumen_to_double(v);
        uint64_t u = 0; memcpy(&u, &d, 8);
        uint8_t t[9]; t[0] = 0xcb; l2_w64be(t + 1, u); l2b_mem(b, t, 9);
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            if (s->len <= 31) l2b_push(b, (uint8_t)(0xa0 | s->len));
            else if (s->len <= 0xff) { l2b_push(b, 0xd9); l2b_push(b, (uint8_t)s->len); }
            else if (s->len <= 0xffff) { uint8_t t[3] = { 0xda, (uint8_t)(s->len >> 8), (uint8_t)s->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdb; l2_w32be(t + 1, (uint32_t)s->len); l2b_mem(b, t, 5); }
            l2b_mem(b, s->data, s->len);
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            if (l->len <= 15) l2b_push(b, (uint8_t)(0x90 | l->len));
            else if (l->len <= 0xffff) { uint8_t t[3] = { 0xdc, (uint8_t)(l->len >> 8), (uint8_t)l->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdd; l2_w32be(t + 1, (uint32_t)l->len); l2b_mem(b, t, 5); }
            for (size_t i = 0; i < l->len; i++) l2_mp_enc(l->items[i], b);
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            if (m->len <= 15) l2b_push(b, (uint8_t)(0x80 | m->len));
            else if (m->len <= 0xffff) { uint8_t t[3] = { 0xde, (uint8_t)(m->len >> 8), (uint8_t)m->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdf; l2_w32be(t + 1, (uint32_t)m->len); l2b_mem(b, t, 5); }
            size_t cursor = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(m, &cursor))) { l2_mp_enc(e->key, b); l2_mp_enc(e->val, b); }
        } else {
            l2b_push(b, 0xc0);
        }
    } else {
        l2b_push(b, 0xc0);
    }
}

LumenVal lumen_encoding_msgpack_encode(LumenVal v) {
    L2BBuf b; l2b_init(&b);
    l2_mp_enc(v, &b);
    LumenVal lst = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p);
    return lst;
}

static const uint8_t *l2_mp_take(const uint8_t *d, size_t n, size_t *pos, size_t k) {
    if (*pos + k > n) lumen_die("encoding.msgpack_decode: truncated");
    const uint8_t *r = d + *pos;
    *pos += k;
    return r;
}

/* A list or map holds at least one byte for each part, so `count` parts in
   less data are cut off: say so before making room for them. */
static size_t l2_mp_count(size_t n, size_t pos, size_t count) {
    if (count > n - pos) lumen_die("encoding.msgpack_decode: truncated");
    return count;
}

static LumenVal l2_mp_dec(const uint8_t *d, size_t n, size_t *pos, int depth) {
    if (depth > 128) lumen_die("encoding.msgpack_decode: nested more than 128 deep");
    if (*pos >= n) lumen_die("encoding.msgpack_decode: unexpected EOF");
    uint8_t t = d[(*pos)++];
    if (t <= 0x7f) return lumen_from_int(t);
    if (t >= 0xe0) return lumen_from_int((int64_t)(int8_t)t);
    if (t == 0xc0) return lumen_nil();
    if (t == 0xc2) return lumen_false();
    if (t == 0xc3) return lumen_true();
    if (t == 0xcc) return lumen_from_int(l2_mp_take(d, n, pos, 1)[0]);
    if (t == 0xcd) { const uint8_t *p = l2_mp_take(d, n, pos, 2); return lumen_from_int(((uint16_t)p[0] << 8) | p[1]); }
    if (t == 0xce) return lumen_from_int((int64_t)l2_r32be(l2_mp_take(d, n, pos, 4)));
    if (t == 0xcf) return lumen_from_int((int64_t)l2_r64be(l2_mp_take(d, n, pos, 8)));
    if (t == 0xd0) return lumen_from_int((int8_t)l2_mp_take(d, n, pos, 1)[0]);
    if (t == 0xd1) { const uint8_t *p = l2_mp_take(d, n, pos, 2); return lumen_from_int((int16_t)(((uint16_t)p[0] << 8) | p[1])); }
    if (t == 0xd2) return lumen_from_int((int32_t)l2_r32be(l2_mp_take(d, n, pos, 4)));
    if (t == 0xd3) return lumen_from_int((int64_t)l2_r64be(l2_mp_take(d, n, pos, 8)));
    if (t == 0xca) { uint32_t u = l2_r32be(l2_mp_take(d, n, pos, 4)); float f; memcpy(&f, &u, 4); return lumen_from_double((double)f); }
    if (t == 0xcb) { uint64_t u = l2_r64be(l2_mp_take(d, n, pos, 8)); double f; memcpy(&f, &u, 8); return lumen_from_double(f); }
    if (t >= 0xa0 && t <= 0xbf) { size_t k = t & 0x1f; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xd9) { size_t k = l2_mp_take(d, n, pos, 1)[0]; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xda) { const uint8_t *p = l2_mp_take(d, n, pos, 2); size_t k = ((size_t)p[0] << 8) | p[1]; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xdb) { size_t k = l2_r32be(l2_mp_take(d, n, pos, 4)); return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xc4 || t == 0xc5) {
        size_t k = (t == 0xc4) ? l2_mp_take(d, n, pos, 1)[0] : ((size_t)l2_mp_take(d, n, pos, 2)[0] << 8);
        if (t == 0xc5) k |= d[*pos - 1];
        return l2_bytes_to_list(l2_mp_take(d, n, pos, k), k);
    }
    if (t == 0xc6) { size_t k = l2_r32be(l2_mp_take(d, n, pos, 4)); return l2_bytes_to_list(l2_mp_take(d, n, pos, k), k); }
    if ((t >= 0x90 && t <= 0x9f) || t == 0xdc || t == 0xdd) {
        size_t cnt = (t <= 0x9f) ? (t & 0xf) : (t == 0xdc ? (((size_t)l2_mp_take(d, n, pos, 2)[0] << 8) | d[*pos - 1]) : l2_r32be(l2_mp_take(d, n, pos, 4)));
        LumenVal lst = lumen_list_new((int64_t)l2_mp_count(n, *pos, cnt));
        for (size_t i = 0; i < cnt; i++) lumen_list_push(lst, l2_mp_dec(d, n, pos, depth + 1));
        return lst;
    }
    if ((t >= 0x80 && t <= 0x8f) || t == 0xde || t == 0xdf) {
        size_t cnt = (t <= 0x8f) ? (t & 0xf) : (t == 0xde ? (((size_t)l2_mp_take(d, n, pos, 2)[0] << 8) | d[*pos - 1]) : l2_r32be(l2_mp_take(d, n, pos, 4)));
        LumenVal m = lumen_map_new();
        l2_mp_count(n, *pos, cnt);
        for (size_t i = 0; i < cnt; i++) { LumenVal k = l2_mp_dec(d, n, pos, depth + 1); LumenVal v = l2_mp_dec(d, n, pos, depth + 1); lumen_map_set(m, k, v); }
        return m;
    }
    char msg[64];
    snprintf(msg, sizeof msg, "encoding.msgpack_decode: unsupported tag 0x%02x", t);
    lumen_die(msg);
    return lumen_nil();
}

LumenVal lumen_encoding_msgpack_decode(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "encoding.msgpack_decode");
    size_t pos = 0;
    LumenVal v = l2_mp_dec(d, n, &pos, 0);
    rt_scratch_free(d);
    return v;
}

/* ---- compress.* (RFC 1951/1952/1950 + TAR + ZIP + ZSTD) --------------- */

static uint32_t l2_adler32(const uint8_t *d, size_t n) {
    uint32_t a = 1, b = 0;
    for (size_t i = 0; i < n; i++) { a = (a + d[i]) % 65521U; b = (b + a) % 65521U; }
    return (b << 16) | a;
}

typedef struct { L2BBuf out; uint32_t bitbuf; int bitcnt; } L2BitW;
static void l2bw_write(L2BitW *w, uint32_t bits, int n) {
    w->bitbuf |= bits << w->bitcnt;
    w->bitcnt += n;
    while (w->bitcnt >= 8) { l2b_push(&w->out, (uint8_t)(w->bitbuf & 0xff)); w->bitbuf >>= 8; w->bitcnt -= 8; }
}
static uint32_t l2_revbits(uint32_t v, int n) {
    uint32_t r = 0;
    for (int i = 0; i < n; i++) { r = (r << 1) | (v & 1U); v >>= 1; }
    return r;
}
static void l2_emit_fixed_lit(L2BitW *w, uint16_t sym) {
    if (sym <= 143) l2bw_write(w, l2_revbits(0x30U + sym, 8), 8);
    else if (sym <= 255) l2bw_write(w, l2_revbits(0x190U + (sym - 144U), 9), 9);
    else if (sym <= 279) l2bw_write(w, l2_revbits(sym - 256U, 7), 7);
    else l2bw_write(w, l2_revbits(0xc0U + (sym - 280U), 8), 8);
}

static uint8_t *l2_deflate_raw(const uint8_t *d, size_t n, size_t *out_len) {
    L2BitW w; l2b_init(&w.out); w.bitbuf = 0; w.bitcnt = 0;
    l2bw_write(&w, 1, 1); /* BFINAL = 1 */
    l2bw_write(&w, 1, 2); /* BTYPE = 1 fixed Huffman */
    static const uint16_t LBASE[29] = {3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258};
    static const uint8_t LEXT[29] = {0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0};
    static const uint16_t DBASE[30] = {1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577};
    static const uint8_t DEXT[30] = {0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13};
    int *head = (int *)rt_alloc(32768 * sizeof(int));
    for (int i = 0; i < 32768; i++) head[i] = -1;
    size_t pos = 0;
    while (pos < n) {
        size_t best_len = 0, best_dist = 0;
        if (pos + 3 <= n) {
            uint32_t h = (((uint32_t)d[pos] << 10) ^ ((uint32_t)d[pos+1] << 5) ^ (uint32_t)d[pos+2]) & 32767U;
            int prev = head[h];
            head[h] = (int)pos;
            if (prev >= 0 && pos - (size_t)prev <= 32768) {
                size_t dist = pos - (size_t)prev, maxl = n - pos;
                if (maxl > 258) maxl = 258;
                size_t ml = 0;
                while (ml < maxl && d[(size_t)prev + ml] == d[pos + ml]) ml++;
                if (ml >= 3) { best_len = ml; best_dist = dist; }
            }
        }
        if (best_len >= 3) {
            int lidx = 0;
            while (lidx + 1 < 29 && LBASE[lidx + 1] <= best_len) lidx++;
            l2_emit_fixed_lit(&w, (uint16_t)(257 + lidx));
            if (LEXT[lidx]) l2bw_write(&w, (uint32_t)(best_len - LBASE[lidx]), LEXT[lidx]);
            int didx = 0;
            while (didx + 1 < 30 && DBASE[didx + 1] <= best_dist) didx++;
            l2bw_write(&w, l2_revbits((uint32_t)didx, 5), 5);
            if (DEXT[didx]) l2bw_write(&w, (uint32_t)(best_dist - DBASE[didx]), DEXT[didx]);
            pos += best_len;
        } else {
            l2_emit_fixed_lit(&w, d[pos++]);
        }
    }
    free(head);
    l2_emit_fixed_lit(&w, 256);
    if (w.bitcnt > 0) l2b_push(&w.out, (uint8_t)(w.bitbuf & 0xff));
    *out_len = w.out.len;
    return rt_scratch_forget(w.out.p);
}

typedef struct { const uint8_t *d; size_t len, pos; uint32_t bitbuf; int bitcnt; } L2BitR;
static uint32_t l2br_bits(L2BitR *r, int n) {
    while (r->bitcnt < n) {
        if (r->pos >= r->len) lumen_die("compress.inflate: unexpected EOF");
        r->bitbuf |= (uint32_t)r->d[r->pos++] << r->bitcnt;
        r->bitcnt += 8;
    }
    uint32_t v = r->bitbuf & ((n == 32) ? 0xFFFFFFFFU : ((1U << n) - 1U));
    r->bitbuf >>= n; r->bitcnt -= n;
    return v;
}
typedef struct { uint16_t counts[16]; uint16_t syms[320]; } L2Huff;
static void l2_build_huff(L2Huff *h, const uint8_t *lens, int n) {
    memset(h, 0, sizeof *h);
    for (int i = 0; i < n; i++) if (lens[i] && lens[i] < 16) h->counts[lens[i]]++;
    uint16_t offs[16] = {0};
    for (int b = 1; b < 15; b++) offs[b + 1] = (uint16_t)(offs[b] + h->counts[b]);
    for (int i = 0; i < n; i++) if (lens[i]) h->syms[offs[lens[i]]++] = (uint16_t)i;
}
static uint16_t l2_dec_sym(L2BitR *r, const L2Huff *h) {
    int code = 0, first = 0, index = 0;
    for (int len = 1; len <= 15; len++) {
        code |= (int)l2br_bits(r, 1);
        int cnt = h->counts[len];
        if (code - cnt < first) return h->syms[index + (code - first)];
        index += cnt; first = (first + cnt) << 1; code <<= 1;
    }
    lumen_die("compress.inflate: invalid huffman code");
    return 0;
}

/* Stops unpacking when `size` goes over the largest size the caller takes. */
static void l2_unpack_limit(size_t size, size_t max) {
    if (size > max) lumen_die("compress: the data unpacks to more than max_bytes");
}

/* The `max_bytes` argument of the functions whose name ends in _max. */
static size_t l2_max_bytes(LumenVal v, const char *name) {
    if (is_int(v) && lumen_to_int(v) >= 0) return (size_t)lumen_to_int(v);
    char msg[96];
    snprintf(msg, sizeof msg, "%s: max_bytes must be an int, 0 or more", name);
    lumen_die(msg);
    return 0;
}

static uint8_t *l2_inflate_raw(const uint8_t *d, size_t n, size_t max, size_t *out_len) {
    static const uint16_t LBASE[29] = {3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258};
    static const uint8_t LEXT[29] = {0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0};
    static const uint16_t DBASE[30] = {1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577};
    static const uint8_t DEXT[30] = {0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13};
    static const uint8_t CL_ORD[19] = {16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15};
    L2BitR r = { d, n, 0, 0, 0 };
    L2BBuf out; l2b_init(&out);
    for (;;) {
        uint32_t bfinal = l2br_bits(&r, 1), btype = l2br_bits(&r, 2);
        if (btype == 0) {
            r.bitbuf = 0; r.bitcnt = 0;
            if (r.pos + 4 > r.len) lumen_die("compress.inflate: unexpected EOF");
            uint16_t blen = l2_r16le(r.d + r.pos), check = l2_r16le(r.d + r.pos + 2); r.pos += 4;
            if (blen != (uint16_t)~check) lumen_die("compress.inflate: stored block length mismatch");
            if (r.pos + blen > r.len) lumen_die("compress.inflate: unexpected EOF");
            l2_unpack_limit(out.len + blen, max);
            l2b_mem(&out, r.d + r.pos, blen); r.pos += blen;
        } else if (btype == 1 || btype == 2) {
            L2Huff lit_h, dist_h;
            if (btype == 1) {
                uint8_t ll[288], dl[32];
                for (int i = 0; i <= 143; i++) ll[i] = 8;
                for (int i = 144; i <= 255; i++) ll[i] = 9;
                for (int i = 256; i <= 279; i++) ll[i] = 7;
                for (int i = 280; i < 288; i++) ll[i] = 8;
                memset(dl, 5, sizeof dl);
                l2_build_huff(&lit_h, ll, 288); l2_build_huff(&dist_h, dl, 32);
            } else {
                int hlit = (int)l2br_bits(&r, 5) + 257, hdist = (int)l2br_bits(&r, 5) + 1, hclen = (int)l2br_bits(&r, 4) + 4;
                uint8_t cl[19] = {0};
                for (int i = 0; i < hclen; i++) cl[CL_ORD[i]] = (uint8_t)l2br_bits(&r, 3);
                L2Huff ch; l2_build_huff(&ch, cl, 19);
                uint8_t all[320] = {0}; int k = 0;
                while (k < hlit + hdist) {
                    uint16_t sym = l2_dec_sym(&r, &ch);
                    if (sym < 16) all[k++] = (uint8_t)sym;
                    else {
                        if (sym == 16 && k == 0) lumen_die("compress.inflate: bad repeat");
                        uint8_t val = sym == 16 ? all[k - 1] : 0;
                        int rep = (sym == 16) ? (3 + (int)l2br_bits(&r, 2)) : (sym == 17 ? (3 + (int)l2br_bits(&r, 3)) : (11 + (int)l2br_bits(&r, 7)));
                        for (int j = 0; j < rep && k < hlit + hdist; j++) all[k++] = val;
                    }
                }
                l2_build_huff(&lit_h, all, hlit); l2_build_huff(&dist_h, all + hlit, hdist);
            }
            for (;;) {
                uint16_t sym = l2_dec_sym(&r, &lit_h);
                if (sym < 256) { l2_unpack_limit(out.len + 1, max); l2b_push(&out, (uint8_t)sym); }
                else if (sym == 256) break;
                else {
                    /* 286, 287 and distances 30, 31 have a code but no meaning. */
                    int lidx = sym - 257;
                    if (lidx >= 29) lumen_die("compress.inflate: bad length symbol");
                    size_t mlen = LBASE[lidx] + (LEXT[lidx] ? l2br_bits(&r, LEXT[lidx]) : 0);
                    uint16_t dsym = l2_dec_sym(&r, &dist_h);
                    if (dsym >= 30) lumen_die("compress.inflate: bad distance symbol");
                    size_t mdist = DBASE[dsym] + (DEXT[dsym] ? l2br_bits(&r, DEXT[dsym]) : 0);
                    if (mdist > out.len) lumen_die("compress.inflate: invalid backreference distance");
                    l2_unpack_limit(out.len + mlen, max);
                    for (size_t k = 0; k < mlen; k++) l2b_push(&out, out.p[out.len - mdist]);
                }
            }
        } else {
            lumen_die("compress.inflate: reserved block type");
        }
        if (bfinal) break;
    }
    *out_len = out.len;
    return rt_scratch_forget(out.p);
}

LumenVal lumen_compress_deflate(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n, "compress.deflate");
    uint8_t *c = l2_deflate_raw(d, n, &on);
    LumenVal v = l2_bytes_to_list(c, on);
    free(c); rt_scratch_free(d); return v;
}
static LumenVal l2_inflate(LumenVal xv, size_t max, const char *who) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n, who);
    uint8_t *u = l2_inflate_raw(d, n, max, &on);
    LumenVal v = l2_bytes_to_list(u, on);
    free(u); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_inflate(LumenVal xv) { return l2_inflate(xv, SIZE_MAX, "compress.inflate"); }
LumenVal lumen_compress_inflate_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.inflate_max";
    return l2_inflate(xv, l2_max_bytes(mv, who), who);
}
LumenVal lumen_compress_gzip(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n, "compress.gzip");
    uint8_t *c = l2_deflate_raw(d, n, &on);
    L2BBuf b; l2b_init(&b);
    uint8_t hdr[10] = {0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff};
    l2b_mem(&b, hdr, 10); l2b_mem(&b, c, on);
    uint8_t trl[8]; l2_w32le(trl, l2_crc32_raw(d, n)); l2_w32le(trl + 4, (uint32_t)n);
    l2b_mem(&b, trl, 8);
    LumenVal v = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p); free(c); rt_scratch_free(d); return v;
}
static LumenVal l2_gunzip(LumenVal xv, size_t max, const char *who) {
    size_t n = 0, on = 0; uint8_t *gz = rt_extract_bytes(xv, &n, who);
    if (n < 18 || gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 8) { rt_scratch_free(gz); lumen_die("compress.gunzip: invalid gzip header"); }
    uint8_t flg = gz[3]; size_t pos = 10;
    if (flg & 4) { if (pos + 2 > n) { rt_scratch_free(gz); lumen_die("compress.gunzip: truncated extra"); } pos += 2 + l2_r16le(gz + pos); }
    if (flg & 8) { while (pos < n && gz[pos] != 0) pos++; pos++; }
    if (flg & 16) { while (pos < n && gz[pos] != 0) pos++; pos++; }
    if (flg & 2) pos += 2;
    if (pos + 8 > n) { rt_scratch_free(gz); lumen_die("compress.gunzip: truncated"); }
    uint8_t *raw = l2_inflate_raw(gz + pos, n - pos - 8, max, &on);
    uint32_t crc = l2_r32le(gz + n - 8);
    if (l2_crc32_raw(raw, on) != crc) { free(raw); rt_scratch_free(gz); lumen_die("compress.gunzip: CRC32 mismatch"); }
    LumenVal v = l2_bytes_to_list(raw, on);
    free(raw); rt_scratch_free(gz); return v;
}
LumenVal lumen_compress_gunzip(LumenVal xv) { return l2_gunzip(xv, SIZE_MAX, "compress.gunzip"); }
LumenVal lumen_compress_gunzip_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.gunzip_max";
    return l2_gunzip(xv, l2_max_bytes(mv, who), who);
}
LumenVal lumen_compress_zlib_compress(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n, "compress.zlib_compress");
    uint8_t *c = l2_deflate_raw(d, n, &on);
    L2BBuf b; l2b_init(&b);
    uint8_t hdr[2] = {0x78, 0x9c}; l2b_mem(&b, hdr, 2); l2b_mem(&b, c, on);
    uint8_t trl[4]; l2_w32be(trl, l2_adler32(d, n)); l2b_mem(&b, trl, 4);
    LumenVal v = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p); free(c); rt_scratch_free(d); return v;
}
static LumenVal l2_zlib_decompress(LumenVal xv, size_t max, const char *who) {
    size_t n = 0, on = 0; uint8_t *z = rt_extract_bytes(xv, &n, who);
    if (n < 6 || (z[0] & 0x0f) != 8) { rt_scratch_free(z); lumen_die("compress.zlib_decompress: invalid zlib header"); }
    size_t pos = (z[1] & 0x20) ? 6 : 2;
    if (pos + 4 > n) { rt_scratch_free(z); lumen_die("compress.zlib_decompress: truncated"); }
    uint8_t *raw = l2_inflate_raw(z + pos, n - pos - 4, max, &on);
    uint32_t ad = l2_r32be(z + n - 4);
    if (l2_adler32(raw, on) != ad) { free(raw); rt_scratch_free(z); lumen_die("compress.zlib_decompress: Adler-32 mismatch"); }
    LumenVal v = l2_bytes_to_list(raw, on);
    free(raw); rt_scratch_free(z); return v;
}
LumenVal lumen_compress_zlib_decompress(LumenVal xv) { return l2_zlib_decompress(xv, SIZE_MAX, "compress.zlib_decompress"); }
LumenVal lumen_compress_zlib_decompress_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.zlib_decompress_max";
    return l2_zlib_decompress(xv, l2_max_bytes(mv, who), who);
}

LumenVal lumen_compress_tar_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.tar_pack: expected map");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    L2BBuf out; l2b_init(&out);
    size_t cursor = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ks = lumen_to_str(e->key); size_t nl = 0; const char *name = rt_str_ptr(ks, &nl);
        size_t pl = 0; uint8_t *pay = rt_extract_bytes(e->val, &pl, "compress.tar_pack");
        uint8_t hdr[512]; memset(hdr, 0, sizeof hdr);
        size_t cp = nl < 99 ? nl : 99; memcpy(hdr, name, cp);
        memcpy(hdr + 100, "0000644\0", 8);
        memcpy(hdr + 108, "0000000\0", 8);
        memcpy(hdr + 116, "0000000\0", 8);
        snprintf((char *)(hdr + 124), 12, "%011llo", (unsigned long long)pl);
        memcpy(hdr + 136, "00000000000\0", 12);
        memset(hdr + 148, ' ', 8);
        hdr[156] = '0';
        memcpy(hdr + 257, "ustar\0", 6);
        memcpy(hdr + 263, "00", 2);
        uint32_t csum = 0; for (int i = 0; i < 512; i++) csum += hdr[i];
        char cs[12]; snprintf(cs, sizeof cs, "%06o", csum);
        memcpy(hdr + 148, cs, 6); hdr[154] = 0; hdr[155] = ' ';
        l2b_mem(&out, hdr, 512);
        l2b_mem(&out, pay, pl);
        rt_scratch_free(pay);
        size_t rem = pl % 512;
        if (rem) { uint8_t z[512] = {0}; l2b_mem(&out, z, 512 - rem); }
    }
    uint8_t eof[1024] = {0}; l2b_mem(&out, eof, 1024);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); return v;
}

LumenVal lumen_compress_tar_unpack(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "compress.tar_unpack");
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos + 512 <= n) {
        const uint8_t *hdr = d + pos; pos += 512;
        int allz = 1; for (int i = 0; i < 512; i++) if (hdr[i]) { allz = 0; break; }
        if (allz) break;
        size_t nend = 0; while (nend < 100 && hdr[nend] != 0) nend++;
        /* Octal digits, with spaces or zero bytes around them. */
        size_t sz = 0; int i = 124;
        while (i < 136 && hdr[i] == ' ') i++;
        while (i < 136 && hdr[i] >= '0' && hdr[i] <= '7') sz = sz * 8 + (size_t)(hdr[i++] - '0');
        while (i < 136 && (hdr[i] == ' ' || hdr[i] == 0)) i++;
        if (i < 136) lumen_die("compress.tar_unpack: the size of an entry is not an octal number");
        if (sz > n - pos) lumen_die("compress.tar_unpack: truncated entry");
        lumen_map_set(m, lumen_str_new_len((const char *)hdr, nend), l2_bytes_to_list(d + pos, sz));
        pos += ((sz + 511) / 512) * 512;
    }
    rt_scratch_free(d); return m;
}

LumenVal lumen_compress_zip_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.zip_pack: expected map");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    L2BBuf out, cd; l2b_init(&out); l2b_init(&cd);
    uint16_t count = 0;
    size_t cursor = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ks = lumen_to_str(e->key); size_t nl = 0; const char *nb = rt_str_ptr(ks, &nl);
        size_t rl = 0, cl = 0; uint8_t *raw = rt_extract_bytes(e->val, &rl, "compress.zip_pack");
        uint8_t *comp = l2_deflate_raw(raw, rl, &cl);
        uint32_t crc = l2_crc32_raw(raw, rl);
        uint32_t lhoff = (uint32_t)out.len;
        uint8_t lh[30]; memset(lh, 0, sizeof lh);
        l2_w32le(lh, 0x04034b50U); l2_w16le(lh + 4, 20); l2_w16le(lh + 8, 8);
        l2_w32le(lh + 14, crc); l2_w32le(lh + 18, (uint32_t)cl); l2_w32le(lh + 22, (uint32_t)rl);
        l2_w16le(lh + 26, (uint16_t)nl);
        l2b_mem(&out, lh, 30); l2b_mem(&out, nb, nl); l2b_mem(&out, comp, cl);
        uint8_t ce[46]; memset(ce, 0, sizeof ce);
        l2_w32le(ce, 0x02014b50U); l2_w16le(ce + 4, 20); l2_w16le(ce + 6, 20); l2_w16le(ce + 10, 8);
        l2_w32le(ce + 16, crc); l2_w32le(ce + 20, (uint32_t)cl); l2_w32le(ce + 24, (uint32_t)rl);
        l2_w16le(ce + 28, (uint16_t)nl); l2_w32le(ce + 42, lhoff);
        l2b_mem(&cd, ce, 46); l2b_mem(&cd, nb, nl);
        free(comp); rt_scratch_free(raw); count++;
    }
    uint32_t cdoff = (uint32_t)out.len, cdsz = (uint32_t)cd.len;
    l2b_mem(&out, cd.p, cd.len);
    uint8_t eocd[22]; memset(eocd, 0, sizeof eocd);
    l2_w32le(eocd, 0x06054b50U); l2_w16le(eocd + 8, count); l2_w16le(eocd + 10, count);
    l2_w32le(eocd + 12, cdsz); l2_w32le(eocd + 16, cdoff);
    l2b_mem(&out, eocd, 22);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(cd.p); rt_scratch_free(out.p); return v;
}

static LumenVal l2_zip_unpack(LumenVal xv, size_t max, const char *who) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, who);
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos + 30 <= n) {
        if (l2_r32le(d + pos) != 0x04034b50U) break;
        uint16_t method = l2_r16le(d + pos + 8);
        uint32_t crc = l2_r32le(d + pos + 14);
        size_t csz = l2_r32le(d + pos + 18);
        size_t nlen = l2_r16le(d + pos + 26);
        size_t elen = l2_r16le(d + pos + 28);
        pos += 30;
        if (nlen + elen + csz > n - pos) { rt_scratch_free(d); lumen_die("compress.zip_unpack: truncated local file"); }
        LumenVal name = lumen_str_new_len((const char *)(d + pos), nlen);
        pos += nlen + elen;
        uint8_t *raw = NULL; size_t rl = 0;
        if (method == 0) { l2_unpack_limit(csz, max); rl = csz; raw = (uint8_t *)rt_alloc(rl ? rl : 1); if (rl) memcpy(raw, d + pos, rl); }
        else if (method == 8) raw = l2_inflate_raw(d + pos, csz, max, &rl);
        else {
            char msg[64];
            snprintf(msg, sizeof msg, "compress.zip_unpack: unsupported method %u", (unsigned)method);
            lumen_die(msg);
        }
        pos += csz;
        max -= rl; /* what the other files may take */
        if (l2_crc32_raw(raw, rl) != crc) { free(raw); rt_scratch_free(d); lumen_die("compress.zip_unpack: CRC32 mismatch"); }
        lumen_map_set(m, name, l2_bytes_to_list(raw, rl));
        free(raw);
    }
    rt_scratch_free(d); return m;
}
LumenVal lumen_compress_zip_unpack(LumenVal xv) { return l2_zip_unpack(xv, SIZE_MAX, "compress.zip_unpack"); }
LumenVal lumen_compress_zip_unpack_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.zip_unpack_max";
    return l2_zip_unpack(xv, l2_max_bytes(mv, who), who);
}

LumenVal lumen_compress_zstd_available(void) { return lumen_true(); }
LumenVal lumen_compress_zstd_compress(LumenVal xv, LumenVal lvl) {
    (void)lvl;
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "compress.zstd_compress");
    L2BBuf out; l2b_init(&out);
    uint8_t hdr[6] = {0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00}; l2b_mem(&out, hdr, 6);
    if (n == 0) { uint8_t eb[3] = {0x01, 0x00, 0x00}; l2b_mem(&out, eb, 3); }
    else {
        size_t off = 0;
        while (off < n) {
            size_t ch = n - off; if (ch > 131071) ch = 131071;
            uint32_t last = (off + ch == n) ? 1U : 0U;
            uint32_t bh = last | ((uint32_t)ch << 3);
            uint8_t b3[3] = { (uint8_t)bh, (uint8_t)(bh >> 8), (uint8_t)(bh >> 16) };
            l2b_mem(&out, b3, 3); l2b_mem(&out, d + off, ch); off += ch;
        }
    }
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); rt_scratch_free(d); return v;
}
static LumenVal l2_zstd_decompress(LumenVal xv, size_t max, const char *who) {
    size_t n = 0; uint8_t *src = rt_extract_bytes(xv, &n, who);
    if (n < 9 || src[0] != 0x28 || src[1] != 0xb5 || src[2] != 0x2f || src[3] != 0xfd) {
        rt_scratch_free(src); lumen_die("compress.zstd_decompress: invalid zstd magic");
    }
    uint8_t fhd = src[4]; size_t pos = 5 + ((fhd & 0x20) ? 0 : 1);
    int df = fhd & 3; pos += (df == 1) ? 1 : (df == 2 ? 2 : (df == 3 ? 4 : 0));
    int ff = (fhd >> 6) & 3;
    pos += (ff == 0) ? ((fhd & 0x20) ? 1 : 0) : (ff == 1 ? 2 : (ff == 2 ? 4 : 8));
    L2BBuf out; l2b_init(&out);
    while (pos + 3 <= n) {
        uint32_t bh = (uint32_t)src[pos] | ((uint32_t)src[pos+1] << 8) | ((uint32_t)src[pos+2] << 16);
        pos += 3;
        uint32_t last = bh & 1U, bt = (bh >> 1) & 3U; size_t bsz = (size_t)(bh >> 3);
        if (bt == 0) {
            if (pos + bsz > n) { rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: truncated raw block"); }
            l2_unpack_limit(out.len + bsz, max);
            l2b_mem(&out, src + pos, bsz); pos += bsz;
        } else if (bt == 1) {
            if (pos >= n) { rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: truncated rle block"); }
            uint8_t byte = src[pos++];
            l2_unpack_limit(out.len + bsz, max);
            l2b_grow(&out, bsz); memset(out.p + out.len, byte, bsz); out.len += bsz;
        } else {
            rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: compressed blocks are not supported");
        }
        if (last) break;
    }
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); rt_scratch_free(src); return v;
}
LumenVal lumen_compress_zstd_decompress(LumenVal xv) { return l2_zstd_decompress(xv, SIZE_MAX, "compress.zstd_decompress"); }
LumenVal lumen_compress_zstd_decompress_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.zstd_decompress_max";
    return l2_zstd_decompress(xv, l2_max_bytes(mv, who), who);
}
