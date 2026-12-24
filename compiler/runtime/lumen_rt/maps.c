
/* A bucket keeps the top half of the hash. It rejects most other keys, and it
   says where the search for this key starts, so that a table can grow and close
   gaps without the keys: their `__hash__` runs once. */
static inline uint32_t hash_frag(size_t h) { return (uint32_t)((uint64_t)h >> 32); }

/* The bucket where a search starts. `hash_word` multiplies, which mixes upwards
   only: the low bits of the hash of 1.5 or of 1 << 20 are zero. So it is the
   top bits. `cap` is a power of two, 8 or more. */
static inline size_t idx_home(uint32_t frag, size_t cap) {
    return (size_t)((uint64_t)frag << 32 >> (__builtin_clzll(cap) + 1));
}

static size_t idx_empty(const LumenMapBucket *buckets, size_t cap, uint32_t frag) {
    size_t i = idx_home(frag, cap);
    while (buckets[i].slot) i = (i + 1) & (cap - 1);
    return i;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void idx_grow(LumenMap *m) {
    size_t old_cap = m->idx_cap;
    size_t cap = lumen_size_mul(old_cap, 2, "map index too large");
    size_t bytes = lumen_size_mul(cap, sizeof(LumenMapBucket), "map index too large");
    LumenMapBucket *old = m->buckets;
    LumenMapBucket *buckets = m->rc == ARENA_RC ? arena_alloc(bytes) : xalloc_uninit(bytes);
    memset(buckets, 0, bytes);
    /* The old table is almost in the order of the hashes, and so is the new one. */
    for (size_t i = 0; i < old_cap; i++)
        if (old[i].slot) buckets[idx_empty(buckets, cap, old[i].frag)] = old[i];
    /* In this order for map_find_shared. */
    __atomic_store_n(&m->buckets, buckets, __ATOMIC_RELEASE);
    __atomic_store_n(&m->idx_cap, cap, __ATOMIC_RELEASE);
    if (is_shared(m)) gc_retire(old, old_cap * sizeof(LumenMapBucket));
    else if (m->rc != ARENA_RC) xfree(old);
}

static inline int map_key_eq(LumenVal stored, LumenVal key, int int_key) {
    if (int_key && is_int(stored)) return lumen_to_int(stored) == lumen_to_int(key);
    return !(int_key && is_int(stored)) && keys_eq(stored, key);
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
    size_t i = idx_home(frag, m->idx_cap);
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
        size_t home = idx_home(m->buckets[i].frag, m->idx_cap);
        if (((hole - home) & mask) < ((i - home) & mask)) {
            m->buckets[hole] = m->buckets[i];
            hole = i;
        }
    }
    m->buckets[hole].slot = 0;
}

/* Moves the entries together that deletions have left apart. */
static void map_compact(LumenMap *m) {
    uint32_t *moved = xalloc_uninit((m->used ? m->used : 1) * sizeof(uint32_t));
    size_t write = 0, cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        moved[cursor - 1] = (uint32_t)(write + 1);
        if (write != cursor - 1) m->entries[write] = *entry;
        write++;
    }
    m->used = write;
    for (size_t i = 0; i < m->idx_cap; i++)
        if (m->buckets[i].slot) m->buckets[i].slot = moved[m->buckets[i].slot - 1];
    xfree(moved);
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
    } else if (is_shared(m)) {
        LumenMapEntry *ne = xalloc_uninit(bytes), *old = m->entries;
        memcpy(ne, old, m->cap * sizeof(LumenMapEntry));
        __atomic_store_n(&m->entries, ne, __ATOMIC_RELEASE);
        gc_retire(old, m->cap * sizeof(LumenMapEntry));
    } else {
        m->entries = xrealloc(m->entries, bytes);
    }
    m->cap = ncap;
}

/* Stores a value where idx_probe has looked: in entry `slot`, or in a new entry
   for bucket `i` if that is 0. */
static inline void map_put_at(LumenMap *m, LumenVal key, size_t h, LumenVal val, uint32_t slot, size_t i) {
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
        i = idx_empty(m->buckets, m->idx_cap, hash_frag(h));
    }
    m->entries[m->used++] = (LumenMapEntry){key, val};
    /* The slot last: map_find_shared goes from there to the entry. */
    m->buckets[i].frag = hash_frag(h);
    __atomic_store_n(&m->buckets[i].slot, (uint32_t)m->used, __ATOMIC_RELEASE);
    m->len = len;
}

static inline void map_put(LumenMap *m, LumenVal key, size_t h, LumenVal val) {
    size_t i;
    uint32_t slot = idx_probe(m, key, h, &i);
    map_put_at(m, key, h, val, slot, i);
}

static void map_take_at(LumenMap *m, uint32_t slot, size_t i) {
    idx_erase(m, i);
    m->entries[slot - 1] = (LumenMapEntry){MAP_VACANT_KEY, lumen_nil()};
    m->len--;
    if (m->len <= m->used / 2) map_compact(m);
}

static int holds_container(LumenVal v); /* container_keys.c */
static LumenVal key_copy(LumenVal key);

/* ---- Keys with an `__eq__` of their own, and lists and maps as keys ----
   The method is code of the program. It can change or read this map, raise, or
   wait for a lock that another thread holds while that thread waits for this
   map. So it runs while no lock is held, and when the map has changed
   meanwhile, the search starts again. */

/* Begins to use such a map. The answer is the lock, or NULL if no other thread
   can reach the map. */
static LumenLock *map_enter(LumenMap *m) {
    LumenLock *lock = is_shared(m) ? change_lock_of(m) : NULL;
    if (lock) lumen_lock_acq(lock);
    return lock;
}
static void map_leave(LumenLock *lock) {
    if (lock) lumen_lock_rel(lock);
}

static uint32_t idx_probe_code(LumenMap *m, LumenVal key, size_t h, size_t *bucket, LumenLock **lock) {
    uint32_t frag = hash_frag(h);
again:;
    uint32_t seen = m->state;
    size_t i = idx_home(frag, m->idx_cap);
    uint32_t slot;
    for (; (slot = m->buckets[i].slot); i = (i + 1) & (m->idx_cap - 1)) {
        if (m->buckets[i].frag != frag) continue;
        LumenVal stored = m->entries[slot - 1].key;
        /* A struct is equal to structs only: `__eq__` never gets a number. */
        if ((obj_kind(stored) == OBJ_STRUCT) != (obj_kind(key) == OBJ_STRUCT)) continue;
        map_leave(*lock);
        int equal = keys_eq(stored, key);
        *lock = map_enter(m);
        if (m->state != seen) goto again;
        if (equal) break;
    }
    *bucket = i;
    return slot;
}

/* The steps of `state` tell idx_probe_code, and threads that copy the map, that
   it changes. */
static void map_step(LumenMap *m) {
    __atomic_store_n(&m->state, m->state + STATE_STEP, __ATOMIC_RELEASE);
    __atomic_thread_fence(__ATOMIC_RELEASE);
}

static __attribute__((noinline)) void map_set_code(LumenMap *m, LumenVal key, LumenVal val) {
    size_t i, h = val_hash(key);
    LumenLock *lock;
    uint32_t slot;
    int copied = !holds_container(key);
    for (;;) {
        int shared = is_shared(m);
        if (shared) { gc_share(key); gc_share(val); }
        lock = map_enter(m);
        slot = idx_probe_code(m, key, h, &i, &lock);
        if (!slot && !copied) {
            map_leave(lock);
            key = key_copy(key);
            h = val_hash(key);
            copied = 1;
            continue;
        }
        if (shared == (lock != NULL)) break;
        map_leave(lock); /* `__eq__` has given the map to another thread */
    }
    if (m->used >= UINT32_MAX - 1 && m->used == m->len) {
        map_leave(lock);
        lumen_die("map too large");
    }
    map_step(m);
    m->state |= STATE_KEYS_RUN_CODE;
    map_put_at(m, key, h, val, slot, i);
    map_step(m);
    map_leave(lock);
}

static __attribute__((noinline)) int map_find_code(LumenMap *m, LumenVal key, LumenVal *val) {
    size_t i, h = val_hash(key);
    LumenLock *lock = map_enter(m);
    uint32_t slot = idx_probe_code(m, key, h, &i, &lock);
    if (slot) *val = m->entries[slot - 1].val;
    map_leave(lock);
    return slot != 0;
}

static __attribute__((noinline)) int map_remove_code(LumenMap *m, LumenVal key, LumenVal *val) {
    size_t i, h = val_hash(key);
    LumenLock *lock = map_enter(m);
    uint32_t slot = idx_probe_code(m, key, h, &i, &lock);
    if (slot) {
        *val = m->entries[slot - 1].val;
        map_step(m);
        map_take_at(m, slot, i);
        map_step(m);
    }
    map_leave(lock);
    return slot != 0;
}

static __attribute__((noinline)) void map_set_shared(LumenMap *m, LumenVal key, LumenVal val) {
    gc_share(key);
    gc_share(val);
    size_t h = val_hash(key);
    LumenLock *held = change_begin(m, &m->state);
    if (m->used >= UINT32_MAX - 1 && m->used == m->len) change_fail(held, &m->state, "map too large");
    map_put(m, key, h, val);
    change_end(held, &m->state);
}

void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val) {
    LumenMap *m = as_map(mv);
    if (__builtin_expect((m->state & STATE_KEYS_RUN_CODE) || key_runs_code(key), 0)) {
        map_set_code(m, key, val);
        return;
    }
    if (is_shared(m)) { map_set_shared(m, key, val); return; }
    map_put(m, key, val_hash(key), val);
}

/* Finds a key while other threads may change the map. All that it can come
   across is valid memory: slots belong to entries that exist, and larger
   tables are stored before their sizes. The answer counts if `state` is the
   same before and after. */
static __attribute__((noinline)) int map_find_shared(LumenMap *m, LumenVal key, LumenVal *val) {
    size_t h = val_hash(key);
    uint32_t frag = hash_frag(h);
    int int_key = is_int(key);
    for (int tries = 0; tries < 8; tries++) {
        uint32_t seen = __atomic_load_n(&m->state, __ATOMIC_ACQUIRE);
        if (seen & (STATE_CHANGING | STATE_KEYS_RUN_CODE)) break;
        size_t mask = __atomic_load_n(&m->idx_cap, __ATOMIC_ACQUIRE) - 1;
        const LumenMapBucket *buckets = __atomic_load_n(&m->buckets, __ATOMIC_ACQUIRE);
        int found = 0;
        for (size_t n = 0, i = idx_home(frag, mask + 1); n <= mask; n++, i = (i + 1) & mask) {
            uint32_t slot = __atomic_load_n(&buckets[i].slot, __ATOMIC_ACQUIRE);
            if (!slot) break;
            if (__atomic_load_n(&buckets[i].frag, __ATOMIC_RELAXED) != frag) continue;
            const LumenMapEntry *entry = &__atomic_load_n(&m->entries, __ATOMIC_ACQUIRE)[slot - 1];
            LumenVal stored = __atomic_load_n(&entry->key, __ATOMIC_RELAXED);
            /* The collector may free `buckets` while the program runs. */
            if (__builtin_expect(key_runs_code(stored), 0)) return map_find_code(m, key, val);
            if (!map_key_eq(stored, key, int_key)) continue;
            *val = __atomic_load_n(&entry->val, __ATOMIC_RELAXED);
            found = 1;
            break;
        }
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        if (__atomic_load_n(&m->state, __ATOMIC_RELAXED) == seen) return found;
    }
    LumenLock *held = map_enter(m);
    if (m->state & STATE_KEYS_RUN_CODE) {
        map_leave(held);
        return map_find_code(m, key, val);
    }
    ptrdiff_t found = map_find(m, key);
    if (found >= 0) *val = m->entries[found].val;
    map_leave(held);
    return found >= 0;
}
static inline int map_read(LumenMap *m, LumenVal key, LumenVal *val) {
    if (__builtin_expect(m->state & STATE_KEYS_RUN_CODE, 0)) return map_find_code(m, key, val);
    if (is_shared(m)) return map_find_shared(m, key, val);
    ptrdiff_t found = map_find(m, key);
    if (found < 0) return 0;
    *val = m->entries[found].val;
    return 1;
}

LumenVal lumen_map_get(LumenVal mv, LumenVal key) {
    LumenVal val;
    return map_read(as_map(mv), key, &val) ? val : lumen_nil();
}

LumenVal lumen_map_index_get(LumenVal mv, LumenVal key) {
    LumenVal val;
    if (!map_read(as_map(mv), key, &val)) {
        /* Name the key, quoting strings, as the interpreter and VM do. */
        char msg[160];
        LumenVal ks = lumen_to_str(key);
        const char *k = lumen_cstr(ks);
        if (obj_kind(key) == OBJ_STR) snprintf(msg, sizeof msg, "key not found: \"%.120s\"", k);
        else snprintf(msg, sizeof msg, "key not found: %.120s", k);
        lumen_die(msg);
    }
    return val;
}

LumenVal lumen_map_get_or(LumenVal mv, LumenVal key, LumenVal dflt) {
    LumenVal val;
    return map_read(as_map(mv), key, &val) ? val : dflt;
}

LumenVal lumen_map_has(LumenVal mv, LumenVal key) {
    LumenVal val;
    return lumen_bool(map_read(as_map(mv), key, &val));
}

LumenVal lumen_map_keys(LumenVal mv) {
    (void)as_map(mv);
    LumenMap *m = map_steady(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, key_copy(entry->key));
    return out;
}
LumenVal lumen_map_values(LumenVal mv) {
    (void)as_map(mv);
    LumenMap *m = map_steady(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, entry->val);
    return out;
}
// items() -> list of [key, value] pairs, in insertion order. Pairs with
// destructuring so `for k, v in m.items()` works.
LumenVal lumen_map_items(LumenVal mv) {
    (void)as_map(mv);
    LumenMap *m = map_steady(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        LumenVal pair = lumen_list_new(2);
        LumenVal val = entry->val;
        lumen_list_push(pair, key_copy(entry->key));
        lumen_list_push(pair, val);
        lumen_list_push(out, pair);
    }
    return out;
}

/* ---- Python's dict methods ---- */
static LumenMap *map_only(LumenVal v, const char *msg) {
    if (obj_kind(v) != OBJ_MAP) lumen_die(msg);
    return (LumenMap *)unbox_ptr(v);
}

/* Takes `key` out and stores its value; 0 if the map has no such key. */
static int map_take(LumenMap *m, LumenVal key, LumenVal *val) {
    size_t i, h = val_hash(key);
    if (__builtin_expect(m->state & STATE_KEYS_RUN_CODE, 0)) return map_remove_code(m, key, val);
    LumenLock *held = change_begin(m, &m->state);
    uint32_t slot = idx_probe(m, key, h, &i);
    if (slot) {
        *val = m->entries[slot - 1].val;
        map_take_at(m, slot, i);
    }
    change_end(held, &m->state);
    return slot != 0;
}

LumenVal lumen_map_pop_or(LumenVal mv, LumenVal key, LumenVal dflt) {
    LumenVal val;
    LumenMap *m = map_only(mv, "method 'pop' on list expects 0 or 1 argument(s), got 2");
    return map_take(m, key, &val) ? val : dflt;
}

LumenVal lumen_map_pop(LumenVal mv, LumenVal key) {
    LumenVal val;
    if (obj_kind(mv) == OBJ_LIST) return list_pop_at(mv, key);
    LumenMap *m = map_only(mv, "pop() requires a list or a map");
    if (!map_take(m, key, &val)) lumen_die("map.pop: the map has no such key; give a default: m.pop(key, default)");
    return val;
}

/* The value of `key`; a map without it gets `val` first. One step. */
LumenVal lumen_map_setdefault(LumenVal mv, LumenVal key, LumenVal val) {
    LumenMap *m = as_map(mv);
    size_t i, h = val_hash(key);
    uint32_t slot;
    if (__builtin_expect((m->state & STATE_KEYS_RUN_CODE) || key_runs_code(key), 0)) {
        LumenLock *lock;
        int copied = !holds_container(key);
        for (;;) {
            int shared = is_shared(m);
            if (shared) { gc_share(key); gc_share(val); }
            lock = map_enter(m);
            slot = idx_probe_code(m, key, h, &i, &lock);
            if (!slot && !copied) {
                map_leave(lock);
                key = key_copy(key);
                h = val_hash(key);
                copied = 1;
                continue;
            }
            if (shared == (lock != NULL)) break;
            map_leave(lock);
        }
        if (slot) {
            val = m->entries[slot - 1].val;
        } else {
            if (m->used >= UINT32_MAX - 1 && m->used == m->len) {
                map_leave(lock);
                lumen_die("map too large");
            }
            map_step(m);
            m->state |= STATE_KEYS_RUN_CODE;
            map_put_at(m, key, h, val, 0, i);
            map_step(m);
        }
        map_leave(lock);
        return val;
    }
    if (is_shared(m)) { gc_share(key); gc_share(val); }
    LumenLock *held = change_begin(m, &m->state);
    slot = idx_probe(m, key, h, &i);
    if (slot) {
        val = m->entries[slot - 1].val;
    } else {
        if (m->used >= UINT32_MAX - 1 && m->used == m->len) change_fail(held, &m->state, "map too large");
        map_put_at(m, key, h, val, 0, i);
    }
    change_end(held, &m->state);
    return val;
}

static LumenVal lumen_map_clear(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenLock *lock = map_enter(m);
    map_step(m);
    for (size_t i = 0; i < m->used; i++) m->entries[i] = (LumenMapEntry){MAP_VACANT_KEY, lumen_nil()};
    for (size_t i = 0; i < m->idx_cap; i++) __atomic_store_n(&m->buckets[i].slot, 0, __ATOMIC_RELAXED);
    m->used = 0;
    m->len = 0;
    map_step(m);
    map_leave(lock);
    return lumen_nil();
}

static LumenVal lumen_map_copy(LumenVal mv) {
    LumenMap *m = map_steady(mv);
    LumenVal out = lumen_map_new();
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_map_set(out, entry->key, entry->val);
    return out;
}

/* One step for other threads, unless keys can run code of the program. */
LumenVal lumen_map_update(LumenVal mv, LumenVal ov) {
    LumenMap *m = map_only(mv, "update() requires a map");
    if (obj_kind(ov) != OBJ_MAP) die_argument("update", "a map", ov);
    if (mv == ov) return lumen_nil();
    LumenMap *s = map_steady(ov);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    if (is_shared(m) && !lumen_has_ops && !((m->state | as_map(ov)->state) & STATE_KEYS_RUN_CODE)) {
        while ((entry = map_next_entry(s, &cursor))) { gc_share(entry->key); gc_share(entry->val); }
        LumenLock *held = change_begin(m, &m->state);
        cursor = 0;
        while ((entry = map_next_entry(s, &cursor))) {
            if (m->used >= UINT32_MAX - 1 && m->used == m->len) change_fail(held, &m->state, "map too large");
            map_put(m, entry->key, val_hash(entry->key), entry->val);
        }
        change_end(held, &m->state);
    } else {
        while ((entry = map_next_entry(s, &cursor))) lumen_map_set(mv, entry->key, entry->val);
    }
    return lumen_nil();
}
