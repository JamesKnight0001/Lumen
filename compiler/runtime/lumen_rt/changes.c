/* ---- Changes of shared lists and maps ------------------------------------
   Several threads may change one list or map without a mutex. Each operation
   is then one step for the others. Only shared objects (see shared.c) pay for
   it, and no thread waits for others that only read.

   - A change takes the lock of the object. If a reader could see half of it,
     `state` says so while it lasts, and has another value afterwards.
   - One item of a list, or one key of a map, is read without the lock. The
     reader of a map looks at `state` before and after.
   - A function that goes through a whole list or map takes a copy first
     (list_steady, map_steady).
   - Memory that a reader may still look at is not freed at once. It is retired
     until all threads stand still.

   No error is raised and no code of the program runs while a lock is held. The
   keys of a map can have an `__eq__` of the program: a search in such a map
   (STATE_KEYS_RUN_CODE) gives the lock back for each comparison and starts
   again if the map has changed (idx_probe_code). */

LumenVal lumen_list_new(int64_t n);
LumenVal lumen_map_new(void);

#define STATE_KEYS_RUN_CODE 1u
#define STATE_CHANGING 2u
#define STATE_STEP 2u            /* from steady to changing, and on to steady */

#define CHANGE_LOCKS 64
static LumenLock change_locks[CHANGE_LOCKS] = {[0 ... CHANGE_LOCKS - 1] = LUMEN_LOCK_INIT};

static inline int is_shared(const void *o) {
    return __builtin_expect(((const LumenObj *)o)->gc_mark == GC_SHARED, 0);
}
static LumenLock *change_lock_of(const void *o) {
    return &change_locks[((uint64_t)(uintptr_t)o * UINT64_C(0x9E3779B97F4A7C15)) >> 58];
}

static __attribute__((noinline)) LumenLock *change_take(const void *o, uint32_t *state) {
    LumenLock *held = change_lock_of(o);
    lumen_lock_acq(held);
    __atomic_store_n(state, *state + STATE_STEP, __ATOMIC_RELAXED);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    return held;
}
static __attribute__((noinline)) void change_drop(LumenLock *held, uint32_t *state) {
    __atomic_store_n(state, *state + STATE_STEP, __ATOMIC_RELEASE);
    lumen_lock_rel(held);
}
/* Around a change. For an object of this thread alone they do nothing. */
static inline LumenLock *change_begin(const void *o, uint32_t *state) {
    return is_shared(o) ? change_take(o, state) : NULL;
}
static inline void change_end(LumenLock *held, uint32_t *state) {
    if (__builtin_expect(held != NULL, 0)) change_drop(held, state);
}
static void change_fail(LumenLock *held, uint32_t *state, const char *msg) {
    change_end(held, state);
    lumen_die(msg);
}

/* ---- Retired memory ---- */
#define GC_RETIRED_MAX ((size_t)8 << 20)   /* bytes that ask for a collection */
static LumenLock gc_retired_lock = LUMEN_LOCK_INIT;
static void **gc_retired = NULL;
static size_t gc_retired_len = 0, gc_retired_cap = 0, gc_retired_bytes = 0;

static int gc_retired_due(void) {
    size_t bytes = __atomic_load_n(&gc_retired_bytes, __ATOMIC_RELAXED);
    return bytes >= GC_RETIRED_MAX || (gc_stress && bytes);
}
static void gc_retire(void *p, size_t bytes) {
    lumen_lock_acq(&gc_retired_lock);
    if (gc_retired_len == gc_retired_cap) {
        gc_retired_cap = gc_retired_cap ? gc_retired_cap * 2 : 64;
        gc_retired = (void **)xrealloc(gc_retired, gc_retired_cap * sizeof(void *));
    }
    gc_retired[gc_retired_len++] = p;
    __atomic_store_n(&gc_retired_bytes, gc_retired_bytes + bytes, __ATOMIC_RELAXED);
    lumen_lock_rel(&gc_retired_lock);
    if (gc_retired_due()) gc_ask();
}

/* ---- Items ---- */
/* The item `i`, or 0 if the list has none. The length is read first: whoever
   lets a list grow stores the new items before the length. */
static inline int list_at(const LumenList *l, size_t i, LumenVal *out) {
    if (i >= __atomic_load_n(&l->len, __ATOMIC_ACQUIRE)) return 0;
    *out = __atomic_load_n(&__atomic_load_n(&l->items, __ATOMIC_ACQUIRE)[i], __ATOMIC_RELAXED);
    return 1;
}
/* Moves `n` items within a list whose lock is held, for readers without one: each word
   changes at once. */
static void items_move(const LumenList *l, LumenVal *to, const LumenVal *from, size_t n) {
    if (!is_shared(l)) {
        memmove(to, from, n * sizeof(LumenVal));
    } else if (to < from) {
        for (size_t i = 0; i < n; i++) __atomic_store_n(&to[i], from[i], __ATOMIC_RELAXED);
    } else {
        while (n--) __atomic_store_n(&to[n], from[n], __ATOMIC_RELAXED);
    }
}

typedef LumenVal *__attribute__((__may_alias__)) LumenWords;

/* A copy of `*count` records of `width` words at `*data`, as they are at one
   moment. `*at` is the state of the object then. */
static LumenVal *steady_copy(const void *o, const uint32_t *state, const size_t *count,
                             const LumenWords *data, size_t width, size_t *n, uint32_t *at) {
    for (int tries = 0; tries < 8; tries++) {
        uint32_t seen = __atomic_load_n(state, __ATOMIC_ACQUIRE);
        if (seen & STATE_CHANGING) break;
        size_t len = __atomic_load_n(count, __ATOMIC_ACQUIRE);
        const LumenVal *from = __atomic_load_n(data, __ATOMIC_ACQUIRE);
        LumenVal *copy = xalloc_uninit((len ? len : 1) * width * sizeof(LumenVal));
        for (size_t i = 0; i < len * width; i++) copy[i] = __atomic_load_n(&from[i], __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        if (__atomic_load_n(state, __ATOMIC_RELAXED) == seen) {
            *n = len;
            *at = seen;
            return copy;
        }
        xfree(copy);
    }
    LumenLock *held = change_lock_of(o);
    lumen_lock_acq(held);
    *n = *count;
    *at = *state;
    LumenVal *copy = xalloc_uninit((*n ? *n : 1) * width * sizeof(LumenVal));
    memcpy(copy, *data, *n * width * sizeof(LumenVal));
    lumen_lock_rel(held);
    return copy;
}

static __attribute__((noinline)) LumenList *list_copy_shared(const LumenList *l) {
    size_t n;
    uint32_t at;
    LumenVal *items = steady_copy(l, &l->state, &l->len, (const LumenWords *)&l->items, 1, &n, &at);
    LumenList *copy = unbox_ptr(lumen_list_new(1));
    xfree(copy->items);
    copy->items = items;
    copy->len = n;
    copy->cap = n ? n : 1;
    copy->state = at;
    return copy;
}
static _Noreturn void die_needs(const char *name, const char *what, LumenVal v);

/* For a function that goes through a list: the list, or a copy of a shared one. */
static inline LumenList *list_steady(LumenVal v) {
    if (!lumen_is_ptr(v) || ((LumenObj *)unbox_ptr(v))->kind != OBJ_LIST) die_needs(NULL, "a list", v);
    LumenList *l = (LumenList *)unbox_ptr(v);
    return is_shared(l) ? list_copy_shared(l) : l;
}

static __attribute__((noinline)) LumenMap *map_copy_shared(const LumenMap *m) {
    size_t n;
    uint32_t at;
    LumenVal *entries = steady_copy(m, &m->state, &m->used, (const LumenWords *)&m->entries, 2, &n, &at);
    LumenMap *copy = unbox_ptr(lumen_map_new());
    xfree(copy->entries);
    copy->entries = (LumenMapEntry *)entries;
    copy->used = n;
    copy->cap = n ? n : 1;
    size_t cursor = 0;
    while (map_next_entry(copy, &cursor)) copy->len++;
    return copy;
}
/* The same for a map. The copy has no index: it is only for map_next_entry. */
static inline LumenMap *map_steady(LumenVal v) {
    if (!lumen_is_ptr(v) || ((LumenObj *)unbox_ptr(v))->kind != OBJ_MAP) die_needs(NULL, "a map", v);
    LumenMap *m = (LumenMap *)unbox_ptr(v);
    return is_shared(m) ? map_copy_shared(m) : m;
}
