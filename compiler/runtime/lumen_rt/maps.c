
/* O2: 32-bit hash fragment stored alongside the slot inside LumenMapBucket. */
static inline uint32_t hash_frag(size_t h) {
    uint64_t x = (uint64_t)h;
    return (uint32_t)(x ^ (x >> 32));
}

static size_t idx_empty(const LumenMap *m, size_t h) {
    size_t mask = m->idx_cap - 1;
    size_t i = h & mask;
    while (m->buckets[i].slot) i = (i + 1) & mask;
    return i;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void idx_grow(LumenMap *m) {
    size_t cap = lumen_size_mul(m->idx_cap, 2, "map index too large");
    size_t bbytes = lumen_size_mul(cap, sizeof(LumenMapBucket), "map index too large");
    if (m->rc == ARENA_RC) {
        m->buckets = arena_alloc(bbytes);
    } else {
        m->buckets = xrealloc(m->buckets, bbytes);
    }
    m->idx_cap = cap;
    memset(m->buckets, 0, bbytes);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        size_t h = val_hash(entry->key);
        m->buckets[idx_empty(m, h)] = (LumenMapBucket){(uint32_t)cursor, hash_frag(h)};
    }
}

static inline int map_key_eq(LumenVal stored, LumenVal key, int int_key) {
    if (int_key && is_int(stored)) return lumen_to_int(stored) == lumen_to_int(key);
    return !(int_key && is_int(stored)) && vals_eq(stored, key);
}

// Return the one-based order slot (zero on a miss). Writers also need its
// bucket. Keep the probed slot in a register through the caller's hit path.
#if defined(__GNUC__) || defined(__clang__)
__attribute__((always_inline))
#endif
static inline uint32_t idx_probe(const LumenMap *m, LumenVal key, size_t h, size_t *bucket) {
    int int_key = is_int(key);
    const LumenMapBucket *buckets = m->buckets;
    size_t mask = m->idx_cap - 1;
    uint32_t frag = hash_frag(h);
    size_t i = h & mask;
    uint32_t slot;
    while ((slot = buckets[i].slot)) {
        if (buckets[i].frag == frag) {
            LumenVal stored = m->entries[slot - 1].key;
            if (map_key_eq(stored, key, int_key)) break;
        }
        i = (i + 1) & mask;
    }
    if (bucket) *bucket = i;
    return slot;
}

// Close a gap in a linear-probe cluster. A subsequent key moves into the
// gap only when its probe from home would have passed that position.
static void idx_erase(LumenMap *m, size_t hole) {
    size_t mask = m->idx_cap - 1;
    for (size_t i = (hole + 1) & mask; m->buckets[i].slot; i = (i + 1) & mask) {
        size_t slot = m->buckets[i].slot - 1;
        size_t home = val_hash(m->entries[slot].key) & mask;
        if (((hole - home) & mask) < ((i - home) & mask)) {
            m->buckets[hole] = m->buckets[i];
            hole = i;
        }
    }
    m->buckets[hole].slot = 0;
}

static void map_compact(LumenMap *m) {
    size_t write = 0, cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        if (write != cursor - 1) {
            // Match the old slot itself because NaN keys are unequal to themselves.
            size_t mask = m->idx_cap - 1;
            size_t i = val_hash(entry->key) & mask;
            while (m->buckets[i].slot != cursor) i = (i + 1) & mask;
            m->buckets[i].slot = (uint32_t)(write + 1);
            m->entries[write] = *entry;
        }
        write++;
    }
    m->used = write;
}

// Tiny maps use a short linear scan for reads. Writes always maintain the index.
#define MAP_LINEAR_MAX 8

static ptrdiff_t map_find(const LumenMap *m, LumenVal key) {
    if (m->used <= MAP_LINEAR_MAX) {
        int int_key = is_int(key);
        size_t cursor = 0;
        const LumenMapEntry *entry;
        while ((entry = map_next_entry(m, &cursor))) {
            if (map_key_eq(entry->key, key, int_key)) return (ptrdiff_t)(cursor - 1);
        }
        return -1;
    }
    return (ptrdiff_t)idx_probe(m, key, val_hash(key), NULL) - 1;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void map_grow_entries(LumenMap *m) {
    if (m->cap > SIZE_MAX / 2) lumen_die("map too large");
    size_t ncap = m->cap * 2;
    size_t bytes = lumen_size_mul(ncap, sizeof(LumenMapEntry), "map too large");
    if (m->rc == ARENA_RC) {
        LumenMapEntry *ne = arena_alloc(bytes);
        memcpy(ne, m->entries, lumen_size_mul(m->used, sizeof(LumenMapEntry), "map too large"));
        m->entries = ne;
    } else {
        m->entries = xrealloc(m->entries, bytes);
    }
    m->cap = ncap;
}

void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val) {
    LumenMap *m = as_map(mv);
    if (__builtin_expect(m->gc_mark == GC_SHARED, 0)) {
        gc_share(key);
        gc_share(val);
    }
    size_t h = val_hash(key);
    size_t i;
    uint32_t slot = idx_probe(m, key, h, &i);
    if (slot) {
        m->entries[slot - 1].val = val;
        return;
    }
    if (m->used >= UINT32_MAX - 1) {
        if (m->used == m->len) lumen_die("map too large");
        map_compact(m);
    }
    if (m->used == m->cap) map_grow_entries(m);
    size_t len = m->len + 1;
    if (m->idx_cap > SIZE_MAX / 7 || len > SIZE_MAX / 10) lumen_die("map too large");
    if (len * 10 >= m->idx_cap * 7) {
        idx_grow(m);
        i = idx_empty(m, h);
    }
    m->entries[m->used++] = (LumenMapEntry){key, val};
    m->buckets[i] = (LumenMapBucket){(uint32_t)m->used, hash_frag(h)};
    m->len = len;
}

LumenVal lumen_map_get(LumenVal mv, LumenVal key) {
    LumenMap *m = as_map(mv);
    ptrdiff_t found = map_find(m, key);
    if (found >= 0) return m->entries[found].val;
    return lumen_nil();
}

LumenVal lumen_map_index_get(LumenVal mv, LumenVal key) {
    LumenMap *m = as_map(mv);
    ptrdiff_t found = map_find(m, key);
    if (found < 0) {
        /* Name the key, quoting strings, as the interpreter and VM do. */
        char msg[160];
        LumenVal ks = lumen_to_str(key);
        const char *k = lumen_cstr(ks);
        if (obj_kind(key) == OBJ_STR) snprintf(msg, sizeof msg, "key not found: \"%.120s\"", k);
        else snprintf(msg, sizeof msg, "key not found: %.120s", k);
        lumen_die(msg);
    }
    return m->entries[found].val;
}

LumenVal lumen_map_get_or(LumenVal mv, LumenVal key, LumenVal dflt) {
    LumenMap *m = as_map(mv);
    ptrdiff_t found = map_find(m, key);
    return found >= 0 ? m->entries[found].val : dflt;
}

LumenVal lumen_map_has(LumenVal mv, LumenVal key) {
    LumenMap *m = as_map(mv);
    return map_find(m, key) >= 0 ? lumen_true() : lumen_false();
}

LumenVal lumen_map_keys(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, entry->key);
    return out;
}
LumenVal lumen_map_values(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, entry->val);
    return out;
}
// items() -> list of [key, value] pairs, in insertion order. Pairs with
// destructuring so `for k, v in m.items()` works.
LumenVal lumen_map_items(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, entry->key);
        lumen_list_push(pair, entry->val);
        lumen_list_push(out, pair);
    }
    return out;
}
