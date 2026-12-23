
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
// equals the address of a registered object, which the collection checks while
// it walks the object list. A stack word that merely looks like a pointer
// matches nothing. Roots are few, so the set stays small however large the
// heap is, and an allocation does not touch it (PERF-26).
//
// The state of a walk is in one struct that the functions hand on: with GCC on
// Windows each access to a thread-local variable is a function call.
typedef struct {
    void **cand;                 // the candidate set
    size_t cand_cap, cand_len;
    uintptr_t cand_lo, cand_hi;  // the lowest and highest candidate
    uintptr_t min, max;          // only words in this range can be candidates
    int from, to;                // see gc_visit
    void **gray;                 // objects whose children are not visited yet
    size_t gray_len, gray_cap;
    size_t work;                 // slots visited (see gc_threshold)
    size_t found;                // objects visited
} GcWalk;
static LUMEN_TLS GcWalk gc_walk;

static inline size_t gc_hash(void *p) {
    uint64_t x = (uint64_t)(uintptr_t)p;
    x *= 0x9E3779B97F4A7C15ull;
    return (size_t)(x >> 32);
}

static void gc_cand_reset(GcWalk *w) {
    // Give back a table that one deep stack or large root collection grew.
    if (w->cand_cap > 1024 && w->cand_len < w->cand_cap / 16) {
        free(w->cand);
        w->cand = NULL;
        w->cand_cap = 0;
    }
    if (w->cand) memset(w->cand, 0, w->cand_cap * sizeof(void *));
    w->cand_len = 0;
    w->cand_lo = UINTPTR_MAX;
    w->cand_hi = 0;
}

static void gc_cand_grow(GcWalk *w) {
    size_t cap = w->cand_cap ? lumen_size_mul(w->cand_cap, 2, "gc root set too large") : 1024;
    void **tbl = calloc(cap, sizeof(void *));
    if (!tbl) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
    for (size_t i = 0; i < w->cand_cap; i++) {
        if (!w->cand[i]) continue;
        size_t k = gc_hash(w->cand[i]) & (cap - 1);
        while (tbl[k]) k = (k + 1) & (cap - 1);
        tbl[k] = w->cand[i];
    }
    free(w->cand);
    w->cand = tbl;
    w->cand_cap = cap;
}

static void gc_cand_add(GcWalk *w, void *p) {
    if ((uintptr_t)p < w->min || (uintptr_t)p > w->max || !p) return;
    if ((w->cand_len + 1) * 2 > w->cand_cap) gc_cand_grow(w);
    size_t mask = w->cand_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (w->cand[i]) { if (w->cand[i] == p) return; i = (i + 1) & mask; }
    w->cand[i] = p;
    w->cand_len++;
    if ((uintptr_t)p < w->cand_lo) w->cand_lo = (uintptr_t)p;
    if ((uintptr_t)p > w->cand_hi) w->cand_hi = (uintptr_t)p;
}

static inline int gc_cand_has(const GcWalk *w, void *p) {
    if ((uintptr_t)p < w->cand_lo || (uintptr_t)p > w->cand_hi) return 0;
    size_t mask = w->cand_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (w->cand[i]) {
        if (w->cand[i] == p) return 1;
        i = (i + 1) & mask;
    }
    return 0;
}

// Each thread's heap tags the objects it registers: gc_mark holds
// (heap id << 1) | mark bit. A precise child (a slot of a list, map, struct
// or closure) belongs to this heap exactly when its tag matches, so marking
// needs no lookup. Arena objects and cached literals keep tag 0, and objects
// that several threads can reach have the tag GC_SHARED (see shared.c); both
// are skipped (PERF-26). Outside of a collection the mark bit is clear.
#define GC_SHARED 2
static LUMEN_TLS int gc_heap_tag = 0;
static int gc_next_heap_id = 1;   // 1 stands for the shared objects
static int gc_threads_used = 0;   // set before a second thread can exist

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
// referents as roots (gc_visit_arena) so heap objects they uniquely hold stay
// alive across a mid-function collection. Arena chunks never move, so pointers
// into them stay valid for the object's whole (scope-bounded) lifetime.
#define ARENA_CHUNK (64 * 1024)
#define ARENA_RC (-1)   // sentinel rc marking an arena (non-GC) object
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
// Explicit gray worklist for the mark phase. Recursive marking used one C
// stack frame per nesting level, so a deeply nested (but perfectly valid)
// value overflowed the native stack at ~30k levels (P3-07). The worklist is
// reused across collections and bounded by the live heap, not by stack size.
static __attribute__((noinline)) void gc_gray_grow(GcWalk *w) {
    w->gray_cap = w->gray_cap ? lumen_size_mul(w->gray_cap, 2, "gc worklist too large") : 256;
    size_t bytes = lumen_size_mul(w->gray_cap, sizeof(void *), "gc worklist too large");
    w->gray = xrealloc(w->gray, bytes);
    if (!w->gray) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
}
static inline void gc_gray_push(GcWalk *w, LumenObj *o) {
    if (__builtin_expect(w->gray_len == w->gray_cap, 0)) gc_gray_grow(w);
    w->gray[w->gray_len++] = o;
}

// gc_visit gives an object with the tag `from` the tag `to` and puts it on
// the worklist. One walk so serves three uses: marking the objects of this
// thread, marking shared objects, and sharing an object with all it refers to.
static inline void gc_visit_object(GcWalk *w, LumenObj *o) {
    if (o->gc_mark != w->from) return;
    o->gc_mark = w->to;
    w->found++;
    if (o->kind >= OBJ_LIST && o->kind <= OBJ_FUNC) gc_gray_push(w, o);   // the others have no children
}
static inline void gc_visit(GcWalk *w, LumenVal v) {
    if (lumen_is_ptr(v)) gc_visit_object(w, (LumenObj *)unbox_ptr(v));
}
// Starts a walk that changes the tag `from` to `to`.
static void gc_walk_begin(GcWalk *w, int from, int to) {
    w->from = from;
    w->to = to;
    w->gray_len = 0;
    w->work = 0;
    w->found = 0;
}

static void gc_visit_children(GcWalk *w, LumenObj *o) {
    switch (o->kind) {
        case OBJ_LIST: {
            LumenList *l = (LumenList *)o;
            w->work += l->len;
            for (size_t i = 0; i < l->len; i++) gc_visit(w, l->items[i]);
            break;
        }
        case OBJ_MAP: {
            LumenMap *m = (LumenMap *)o;
            size_t cursor = 0;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                w->work += 2;
                gc_visit(w, entry->key);
                gc_visit(w, entry->val);
            }
            break;
        }
        case OBJ_STRUCT: {
            LumenStruct *s = (LumenStruct *)o;
            w->work += s->nfields;
            for (size_t i = 0; i < s->nfields; i++) gc_visit(w, s->field_vals[i]);
            break;
        }
        case OBJ_FUNC: {
            LumenFunc *f = (LumenFunc *)o;
            w->work += (size_t)f->ncap;
            for (int i = 0; i < f->ncap; i++) gc_visit(w, f->caps[i]);
            break;
        }
        default: break;
    }
}

// Follows everything on the worklist.
static void gc_drain(GcWalk *w) {
    while (w->gray_len) gc_visit_children(w, (LumenObj *)w->gray[--w->gray_len]);
}

// Heap objects that only an arena object refers to stay alive. The list holds
// every arena object of a thread, so chains of them need no recursion.
static void gc_visit_arena(GcWalk *w, void **objects, size_t n) {
    for (size_t i = 0; i < n; i++) {
        gc_visit_children(w, (LumenObj *)objects[i]);
        if (w->gray_len) gc_drain(w);
    }
}

// Visit a value held by a deque, a heap queue or another root. There can be
// millions of them. Draining each one at once keeps the worklist short.
static void gc_mark_child(GcWalk *w, LumenVal v) {
    gc_visit(w, v);
    if (w->gray_len) gc_drain(w);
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

static void gc_mark_thread_and_channel_roots(GcWalk *w);
static void gc_mark_collection_roots(GcWalk *w);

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
        if (!grown) lumen_die_unlock(&lumen_static_roots_lock, "out of memory registering a static");
        lumen_static_roots = grown;
        lumen_static_roots_cap = cap;
    }
    lumen_static_roots[lumen_static_roots_len++] = slot;
    lumen_lock_rel(&lumen_static_roots_lock);
}
/* Everything that is not in the hands of one thread: callbacks, handles,
   statics, threads, channels, deques and heaps. No other thread runs when this
   is called, so it takes no locks. */
static void gc_visit_roots(GcWalk *w) {
    for (uint32_t i = 0; i < LUMEN_CB_POOL; i++)
        if (lumen_cb_used[i]) gc_mark_child(w, lumen_cb_fns[i]);
    for (size_t i = 0; i < lumen_handles_len; i++)
        if (lumen_handles[i].used) gc_mark_child(w, lumen_handles[i].val);
    for (size_t i = 0; i < lumen_static_roots_len; i++) gc_mark_child(w, *lumen_static_roots[i]);
    gc_mark_thread_and_channel_roots(w);
    gc_mark_collection_roots(w);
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

static void gc_scan(GcWalk *w, uintptr_t a, uintptr_t b) {
    // Conservative scan: walk the stack range one aligned word at a time. A word
    // that is a registered object, NaN-boxed or as a plain address, is a root:
    // optimized code may keep only the address of an object and box it again
    // where it is used. We never move objects, so treating an ambiguous word as
    // a root is always safe (at worst it keeps something alive a little longer).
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
        LumenVal v;
        memcpy(&v, (const void *)(uintptr_t)cur, sizeof v);
        if (lumen_is_ptr(v)) gc_cand_add(w, unbox_ptr(v));
        else if (!(v >> 48) && !(v & 7)) gc_cand_add(w, (void *)(uintptr_t)v);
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
static void gc_scan_vector_registers(GcWalk *w) {
#if defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
    uint64_t xs[16];
    __asm__ volatile(
        "movq %%xmm0, 0(%0)\n\tmovq %%xmm1, 8(%0)\n\tmovq %%xmm2, 16(%0)\n\tmovq %%xmm3, 24(%0)\n\t"
        "movq %%xmm4, 32(%0)\n\tmovq %%xmm5, 40(%0)\n\tmovq %%xmm6, 48(%0)\n\tmovq %%xmm7, 56(%0)\n\t"
        "movq %%xmm8, 64(%0)\n\tmovq %%xmm9, 72(%0)\n\tmovq %%xmm10, 80(%0)\n\tmovq %%xmm11, 88(%0)\n\t"
        "movq %%xmm12, 96(%0)\n\tmovq %%xmm13, 104(%0)\n\tmovq %%xmm14, 112(%0)\n\tmovq %%xmm15, 120(%0)"
        : : "r"(xs) : "memory");
    gc_scan(w, (uintptr_t)xs, (uintptr_t)(xs + 16));
#elif defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
    uint64_t ds[8];
    __asm__ volatile(
        "str d8, [%0, #0]\n\tstr d9, [%0, #8]\n\tstr d10, [%0, #16]\n\tstr d11, [%0, #24]\n\t"
        "str d12, [%0, #32]\n\tstr d13, [%0, #40]\n\tstr d14, [%0, #48]\n\tstr d15, [%0, #56]"
        : : "r"(ds) : "memory");
    gc_scan(w, (uintptr_t)ds, (uintptr_t)(ds + 8));
#endif
}

static int lumen_has_ops;   // a struct has operators or a __drop__ (objects.c)
static void gc_run_finalizer(LumenObj *o);
static void gc_safepoint(void);
static int gc_shared_due(void);
static int gc_collect_all(GcWalk *w);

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

// The shared objects, except those that are still in the list of the thread
// that made them.
static LumenLock gc_shared_lock = LUMEN_LOCK_INIT;
static void **gc_shared = NULL;
static size_t gc_shared_count = 0, gc_shared_cap = 0;

// The caller holds gc_shared_lock, or all other threads stand still.
static void gc_shared_add(void *o) {
    if (gc_shared_count == gc_shared_cap) {
        gc_shared_cap = gc_shared_cap ? gc_shared_cap * 2 : 1024;
        gc_shared = (void **)xrealloc(gc_shared, gc_shared_cap * sizeof(void *));
    }
    gc_shared[gc_shared_count++] = o;
}

// Frees objects that nothing refers to. They have the tag of this thread, so
// an object is shared again when a finalizer puts it where others reach it.
static void gc_free_dead(void **objects, size_t n) {
    if (!lumen_has_ops) {
        for (size_t i = 0; i < n; i++) gc_free((LumenObj *)objects[i]);
        return;
    }
    gc_pause_depth++;
    for (size_t i = 0; i < n; i++) gc_run_finalizer((LumenObj *)objects[i]);
    gc_pause_depth--;
    lumen_lock_acq(&gc_shared_lock);
    for (size_t i = 0; i < n; i++) {
        if (((LumenObj *)objects[i])->gc_mark == GC_SHARED) gc_shared_add(objects[i]);
        else gc_free((LumenObj *)objects[i]);
    }
    lumen_lock_rel(&gc_shared_lock);
}

// Collects the objects of this thread. Its stack is in the candidate set.
static void gc_collect_local(GcWalk *walk) {
    tls_allocs_since_gc = 0;
    __atomic_store_n(&lumen_allocs_since_gc, 0, __ATOMIC_RELAXED);
    int tag = gc_tag();
    void **objects = gc_objects;
    size_t n = gc_count;
    gc_walk_begin(walk, tag, tag | 1);
    for (size_t i = 0; i < n; i++)
        if (gc_cand_has(walk, objects[i])) gc_visit_object(walk, (LumenObj *)objects[i]);
    gc_drain(walk);
    gc_visit_arena(walk, arena_objs, arena_objs_len);
    gc_mark_child(walk, async_spawn_q);
    if (!gc_threads_used) gc_visit_roots(walk);   // else they hold shared objects only

    // Sweep. Every collection looks at all objects: one that stayed behind
    // would refer to freed objects, and a stale word on the stack could make
    // a later collection follow it.
    size_t w = 0, dead = 0;
    void **garbage = NULL;
    int locked = 0, finalizers = lumen_has_ops;
    for (size_t i = 0; i < n; i++) {
        LumenObj *o = (LumenObj *)objects[i];
        if (o->gc_mark == (tag | 1)) {
            o->gc_mark = tag;
            objects[w++] = o;
        } else if (o->gc_mark == GC_SHARED) {
            if (!locked) lumen_lock_acq(&gc_shared_lock);
            locked = 1;
            gc_shared_add(o);
        } else if (finalizers) {
            if (!garbage) garbage = (void **)xalloc_uninit((n - i) * sizeof(void *));
            garbage[dead++] = o;
        } else {
            gc_free(o);
        }
    }
    if (locked) lumen_lock_rel(&gc_shared_lock);
    gc_count = w;
    // Finalizers may allocate; their objects join the list.
    gc_free_dead(garbage, dead);
    xfree(garbage);
}

// noinline: with LTO enabled (asm backend uses -O3 -flto), the compiler could
// inline this into a caller. Inlining would let a LumenVal live in a caller-saved
// register across the (inlined) collection — __builtin_unwind_init only spills
// callee-saved registers — so the conservative stack scan would miss it and free
// a still-live object. Preventing inlining keeps every live value on the stack.
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
static void gc_collect_now(int all, int local) {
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

    // A collection of this thread alone needs only candidates between its first
    // and its last object.
    GcWalk *w = &gc_walk;
    w->min = all ? 0 : UINTPTR_MAX;
    w->max = all ? UINTPTR_MAX : 0;
    if (!all) {
        void **objects = gc_objects;
        for (size_t i = 0, n = gc_count; i < n; i++) {
            uintptr_t at = (uintptr_t)objects[i];
            if (at < w->min) w->min = at;
            if (at > w->max) w->max = at;
        }
    }
    gc_cand_reset(w);
    gc_scan(w, lo, hi);
    gc_scan_vector_registers(w);
    if (all && gc_collect_all(w)) tls_allocs_since_gc = 0;
    else if (local) gc_collect_local(w);
    else return;

    // Next collection waits until roughly half the surviving heap has been
    // allocated again (floor 512 keeps tiny heaps responsive). The trace-work
    // term keeps total marking proportional to allocation when a few large
    // collections hold many slots: visiting a slot costs about a nanosecond
    // and an allocation tens, so one allocation per 16 traced slots bounds
    // marking to a small multiple of allocation cost (PERF-01).
    gc_threshold = 512 + gc_count / 2 + w->work / 16;

    if (gc_stats_enabled) {
        double dt = gc_now_ms() - stat_t0;
        gc_stat_collections++;
        gc_stat_total_ms += dt;
        if (dt > gc_stat_max_ms) gc_stat_max_ms = dt;
        size_t b = 0;
        while (b < 7 && dt >= gc_stat_edges[b]) b++;
        gc_stat_hist[b]++;
    }
}

/* Every turn of a loop comes here. The registers are saved in gc_collect_now,
   so that a call with nothing to do costs a few comparisons. */
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_gc_collect(void) {
    int all = 0;
    if (__builtin_expect(gc_threads_used, 0)) {
        gc_safepoint();
        all = gc_shared_due();
    }
    // Amortize: only collect once enough has been allocated since the last
    // run. The budget starts at 512 and grows with the surviving heap, so a
    // 100k-object program collects roughly every 50k+ allocations instead of
    // constantly re-tracing (heap-proportional amortization). Stress mode
    // (LUMEN_GC_STRESS=1) skips the budget so every safepoint collects.
    int local = gc_stress || (size_t)tls_allocs_since_gc >= gc_threshold || (size_t)lumen_allocs_since_gc >= gc_threshold;
    if (__builtin_expect(!all && !local, 1)) return;
    if (!gc_enabled || !gc_stack_bottom || gc_pause_depth > 0) return;
    gc_collect_now(all, local);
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
                "[lumen gc] collections: %" PRId64 ", total %.2f ms, max %.2f ms\n",
                gc_stat_collections, gc_stat_total_ms, gc_stat_max_ms);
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
