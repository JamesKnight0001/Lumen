/* Hashes of map keys. */

static inline size_t hash_word(uint64_t word) {
    return (size_t)(word * UINT64_C(0x9E3779B97F4A7C15));
}

/* Text often comes from outside: names in a JSON body, headers, form fields. If
   others can compute the hash, they can send names that all belong in one place
   of the map, and each search goes past all of them. So the hash of text is
   SipHash-1-3 with a random key for each process, as in Rust and CPython. The
   order of a map does not depend on it. */
static uint64_t text_key[2];
static int text_key_set;
static LumenLock text_key_lock = LUMEN_LOCK_INIT;

static int rt_csprng(uint8_t *buf, size_t n);

static __attribute__((noinline, cold)) void text_key_init(void) {
    lumen_lock_acq(&text_key_lock);
    if (!text_key_set) {
        if (!rt_csprng((uint8_t *)text_key, sizeof text_key)) {
            /* No random source: take what differs from run to run. */
            text_key[0] = (uint64_t)time(NULL) ^ (uint64_t)(uintptr_t)&text_key;
            text_key[1] = (uint64_t)(uintptr_t)malloc ^ (uint64_t)clock() << 40;
        }
        __atomic_store_n(&text_key_set, 1, __ATOMIC_RELEASE);
    }
    lumen_lock_rel(&text_key_lock);
}

#define SIP_ROUND                                                              \
    do {                                                                       \
        a += b; b = b << 13 | b >> 51; b ^= a; a = a << 32 | a >> 32;          \
        c += d; d = d << 16 | d >> 48; d ^= c;                                 \
        a += d; d = d << 21 | d >> 43; d ^= a;                                 \
        c += b; b = b << 17 | b >> 47; b ^= c; c = c << 32 | c >> 32;          \
    } while (0)

static uint64_t text_hash(const char *text, size_t len) {
    if (!__atomic_load_n(&text_key_set, __ATOMIC_ACQUIRE)) text_key_init();
    uint64_t a = text_key[0] ^ UINT64_C(0x736f6d6570736575), b = text_key[1] ^ UINT64_C(0x646f72616e646f6d);
    uint64_t c = text_key[0] ^ UINT64_C(0x6c7967656e657261), d = text_key[1] ^ UINT64_C(0x7465646279746573);
    uint64_t word;
    size_t left = len;
    for (; left >= 8; left -= 8, text += 8) {
        memcpy(&word, text, 8);
        d ^= word;
        SIP_ROUND;
        a ^= word;
    }
    word = (uint64_t)len << 56;
    for (size_t i = 0; i < left; i++) word |= (uint64_t)(unsigned char)text[i] << (8 * i);
    d ^= word;
    SIP_ROUND;
    a ^= word;
    c ^= 0xff;
    SIP_ROUND;
    SIP_ROUND;
    SIP_ROUND;
    return a ^ b ^ c ^ d;
}

static size_t nonint_hash(LumenVal v) {
    uint64_t h = (uint64_t)v;
    if (is_double(v)) {
        /* A whole float hashes like the int of the same value. */
        double d = lumen_to_double(v);
        if (isfinite(d) && floor(d) == d && d >= -0x1p63 && d < 0x1p63) h = (uint64_t)(int64_t)d;
        else memcpy(&h, &d, 8);
    } else if (lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_STR) {
        LumenStr *s = (LumenStr *)unbox_ptr(v);
        if (s->hash == 0) {
            uint64_t t = text_hash(s->data, s->len);
            s->hash = t ? t : 1; /* 0 means not computed */
        }
        return (size_t)s->hash;
    } else if (counts_by_payload(v) && !lumen_find_op(v, LUMEN_OP_HASH)) {
        h = enum_hash(v, 0);
    } else if (lumen_has_ops) {
        void *fn = lumen_find_op(v, LUMEN_OP_HASH);
        if (fn) h = (uint64_t)lumen_require_int(run1(fn, v), "__hash__ must return int");
        /* With `__eq__` alone nothing says which keys are equal, so all of them
           start in one place and `__eq__` decides. */
        else if (lumen_find_op(v, LUMEN_OP_EQ)) h = UINT64_C(0x6b65792d6f662d65);
    }
    return hash_word(h);
}

/* Small, so that map searches can contain the case of an int. */
static inline size_t val_hash(LumenVal v) {
    if (is_int(v)) return hash_word((uint64_t)lumen_to_int(v));
    return nonint_hash(v);
}
