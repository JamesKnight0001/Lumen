
/* Memory from xalloc, xalloc_uninit or xrealloc goes back through xfree or
   xrealloc, never the C library's free or realloc: a host can install its own
   allocator (lumen_set_allocator), and handing one of its blocks to the C
   library heap corrupts it. Memory from malloc, calloc, realloc or strdup
   goes back to the C library. */
static void xfree(void *p) {
    if (p) {
        if (lumen_allocator_set) lumen_allocator.free(lumen_allocator.ctx, p);
        else free(p);
        __atomic_sub_fetch(&lumen_live_allocs, 1, __ATOMIC_RELAXED);
    }
}

int64_t lumen_live_count(void) { return __atomic_load_n(&lumen_live_allocs, __ATOMIC_RELAXED); }
int64_t lumen_total_count(void) { return __atomic_load_n(&lumen_total_allocs, __ATOMIC_RELAXED); }

static LUMEN_TLS void **gc_objects = NULL;
static LUMEN_TLS size_t gc_count = 0;
// gc_old marks the boundary between the "old" generation (indices < gc_old,
// already survived a major collection) and the young nursery (>= gc_old).
// Minor collections only sweep the nursery; every 8th run promotes via a major.
static LUMEN_TLS size_t gc_old = 0;
static LUMEN_TLS uint64_t gc_minor_runs = 0;
static LUMEN_TLS size_t gc_cap = 0;
static LUMEN_TLS void *gc_stack_bottom = NULL;
static int gc_enabled = 0;
// LUMEN_GC_STRESS=1: every cooperative safepoint becomes a full collection.
// Useful for chasing conservative-scan misses; ~3-30x slower but correct.
static int gc_stress = 0;

static LUMEN_TLS uint32_t gc_pause_depth = 0;

// Allocation budget between collections. Scales with live heap size so large
// heaps don't pay a near-full trace every 512 allocations (PERF-4/O4).
static LUMEN_TLS size_t gc_threshold = 512;

// LUMEN_GC_STATS=1: at exit, report collection count, total/max pause, and a
// pause histogram (O4). Diagnostic only; the timer is not read unless enabled.
static int gc_stats_enabled = 0;
static int64_t gc_stat_collections = 0;
static int64_t gc_stat_major = 0;
static double gc_stat_total_ms = 0.0;
static double gc_stat_max_ms = 0.0;
static size_t gc_stat_hist[8] = {0};
static const double gc_stat_edges[7] = {0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0};

static double gc_now_ms(void) {
#ifdef _WIN32
    static LARGE_INTEGER freq;
    static int have_freq = 0;
    if (!have_freq) { QueryPerformanceFrequency(&freq); have_freq = 1; }
    LARGE_INTEGER c;
    QueryPerformanceCounter(&c);
    return (double)c.QuadPart * 1000.0 / (double)freq.QuadPart;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
#endif
}

#define LUMEN_CB_POOL 256
static LumenLock lumen_cb_lock = LUMEN_LOCK_INIT;
static LumenVal lumen_cb_fns[LUMEN_CB_POOL];
static uint8_t lumen_cb_used[LUMEN_CB_POOL];

// Root candidates of the running collection: every word that may point at a
// managed object, in an open-addressed set. A candidate is a root only if it
// equals the address of a registered object, which lumen_gc_collect checks
// while it walks gc_objects. A stack word that merely looks like a pointer
// matches nothing. Roots are few, so the set stays small however large the
// heap is, and an allocation does not touch it (PERF-26).
static LUMEN_TLS void **gc_cand = NULL;
static LUMEN_TLS size_t gc_cand_cap = 0;
static LUMEN_TLS size_t gc_cand_len = 0;
static LUMEN_TLS uintptr_t gc_cand_lo = UINTPTR_MAX, gc_cand_hi = 0;

static inline size_t gc_hash(void *p) {
    uint64_t x = (uint64_t)(uintptr_t)p;
    x *= 0x9E3779B97F4A7C15ull;
    return (size_t)(x >> 32);
}

static void gc_cand_reset(void) {
    // Give back a table that one deep stack or large root collection grew.
    if (gc_cand_cap > 1024 && gc_cand_len < gc_cand_cap / 16) {
        free(gc_cand);
        gc_cand = NULL;
        gc_cand_cap = 0;
    }
    if (gc_cand) memset(gc_cand, 0, gc_cand_cap * sizeof(void *));
    gc_cand_len = 0;
    gc_cand_lo = UINTPTR_MAX;
    gc_cand_hi = 0;
}

static void gc_cand_grow(void) {
    size_t cap = gc_cand_cap ? lumen_size_mul(gc_cand_cap, 2, "gc root set too large") : 1024;
    void **tbl = calloc(cap, sizeof(void *));
    if (!tbl) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
    for (size_t i = 0; i < gc_cand_cap; i++) {
        if (!gc_cand[i]) continue;
        size_t k = gc_hash(gc_cand[i]) & (cap - 1);
        while (tbl[k]) k = (k + 1) & (cap - 1);
        tbl[k] = gc_cand[i];
    }
    free(gc_cand);
    gc_cand = tbl;
    gc_cand_cap = cap;
}

static void gc_cand_add(void *p) {
    if (!p) return;
    if ((gc_cand_len + 1) * 2 > gc_cand_cap) gc_cand_grow();
    size_t mask = gc_cand_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (gc_cand[i]) { if (gc_cand[i] == p) return; i = (i + 1) & mask; }
    gc_cand[i] = p;
    gc_cand_len++;
    if ((uintptr_t)p < gc_cand_lo) gc_cand_lo = (uintptr_t)p;
    if ((uintptr_t)p > gc_cand_hi) gc_cand_hi = (uintptr_t)p;
}

static inline int gc_cand_has(void *p) {
    if ((uintptr_t)p < gc_cand_lo || (uintptr_t)p > gc_cand_hi) return 0;
    size_t mask = gc_cand_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (gc_cand[i]) {
        if (gc_cand[i] == p) return 1;
        i = (i + 1) & mask;
    }
    return 0;
}

// Each thread's heap tags the objects it registers: gc_mark holds
// (heap id << 1) | mark bit. A precise child (a slot of a list, map, struct
// or closure) belongs to this heap exactly when its tag matches, so marking
// needs no lookup. Arena objects and cached literals keep tag 0, and another
// thread's objects carry that heap's tag; both are skipped (PERF-26).
static LUMEN_TLS int gc_heap_tag = 0;
static int gc_next_heap_id = 0;

static inline int gc_tag(void) {
    if (!gc_heap_tag) gc_heap_tag = __atomic_add_fetch(&gc_next_heap_id, 1, __ATOMIC_RELAXED) << 1;
    return gc_heap_tag;
}

static void gc_register(void *o) {
    ((LumenObj *)o)->gc_mark = gc_tag();
    if (gc_count == gc_cap) {
        gc_cap = gc_cap ? lumen_size_mul(gc_cap, 2, "gc object table too large") : 256;
        size_t bytes = lumen_size_mul(gc_cap, sizeof(void *), "gc object table too large");
        gc_objects = xrealloc(gc_objects, bytes);
        if (!gc_objects) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
    }
    gc_objects[gc_count++] = o;
}

// ───────────────────────── arena (escape-analysis allocations) ─────────────
// Objects the compiler proved cannot escape their function are bump-allocated
// here instead of on the GC heap, and freed wholesale when the function returns
// (or unwinds). They are NEVER gc_register'd, so the sweep never frees them
// individually; the collector instead treats every live arena object's direct
// referents as roots (arena_roots) so heap objects they uniquely hold stay
// alive across a mid-function collection. Arena chunks never move, so pointers
// into them stay valid for the object's whole (scope-bounded) lifetime.
#define ARENA_CHUNK (64 * 1024)
#define ARENA_RC (-1)   // sentinel rc marking an arena (non-GC) object
static void gc_mark_child(LumenVal v); // defined with the GC, used by arena roots
typedef struct ArenaChunk { struct ArenaChunk *next; size_t used, cap; char *base; } ArenaChunk;
static LUMEN_TLS ArenaChunk *arena_head = NULL;   // current chunk
static LUMEN_TLS void **arena_objs = NULL;        // every live arena object pointer
static LUMEN_TLS size_t arena_objs_len = 0, arena_objs_cap = 0;
static int arena_enabled = 1;

// A frame remembers where the arena was when a function entered, so reset frees
// exactly what that function (and its callees that already returned) allocated.
typedef struct { ArenaChunk *chunk; size_t used; size_t objs_len; } ArenaFrame;
static LUMEN_TLS ArenaFrame arena_frames[4096];

static ArenaChunk *arena_new_chunk(size_t need) {
    size_t cap = need > ARENA_CHUNK ? need : ARENA_CHUNK;
    ArenaChunk *c = malloc(sizeof(ArenaChunk));
    if (!c) { fprintf(stderr, "lumen: arena oom\n"); exit(1); }
    c->base = malloc(cap);
    if (!c->base) { fprintf(stderr, "lumen: arena oom\n"); exit(1); }
    c->used = 0; c->cap = cap; c->next = arena_head;
    arena_head = c;
    return c;
}

static void *arena_alloc(size_t n) {
    size_t rem = n & 15;
    if (rem) n = lumen_size_add(n, 16 - rem, "arena allocation too large");
    if (!arena_head || n > arena_head->cap - arena_head->used) arena_new_chunk(n);
    void *p = arena_head->base + arena_head->used;
    arena_head->used += n;
    memset(p, 0, n);                            // GC reads kind/mark; zero like calloc
    return p;
}

static void arena_track(void *o) {
    if (arena_objs_len == arena_objs_cap) {
        arena_objs_cap = arena_objs_cap ? lumen_size_mul(arena_objs_cap, 2, "arena object table too large") : 256;
        size_t bytes = lumen_size_mul(arena_objs_cap, sizeof(void *), "arena object table too large");
        arena_objs = xrealloc(arena_objs, bytes);
        if (!arena_objs) { fprintf(stderr, "lumen: arena oom\n"); exit(1); }
    }
    arena_objs[arena_objs_len++] = o;
}

// Is p inside any live arena chunk? Used to (a) skip arena objects in the heap
// sweep/release and (b) route in-place growth to the arena.
static int arena_in(void *p) {
    uintptr_t addr = (uintptr_t)p;
    for (ArenaChunk *c = arena_head; c; c = c->next) {
        uintptr_t base = (uintptr_t)c->base;
        if (addr >= base && addr - base < c->used) return 1;
    }
    return 0;
}

// Save the arena position on function entry. Returns a frame depth token.
int64_t lumen_arena_mark(void) {
    if (!arena_enabled || arena_depth >= 4095) return -1;
    ArenaFrame *f = &arena_frames[arena_depth];
    f->chunk = arena_head;
    f->used = arena_head ? arena_head->used : 0;
    f->objs_len = arena_objs_len;
    return arena_depth++;
}

// Free everything allocated since the matching mark. Frees whole chunks newer
// than the marked one and rewinds the bump pointer + object list.
void lumen_arena_reset(int64_t tok) {
    if (tok < 0 || tok >= (int64_t)arena_depth) return;
    arena_depth = (int)tok;                     // pop this frame and any leaked above it
    ArenaFrame *f = &arena_frames[tok];
    while (arena_head && arena_head != f->chunk) {
        ArenaChunk *c = arena_head; arena_head = c->next;
        free(c->base); free(c);
    }
    if (arena_head) arena_head->used = f->used;
    arena_objs_len = f->objs_len;
}

// Slots visited by the last mark phase (list items, map entries, struct
// fields, captures). A list of a million integers is one object but a million
// slots of tracing work, so the budget must scale with this too (PERF-01).
static LUMEN_TLS size_t gc_trace_work = 0;

// Mark phase hook: every live arena object's direct referents are roots, so the
// heap objects an arena object uniquely holds survive a mid-function collection.
// We do NOT recurse into arena objects here (they aren't gc_objects); iterating
// the full arena_objs list covers arena->arena->heap chains, and gc_markval
// already skips non-heap pointers, so this is cycle-safe.
static void arena_roots(void) {
    for (size_t i = 0; i < arena_objs_len; i++) {
        LumenObj *o = (LumenObj *)arena_objs[i];
        switch (o->kind) {
            case OBJ_LIST: { LumenList *l = (LumenList *)o;
                gc_trace_work += l->len;
                for (size_t k = 0; k < l->len; k++) gc_mark_child(l->items[k]);
                break; }
            case OBJ_MAP: { LumenMap *m = (LumenMap *)o;
                size_t cursor = 0;
                const LumenMapEntry *entry;
                while ((entry = map_next_entry(m, &cursor))) {
                    gc_trace_work += 2;
                    gc_mark_child(entry->key);
                    gc_mark_child(entry->val);
                }
                break; }
            case OBJ_STRUCT: { LumenStruct *s = (LumenStruct *)o;
                gc_trace_work += s->nfields;
                for (size_t k = 0; k < s->nfields; k++) gc_mark_child(s->field_vals[k]);
                break; }
            default: break;
        }
    }
}

static void gc_markval(LumenVal v);

// Explicit gray worklist for the mark phase. Recursive marking used one C
// stack frame per nesting level, so a deeply nested (but perfectly valid)
// value overflowed the native stack at ~30k levels (P3-07). The worklist is
// reused across collections and bounded by the live heap, not by stack size.
static LUMEN_TLS void **gc_gray = NULL;
static LUMEN_TLS size_t gc_gray_len = 0, gc_gray_cap = 0;

static void gc_gray_push(LumenObj *o) {
    if (gc_gray_len == gc_gray_cap) {
        gc_gray_cap = gc_gray_cap ? lumen_size_mul(gc_gray_cap, 2, "gc worklist too large") : 256;
        size_t bytes = lumen_size_mul(gc_gray_cap, sizeof(void *), "gc worklist too large");
        gc_gray = xrealloc(gc_gray, bytes);
        if (!gc_gray) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
    }
    gc_gray[gc_gray_len++] = o;
}

static void gc_visit(LumenVal v) {
    if (!lumen_is_ptr(v)) return;
    LumenObj *o = (LumenObj *)unbox_ptr(v);
    // A precise child: its header says whether this heap owns it (see gc_tag).
    if (o->gc_mark != gc_heap_tag) return;   // another heap's, untracked, or marked
    o->gc_mark = gc_heap_tag | 1;
    gc_gray_push(o);
}

static void gc_drain(void) {
    while (gc_gray_len) {
        LumenObj *o = (LumenObj *)gc_gray[--gc_gray_len];
        switch (o->kind) {
            case OBJ_LIST: {
                LumenList *l = (LumenList *)o;
                gc_trace_work += l->len;
                for (size_t i = 0; i < l->len; i++) gc_visit(l->items[i]);
                break;
            }
            case OBJ_MAP: {
                LumenMap *m = (LumenMap *)o;
                size_t cursor = 0;
                const LumenMapEntry *entry;
                while ((entry = map_next_entry(m, &cursor))) {
                    gc_trace_work += 2;
                    gc_visit(entry->key);
                    gc_visit(entry->val);
                }
                break;
            }
            case OBJ_STRUCT: {
                LumenStruct *s = (LumenStruct *)o;
                gc_trace_work += s->nfields;
                for (size_t i = 0; i < s->nfields; i++) gc_visit(s->field_vals[i]);
                break;
            }
            case OBJ_FUNC: {
                LumenFunc *f = (LumenFunc *)o;
                gc_trace_work += (size_t)f->ncap;
                for (int i = 0; i < f->ncap; i++) gc_visit(f->caps[i]);
                break;
            }
            default: break;
        }
    }
}

// Mark a value held by an arena object, a deque or a heap queue. Such a slot is
// exact, like a slot of a heap object, and there can be millions of them, so
// they are marked by tag instead of becoming candidates. Draining each one at
// once keeps the worklist short. Only valid after the marks were cleared.
static void gc_mark_child(LumenVal v) {
    gc_visit(v);
    if (gc_gray_len) gc_drain();
}

// Name a value as a root. It is marked later, once lumen_gc_collect finds it
// among this heap's objects.
static void gc_markval(LumenVal v) {
    if (lumen_is_ptr(v)) gc_cand_add(unbox_ptr(v));
}

static void gc_mark_callback_roots(void) {
    lumen_lock_acq(&lumen_cb_lock);
    for (uint32_t i = 0; i < LUMEN_CB_POOL; i++)
        if (lumen_cb_used[i]) gc_markval(lumen_cb_fns[i]);
    lumen_lock_rel(&lumen_cb_lock);
}

// ---- Opaque handles -------------------------------------------------------
// A handle is a 48-bit token (fits Lumen's integer payload exactly) naming a
// managed value the library keeps alive. Tokens are index | generation<<20 so
// a released handle can never alias a later object. The table is a GC root:
// a value reachable only through a handle survives collection.
#define LUMEN_HANDLE_IDX_BITS 20
#define LUMEN_HANDLE_IDX_MASK ((1u << LUMEN_HANDLE_IDX_BITS) - 1u)
#define LUMEN_HANDLE_GEN_MASK ((1u << (47 - LUMEN_HANDLE_IDX_BITS)) - 1u)

typedef struct {
    LumenVal val;
    uint32_t gen;
    uint8_t used;
} LumenHandle;

static LumenLock lumen_handles_lock = LUMEN_LOCK_INIT;
static LumenHandle *lumen_handles = NULL;
static size_t lumen_handles_len = 0, lumen_handles_cap = 0;

static LUMEN_TLS int gc_is_main_thread = 0;
static LumenLock gc_adopt_lock = LUMEN_LOCK_INIT;
static void **gc_adopted = NULL;
static size_t gc_adopted_count = 0, gc_adopted_cap = 0;

static void gc_adopt_donate_tls(void) {
    if (!gc_count) return;
    lumen_lock_acq(&gc_adopt_lock);
    size_t need = gc_adopted_count + gc_count;
    if (need > gc_adopted_cap) {
        size_t cap = gc_adopted_cap ? gc_adopted_cap : 256;
        while (cap < need) cap *= 2;
        gc_adopted = (void **)xrealloc(gc_adopted, cap * sizeof(void *));
        gc_adopted_cap = cap;
    }
    memcpy(gc_adopted + gc_adopted_count, gc_objects, gc_count * sizeof(void *));
    gc_adopted_count += gc_count;
    lumen_lock_rel(&gc_adopt_lock);
}

static size_t gc_adopt_drain(void) {
    if (!gc_is_main_thread) return 0;
    lumen_lock_acq(&gc_adopt_lock);
    size_t n = gc_adopted_count;
    if (n == 0) {
        lumen_lock_rel(&gc_adopt_lock);
        return 0;
    }
    void **tmp = (void **)malloc(n * sizeof(void *));
    if (!tmp) { lumen_lock_rel(&gc_adopt_lock); return 0; }
    memcpy(tmp, gc_adopted, n * sizeof(void *));
    gc_adopted_count = 0;
    lumen_lock_rel(&gc_adopt_lock);
    for (size_t i = 0; i < n; i++) gc_register(tmp[i]);
    free(tmp);
    return n;
}

static void gc_mark_thread_and_channel_roots(void);
static void gc_mark_collection_roots(void);

static void gc_mark_handle_roots(void) {
    lumen_lock_acq(&lumen_handles_lock);
    for (size_t i = 0; i < lumen_handles_len; i++)
        if (lumen_handles[i].used) gc_markval(lumen_handles[i].val);
    lumen_lock_rel(&lumen_handles_lock);
}

/* Module-level `static` slots holding Lumen values (lists, maps, strings,
   structs). Compiled programs register each slot once at startup; every
   collection marks what the slots hold. */
static LumenVal **lumen_static_roots;
static size_t lumen_static_roots_len, lumen_static_roots_cap;
static LumenLock lumen_static_roots_lock = LUMEN_LOCK_INIT;
void lumen_gc_add_global_root(LumenVal *slot) {
    lumen_lock_acq(&lumen_static_roots_lock);
    if (lumen_static_roots_len == lumen_static_roots_cap) {
        size_t cap = lumen_static_roots_cap ? lumen_static_roots_cap * 2 : 16;
        LumenVal **grown = realloc(lumen_static_roots, cap * sizeof *grown);
        if (!grown) { lumen_lock_rel(&lumen_static_roots_lock); lumen_die("out of memory registering a static"); }
        lumen_static_roots = grown;
        lumen_static_roots_cap = cap;
    }
    lumen_static_roots[lumen_static_roots_len++] = slot;
    lumen_lock_rel(&lumen_static_roots_lock);
}
static void gc_mark_static_roots(void) {
    lumen_lock_acq(&lumen_static_roots_lock);
    for (size_t i = 0; i < lumen_static_roots_len; i++) gc_markval(*lumen_static_roots[i]);
    lumen_lock_rel(&lumen_static_roots_lock);
}

static uint64_t lumen_handle_token(size_t idx, uint32_t gen) {
    return ((uint64_t)(gen + 1) << LUMEN_HANDLE_IDX_BITS) | (uint64_t)idx;
}

static LumenHandle *lumen_handle_lookup(uint64_t token) {
    size_t idx = (size_t)(token & LUMEN_HANDLE_IDX_MASK);
    uint32_t tgen = (uint32_t)((token >> LUMEN_HANDLE_IDX_BITS) & LUMEN_HANDLE_GEN_MASK);
    if (idx >= lumen_handles_len || !lumen_handles[idx].used) return NULL;
    // The token stores gen+1 so handle 0 is never a valid token; compare the
    // adjusted generation rather than the raw slot value.
    if (((lumen_handles[idx].gen + 1) & LUMEN_HANDLE_GEN_MASK) != tgen) return NULL;
    return &lumen_handles[idx];
}

static void gc_scan(uintptr_t a, uintptr_t b) {
    // Conservative scan: walk the stack range one aligned word at a time. A word
    // that looks NaN-boxed and is a registered object is a root. We never move
    // objects, so treating an ambiguous word as a root is always safe (at worst it
    // keeps something alive a little longer).
    if (b < a) return;
    const uintptr_t word = (uintptr_t)sizeof(uint64_t);
    uintptr_t rem = a % word;
    if (rem) {
        uintptr_t delta = word - rem;
        if (a > UINTPTR_MAX - delta) return;
        a += delta;
    }
    b -= b % word;
    if (b < word || b < a || b - a < word) return;
    for (uintptr_t cur = a; cur <= b - word;) {
        LumenVal w;
        memcpy(&w, (const void *)(uintptr_t)cur, sizeof w);
        gc_markval(w);
        if (cur > UINTPTR_MAX - word) break;
        cur += word;
    }
}

/* A NaN-boxed LumenVal is also a valid double, so optimized code may keep
 * one in a vector register. Win64 treats xmm6-xmm15 as callee-saved and
 * AArch64 treats d8-d15 the same way: a value parked there by a caller
 * frame is in no stack slot, and __builtin_unwind_init does not spill
 * vector registers. Copy them into a local buffer and scan it as a root.
 * Without this, a list or map held only in such a register was freed while
 * still in use (a 20,000-map loop segfaulted at -O1 and above). */
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
static void gc_scan_vector_registers(void) {
#if defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
    uint64_t xs[16];
    __asm__ volatile(
        "movq %%xmm0, 0(%0)\n\tmovq %%xmm1, 8(%0)\n\tmovq %%xmm2, 16(%0)\n\tmovq %%xmm3, 24(%0)\n\t"
        "movq %%xmm4, 32(%0)\n\tmovq %%xmm5, 40(%0)\n\tmovq %%xmm6, 48(%0)\n\tmovq %%xmm7, 56(%0)\n\t"
        "movq %%xmm8, 64(%0)\n\tmovq %%xmm9, 72(%0)\n\tmovq %%xmm10, 80(%0)\n\tmovq %%xmm11, 88(%0)\n\t"
        "movq %%xmm12, 96(%0)\n\tmovq %%xmm13, 104(%0)\n\tmovq %%xmm14, 112(%0)\n\tmovq %%xmm15, 120(%0)"
        : : "r"(xs) : "memory");
    gc_scan((uintptr_t)xs, (uintptr_t)(xs + 16));
#elif defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
    uint64_t ds[8];
    __asm__ volatile(
        "str d8, [%0, #0]\n\tstr d9, [%0, #8]\n\tstr d10, [%0, #16]\n\tstr d11, [%0, #24]\n\t"
        "str d12, [%0, #32]\n\tstr d13, [%0, #40]\n\tstr d14, [%0, #48]\n\tstr d15, [%0, #56]"
        : : "r"(ds) : "memory");
    gc_scan((uintptr_t)ds, (uintptr_t)(ds + 8));
#endif
}

static void gc_run_finalizers(size_t start, size_t end);

static void gc_free(LumenObj *o) {
    switch (o->kind) {
        case OBJ_STR: {
            LumenStr *s = (LumenStr *)o;
            if (s->data != (char *)(s + 1)) xfree(s->data);
            break;
        }
        case OBJ_LIST:   xfree(((LumenList *)o)->items); break;
        case OBJ_MAP:    xfree(((LumenMap *)o)->entries); xfree(((LumenMap *)o)->buckets); break;
        case OBJ_STRUCT: xfree(((LumenStruct *)o)->field_vals); break;
        case OBJ_FUNC:   xfree(((LumenFunc *)o)->caps); break;
        case OBJ_CBUF:   xfree(((LumenCBuf *)o)->data); break;
        default: break;
    }
    xfree(o);
}

// noinline: with LTO enabled (asm backend uses -O3 -flto), the compiler could
// inline this into a caller. Inlining would let a LumenVal live in a caller-saved
// register across the (inlined) collection — __builtin_unwind_init only spills
// callee-saved registers — so the conservative stack scan would miss it and free
// a still-live object. Preventing inlining keeps every live value on the stack.
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_gc_collect(void) {
    if (!gc_enabled || !gc_stack_bottom) return;
    if (gc_pause_depth > 0) return;

    // Amortize: only collect once enough has been allocated since the last
    // run. The budget starts at 512 and grows with the surviving heap, so a
    // 100k-object program collects roughly every 50k+ allocations instead of
    // constantly re-tracing (heap-proportional amortization). Stress mode
    // (LUMEN_GC_STRESS=1) skips the budget so every safepoint collects.
    if (!gc_stress && (size_t)tls_allocs_since_gc < gc_threshold && (size_t)lumen_allocs_since_gc < gc_threshold) return;
    tls_allocs_since_gc = 0;
    lumen_allocs_since_gc = 0;
    double stat_t0 = gc_stats_enabled ? gc_now_ms() : 0.0;

    // Roots are found by conservatively scanning the live C stack. At -O1+ a
    // live LumenVal can sit in a callee-saved register instead of a stack slot,
    // where a plain stack scan can't see it -> use-after-free. __builtin_unwind_init
    // spills all callee-saved registers into the current frame; taking stack_top
    // AFTER it means those spills fall inside the scanned [lo, hi) range.
    __builtin_unwind_init();
    volatile void *probe = NULL;
    void *stack_top = (void *)&probe;
    uintptr_t lo = (uintptr_t)stack_top;
    uintptr_t hi = (uintptr_t)gc_stack_bottom;
    if (lo > hi) { uintptr_t t = lo; lo = hi; hi = t; }

    // Every 8th collection is a major (whole heap); the rest are minor (nursery
    // only). Roots are found by scanning the live C stack conservatively.
    // Stress mode runs a full major every time: maximizes the chance a missing
    // root turns into a visible crash instead of hiding in old-gen silence.
    gc_adopt_drain();
    int major = gc_stress ? 1 : (++gc_minor_runs >= 8);

    gc_cand_reset();
    gc_scan(lo, hi);
    gc_scan_vector_registers();
    gc_mark_callback_roots();
    gc_mark_handle_roots();
    gc_mark_static_roots();
    gc_mark_thread_and_channel_roots();
    if (async_spawn_q) gc_markval(async_spawn_q);

    // Clear every mark before tracing, and pick out the roots on the way.
    int tag = gc_tag();
    gc_gray_len = 0;
    gc_trace_work = 0;
    for (size_t i = 0; i < gc_count; i++) {
        LumenObj *o = (LumenObj *)gc_objects[i];
        o->gc_mark = tag;
        if (gc_cand_has(o)) {
            o->gc_mark = tag | 1;
            gc_gray_push(o);
        }
    }
    gc_drain();
    arena_roots(); // keep heap objects that only an arena object references
    gc_mark_collection_roots();

    size_t sweep_start = major ? 0 : gc_old;
    size_t end = gc_count;
    gc_run_finalizers(sweep_start, end);
    size_t w = sweep_start;
    for (size_t i = sweep_start; i < end; i++) {
        LumenObj *o = (LumenObj *)gc_objects[i];
        if (o->gc_mark & 1) gc_objects[w++] = o;
        else gc_free(o);
    }
    // Preserve any heap objects allocated while running __drop__ finalizers.
    for (size_t i = end; i < gc_count; i++) {
        gc_objects[w++] = gc_objects[i];
    }
    gc_count = w;
    gc_old = w;
    if (major) gc_minor_runs = 0;

    // Next collection waits until roughly half the surviving heap has been
    // allocated again (floor 512 keeps tiny heaps responsive). The trace-work
    // term keeps total marking proportional to allocation when a few large
    // collections hold many slots: visiting a slot costs about a nanosecond
    // and an allocation tens, so one allocation per 16 traced slots bounds
    // marking to a small multiple of allocation cost (PERF-01).
    gc_threshold = 512 + gc_count / 2 + gc_trace_work / 16;

    if (gc_stats_enabled) {
        double dt = gc_now_ms() - stat_t0;
        gc_stat_collections++;
        if (major) gc_stat_major++;
        gc_stat_total_ms += dt;
        if (dt > gc_stat_max_ms) gc_stat_max_ms = dt;
        size_t b = 0;
        while (b < 7 && dt >= gc_stat_edges[b]) b++;
        gc_stat_hist[b]++;
    }
}

void lumen_gc_report(void) {
    /* Per-kind breakdown turns "N objects still live at exit" into an
       actionable leak lead (MEM-6): a program that exits with 3 strings left
       from main() is fine; one that exits with 2M lists in a loop has a bug
       (or needs its data structure scoped). */
    size_t by_kind[8] = {0};
    size_t bytes_by_kind[8] = {0};
    for (size_t i = 0; i < gc_count; i++) {
        LumenObj *o = (LumenObj *)gc_objects[i];
        if (o->kind < 8) {
            by_kind[o->kind]++;
            switch (o->kind) {
                case OBJ_STR:    bytes_by_kind[o->kind] += sizeof(LumenStr) + ((LumenStr *)o)->len + 1; break;
                case OBJ_LIST:   bytes_by_kind[o->kind] += sizeof(LumenList) + ((LumenList *)o)->cap * sizeof(LumenVal); break;
                case OBJ_MAP: { LumenMap *m = (LumenMap *)o;
                    bytes_by_kind[o->kind] += sizeof(LumenMap) + m->cap * sizeof(LumenMapEntry) + m->idx_cap * sizeof(LumenMapBucket); break; }
                case OBJ_STRUCT: bytes_by_kind[o->kind] += sizeof(LumenStruct) + ((LumenStruct *)o)->nfields * sizeof(LumenVal); break;
                default:         bytes_by_kind[o->kind] += sizeof(LumenObj); break;
            }
        }
    }
    fprintf(stderr,
            "[lumen gc] total allocations: %" PRId64 ", still live at exit: %" PRId64 "\n",
            lumen_total_allocs, lumen_live_allocs);
    static const char *names[8] = {"?", "str", "list", "struct", "map", "func", "cbuf", "?"};
    for (int k = 1; k < 7; k++) {
        if (by_kind[k])
            fprintf(stderr, "[lumen gc]   %-6s %zu live (~%zu KB)\n",
                    names[k], by_kind[k], bytes_by_kind[k] / 1024);
    }
    if (gc_stats_enabled) {
        fprintf(stderr,
                "[lumen gc] collections: %" PRId64 " (major %" PRId64 ", minor %" PRId64
                "), total %.2f ms, max %.2f ms\n",
                gc_stat_collections, gc_stat_major,
                gc_stat_collections - gc_stat_major,
                gc_stat_total_ms, gc_stat_max_ms);
        fprintf(stderr,
                "[lumen gc] pauses (ms): <0.05=%zu 0.05-0.1=%zu 0.1-0.25=%zu "
                "0.25-0.5=%zu 0.5-1=%zu 1-2=%zu 2-5=%zu >=5=%zu\n",
                gc_stat_hist[0], gc_stat_hist[1], gc_stat_hist[2],
                gc_stat_hist[3], gc_stat_hist[4], gc_stat_hist[5],
                gc_stat_hist[6], gc_stat_hist[7]);
    }
}
/* Typed-pointer access through a null base (SYS-12). LLVM code checks the base
   before it loads or stores, as the interpreter does, so the access is never
   undefined behavior the optimizer may delete. ASM code has no check, which
   cost 7% to 29% in a pointer loop: its load faults, and the handler below
   reports it. */
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn, noinline, cold))
#endif
void lumen_null_deref(void) {
    lumen_die("null pointer dereference");
}
