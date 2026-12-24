
/* ---- Objects that several threads can reach -------------------------------
   Each thread has a heap of its own and collects it without the others. That
   works as long as no other thread can reach an object of that heap. So an
   object becomes shared, with everything it refers to, before a second thread
   can see it: when it goes into a channel, a deque, a heap or a static, when
   it is the function, argument or result of a thread, and when it is stored
   in an object that is shared already (gc_write). A shared object never refers
   to a local one.

   Shared objects have the tag GC_SHARED. The collections of single threads
   pass over them. After enough new ones, one thread collects the objects of
   all threads while these stand still for a moment: a thread stops at its next
   safepoint, and one that waits inside the runtime (GC_WAIT) stands still
   already. If a thread does not stop in time, nothing is freed and the next
   attempt comes GC_RETRY_MS later. */

#define GC_STOP_MS 10.0          /* how long the others wait for the last thread */
#define GC_RETRY_MS 100.0        /* then waiting takes a tenth of the time at most */
#define GC_SHARED_MIN 4096

/* A function that waits. No caller keeps a value in a general register across
   such a call that is not in the frame of this function too, because it is
   never inlined and starts with __builtin_unwind_init. */
#define GC_WAITS __attribute__((noinline))

/* A thread that uses Lumen values, as the shared collection sees it. The
   pointers lead to its thread-local variables. */
typedef struct LumenThreadHeap {
    struct LumenThreadHeap *next;
    int known, waiting, tag;
    uint64_t regs[10];   /* vector registers that a call preserves */
    void *top;
    void **bottom;
    void ***objects;
    size_t *count;
    void ***arena;
    size_t *arena_count;
    LumenVal *queue;
} LumenThreadHeap;

static LUMEN_TLS LumenThreadHeap gc_self;
static LumenLock gc_world_lock = LUMEN_LOCK_INIT;
static LumenCond gc_world_cv = LUMEN_COND_INIT;
static LumenThreadHeap *gc_world = NULL;   /* all known threads */
static int gc_running = 0;                 /* those that do not stand still */
static int gc_stopping = 0;

static size_t gc_shared_new = 0;           /* objects shared since the last collection */
static size_t gc_shared_limit = GC_SHARED_MIN;
static LUMEN_TLS int gc_shared_now = 0;    /* gc.collect() asks for one */

static double gc_retry_at = 0.0;           /* after an attempt that failed */

static int gc_shared_due(void) {
    if (!gc_self.known) return 0;
    if (gc_shared_now) return 1;
    if (__atomic_load_n(&gc_shared_new, __ATOMIC_RELAXED) < __atomic_load_n(&gc_shared_limit, __ATOMIC_RELAXED)
        && !gc_retired_due()) return 0;
    double retry;
    __atomic_load(&gc_retry_at, &retry, __ATOMIC_RELAXED);
    return retry == 0.0 || gc_now_ms() >= retry;
}

/* Lets other threads reach `v`. Only the thread that owns it may call this. */
static __attribute__((noinline)) void gc_share(LumenVal v) {
    if (!gc_heap_tag || !lumen_is_ptr(v)) return;
    if (((LumenObj *)unbox_ptr(v))->gc_mark != gc_heap_tag) return;
    GcWalk *w = &gc_walk;
    gc_walk_begin(w, gc_heap_tag, GC_SHARED);
    gc_visit(w, v);
    gc_drain(w);
    __atomic_add_fetch(&gc_shared_new, w->found, __ATOMIC_RELAXED);
}
/* A value that goes where any thread may take it. */
static inline void gc_publish(LumenVal v) {
    if (gc_threads_used) gc_share(v);
}
/* To call before `v` is stored in the object `into`. */
static inline void gc_write(const void *into, LumenVal v) {
    if (__builtin_expect(((const LumenObj *)into)->gc_mark == GC_SHARED, 0)) gc_share(v);
}
void lumen_static_set(LumenVal *slot, LumenVal v) {
    gc_publish(v);
    *slot = v;
}

/* Makes this thread known to shared collections. Its frames from `bottom` on
   are looked through. */
static void gc_thread_begin(void) {
    gc_self.bottom = &gc_stack_bottom;
    gc_self.objects = &gc_objects;
    gc_self.count = &gc_count;
    gc_self.arena = &arena_objs;
    gc_self.arena_count = &arena_objs_len;
    gc_self.queue = &async_spawn_q;
    lumen_lock_acq(&gc_world_lock);
    while (gc_stopping) lumen_cond_wait(&gc_world_cv, &gc_world_lock);
    if (!alloc_counts.limit) count_begin();
    gc_self.known = 1;
    gc_self.waiting = 0;
    gc_self.tag = gc_tag();
    gc_self.next = gc_world;
    gc_world = &gc_self;
    gc_running++;
    lumen_lock_rel(&gc_world_lock);
}

/* No value of this thread is in use any more: frees its objects, except the
   shared ones, and forgets the thread. */
static void gc_thread_end(void) {
    if (!gc_self.known) return;
    /* A finalizer can make new objects. They go too. */
    while (gc_count) {
        size_t n = gc_count, dead = 0;
        void **objects = gc_objects;
        gc_objects = NULL;
        gc_count = gc_cap = 0;
        lumen_lock_acq(&gc_shared_lock);
        for (size_t i = 0; i < n; i++) {
            if (((LumenObj *)objects[i])->gc_mark == GC_SHARED) gc_shared_add(objects[i]);
            else objects[dead++] = objects[i];
        }
        lumen_lock_rel(&gc_shared_lock);
        gc_free_dead(objects, dead);
        xfree(objects);
    }
    count_end();
    /* This thread still counts as running, so no collection reads the list. */
    lumen_lock_acq(&gc_world_lock);
    LumenThreadHeap **at = &gc_world;
    while (*at != &gc_self) at = &(*at)->next;
    *at = gc_self.next;
    gc_self.known = 0;
    gc_running--;
    if (gc_stopping) lumen_cond_broadcast(&gc_world_cv);
    lumen_lock_rel(&gc_world_lock);
}

/* Around a call that can wait for something outside of this thread, in a
   GC_WAITS function. The code between the two must not touch Lumen objects or
   raise an error, but it may read the bytes of a string: gc_collect_all keeps
   objects whose contents a waiting thread points into. */
static __attribute__((noinline)) void gc_wait_begin(void) {
    if (!gc_self.known || gc_self.waiting++) return;
    count_flush();
    /* It cannot collect now. It asks again at its next allocation. */
    if (alloc_counts.since_gc >= alloc_counts.limit) gc_ask_over();
    uint64_t *r = gc_self.regs;
#if defined(__x86_64__)
    __asm__ volatile(
        "movq %%xmm6, 0(%0)\n\tmovq %%xmm7, 8(%0)\n\tmovq %%xmm8, 16(%0)\n\tmovq %%xmm9, 24(%0)\n\t"
        "movq %%xmm10, 32(%0)\n\tmovq %%xmm11, 40(%0)\n\tmovq %%xmm12, 48(%0)\n\tmovq %%xmm13, 56(%0)\n\t"
        "movq %%xmm14, 64(%0)\n\tmovq %%xmm15, 72(%0)"
        : : "r"(r) : "memory");
#elif defined(__aarch64__)
    __asm__ volatile(
        "stp d8, d9, [%0, #0]\n\tstp d10, d11, [%0, #16]\n\t"
        "stp d12, d13, [%0, #32]\n\tstp d14, d15, [%0, #48]"
        : : "r"(r) : "memory");
#else
    (void)r;
#endif
    volatile uint64_t here = 0;   /* below the frames of all callers */
    gc_self.top = (void *)&here;
    lumen_lock_acq(&gc_world_lock);
    gc_running--;
    if (gc_stopping) lumen_cond_broadcast(&gc_world_cv);
    lumen_lock_rel(&gc_world_lock);
}
static __attribute__((noinline)) void gc_wait_over(void) {
    if (!gc_self.known || --gc_self.waiting) return;
#ifdef _WIN32
    DWORD error = GetLastError();
#endif
    int saved = errno;
    lumen_lock_acq(&gc_world_lock);
    while (gc_stopping) lumen_cond_wait(&gc_world_cv, &gc_world_lock);
    gc_running++;
    lumen_lock_rel(&gc_world_lock);
    errno = saved;
#ifdef _WIN32
    SetLastError(error);
#endif
}
/* The thread may stand still in here. The empty statement after the call keeps
   the frame of the caller until then: without it the call is the last one, and
   the compiler gives the frame with the saved registers back first. */
static inline __attribute__((always_inline)) void gc_wait_end(void) {
    gc_wait_over();
    __asm__ volatile("" : : : "memory");
}

/* Takes a lock that another thread may hold for long. */
static GC_WAITS void lumen_lock_wait_slow(LumenLock *l) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_lock_acq(l);
    gc_wait_end();
}
static inline void lumen_lock_wait(LumenLock *l) {
    if (!lumen_lock_try(l)) lumen_lock_wait_slow(l);
}
/* Waits for a condition whose lock is `l`. A collection does not take that
   lock, so this thread may hold it while it stands still. */
static GC_WAITS void lumen_cond_wait_gc(LumenCond *c, LumenLock *l) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_cond_wait(c, l);
    gc_wait_end();
}

/* Stands still when another thread asks for it. */
static GC_WAITS void gc_stand_still(void) {
    __builtin_unwind_init();
    gc_wait_begin();
    gc_wait_end();
}
static void gc_safepoint(void) {
    if (__atomic_load_n(&gc_stopping, __ATOMIC_ACQUIRE) && !gc_pause_depth) gc_stand_still();
}

/* Makes the other threads stand still. Returns 0 when one of them did not, or
   when another thread collects already. */
static int gc_world_stop(void) {
    lumen_lock_acq(&gc_world_lock);
    if (gc_stopping) {
        lumen_lock_rel(&gc_world_lock);
        gc_safepoint();
        return 0;
    }
    __atomic_store_n(&gc_stopping, 1, __ATOMIC_RELEASE);
    double start = gc_now_ms();
    while (gc_running > 1 && gc_now_ms() - start < GC_STOP_MS) {
        gc_ask();
        lumen_cond_wait_ms(&gc_world_cv, &gc_world_lock, 1);
    }
    int still = gc_running <= 1;
    double retry = still ? 0.0 : gc_now_ms() + GC_RETRY_MS;
    __atomic_store(&gc_retry_at, &retry, __ATOMIC_RELAXED);
    if (!still) {
        __atomic_store_n(&gc_stopping, 0, __ATOMIC_RELEASE);
        lumen_cond_broadcast(&gc_world_cv);
    }
    gc_ask_over();
    lumen_lock_rel(&gc_world_lock);
    return still;
}
static void gc_world_start(void) {
    lumen_lock_acq(&gc_world_lock);
    __atomic_store_n(&gc_stopping, 0, __ATOMIC_RELEASE);
    lumen_cond_broadcast(&gc_world_cv);
    lumen_lock_rel(&gc_world_lock);
}

/* Words of the threads that wait, in ascending order. A runtime function may
   have only a pointer to the bytes of a string while it sends them. */
static uintptr_t *gc_inner = NULL;
static size_t gc_inner_len = 0, gc_inner_cap = 0;

static void gc_inner_add(uintptr_t a, uintptr_t b) {
    for (a = (a + 7) & ~(uintptr_t)7; a + 8 <= b; a += 8) {
        uint64_t w = *(volatile uint64_t *)a;
        if (w < 4096 || w >> 48) continue;   /* no address of a program */
        if (gc_inner_len == gc_inner_cap) {
            gc_inner_cap = gc_inner_cap ? gc_inner_cap * 2 : 1024;
            gc_inner = (uintptr_t *)xrealloc(gc_inner, gc_inner_cap * sizeof(uintptr_t));
        }
        gc_inner[gc_inner_len++] = (uintptr_t)w;
    }
}
static int gc_inner_order(const void *a, const void *b) {
    uintptr_t x = *(const uintptr_t *)a, y = *(const uintptr_t *)b;
    return (x > y) - (x < y);
}
static int gc_inner_has(const LumenObj *o) {
    uintptr_t start;
    size_t size;
    if (o->kind == OBJ_STR) {
        start = (uintptr_t)((const LumenStr *)o)->data;
        size = ((const LumenStr *)o)->len;
    } else if (o->kind == OBJ_CBUF) {
        start = (uintptr_t)((const LumenCBuf *)o)->data;
        size = ((const LumenCBuf *)o)->len;
    } else {
        return 0;
    }
    if (start > gc_inner[gc_inner_len - 1] || start + size < gc_inner[0]) return 0;
    size_t lo = 0, hi = gc_inner_len;    /* the first word that is not below */
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (gc_inner[mid] < start) lo = mid + 1;
        else hi = mid;
    }
    return lo < gc_inner_len && gc_inner[lo] <= start + size;
}
static void gc_visit_held(GcWalk *w, void **objects, size_t n) {
    for (size_t i = 0; i < n; i++) {
        LumenObj *o = (LumenObj *)objects[i];
        if (gc_cand_has(w, o) || (gc_inner_len && gc_inner_has(o))) gc_visit_object(w, o);
    }
}

/* Collects the objects of all threads, shared or not, while they stand still.
   The caller's own stack is already in the candidate set. Local objects are
   collected with the rest: a list that its thread has dropped but not swept
   yet would keep shared objects alive, and refer to freed ones later.
   Returns 0 when the threads did not stop. */
static int gc_collect_all(GcWalk *walk) {
    if (!gc_world_stop()) return 0;
    size_t total = gc_shared_count;
    gc_inner_len = 0;
    for (LumenThreadHeap *t = gc_world; t; t = t->next) {
        total += *t->count;
        if (t == &gc_self) continue;
        gc_scan(walk, (uintptr_t)t->regs, (uintptr_t)(t->regs + 10));
        if (!*t->bottom) continue;
        gc_scan(walk, (uintptr_t)t->top, (uintptr_t)*t->bottom);
        gc_inner_add((uintptr_t)t->top, (uintptr_t)*t->bottom);
    }
    if (gc_inner_len) qsort(gc_inner, gc_inner_len, sizeof(uintptr_t), gc_inner_order);
    void **garbage = total ? (void **)xalloc_uninit(total * sizeof(void *)) : NULL;
    size_t dead = 0, live = 0;
    /* One tag for all heaps, so that one walk goes through all of them. The
       shared objects first leave the lists of the threads that made them. */
    for (LumenThreadHeap *t = gc_world; t; t = t->next) {
        void **objects = *t->objects;
        size_t w = 0;
        for (size_t i = 0; i < *t->count; i++) {
            LumenObj *o = (LumenObj *)objects[i];
            if (o->gc_mark == GC_SHARED) { gc_shared_add(o); continue; }
            o->gc_mark = GC_SHARED;
            objects[w++] = o;
        }
        *t->count = w;
    }
    gc_walk_begin(walk, GC_SHARED, GC_SHARED | 1);
    gc_visit_held(walk, gc_shared, gc_shared_count);
    for (LumenThreadHeap *t = gc_world; t; t = t->next) {
        gc_visit_held(walk, *t->objects, *t->count);
        gc_visit_arena(walk, *t->arena, *t->arena_count);
        gc_mark_child(walk, *t->queue);
    }
    gc_drain(walk);
    gc_visit_roots(walk);
    walk->work = 0;   /* it was not the work of this thread alone */

    int own = gc_tag();
    for (LumenThreadHeap *t = gc_world; t; t = t->next) {
        size_t w = 0;
        for (size_t i = 0; i < *t->count; i++) {
            LumenObj *o = (LumenObj *)(*t->objects)[i];
            int marked = o->gc_mark & 1;
            o->gc_mark = marked ? t->tag : own;
            if (marked) (*t->objects)[w++] = o;
            else garbage[dead++] = o;
        }
        *t->count = w;
        live += w;
    }
    size_t w = 0;
    for (size_t i = 0; i < gc_shared_count; i++) {
        LumenObj *o = (LumenObj *)gc_shared[i];
        int marked = o->gc_mark & 1;
        o->gc_mark = marked ? GC_SHARED : own;   /* see gc_free_dead */
        if (marked) gc_shared[w++] = o;
        else garbage[dead++] = o;
    }
    gc_shared_count = w;
    gc_shared_new = 0;
    gc_shared_limit = gc_stress ? 64 : GC_SHARED_MIN + (live + w) / 2;
    void **retired = gc_retired;       /* nobody reads it now */
    size_t retired_len = gc_retired_len;
    gc_retired = NULL;
    gc_retired_len = gc_retired_cap = gc_retired_bytes = 0;
    gc_world_start();

    gc_free_dead(garbage, dead);
    xfree(garbage);
    for (size_t i = 0; i < retired_len; i++) xfree(retired[i]);
    xfree(retired);
    return 1;
}

/* Before the first second thread starts: shares what every thread can reach. */
static void gc_threads_begin(void) {
    if (gc_threads_used) return;
    gc_thread_begin();
    gc_walk_begin(&gc_walk, gc_tag(), GC_SHARED);
    gc_visit_roots(&gc_walk);
    if (gc_stress) gc_shared_limit = 64;
    gc_threads_used = 1;
}

/* From here on, these calls let the other threads collect while they wait. */
#define GC_WAITING(type, name, params, call) GC_WAITING_ON(type, name, params, call, NULL)
/* The same for a call that reads the contents of a Lumen object, `held`. The
   pointer has to be in memory: the collector of another thread sees the stack
   of this one but not its registers, and the caller may be done with the object. */
#define GC_WAITING_ON(type, name, params, call, held) \
    static GC_WAITS type gc_##name params { \
        __builtin_unwind_init(); \
        const void *volatile kept = (held); \
        gc_wait_begin(); \
        type result = call; \
        gc_wait_end(); \
        (void)kept; \
        return result; \
    }
#ifdef _WIN32
typedef SOCKET GcSock;
typedef int GcSockLen, GcSockSize;
#else
typedef int GcSock;
typedef socklen_t GcSockLen;
typedef ssize_t GcSockSize;
#endif
GC_WAITING(GcSock, accept, (GcSock s, struct sockaddr *a, GcSockLen *n), accept(s, a, n))
GC_WAITING(int, connect, (GcSock s, const struct sockaddr *a, GcSockLen n), connect(s, a, n))
GC_WAITING(GcSockSize, recv, (GcSock s, void *p, size_t n, int f), recv(s, p, n, f))
GC_WAITING_ON(GcSockSize, send, (GcSock s, const void *p, size_t n, int f), send(s, p, n, f), p)
GC_WAITING(GcSockSize, recvfrom, (GcSock s, void *p, size_t n, int f, struct sockaddr *a, GcSockLen *an), recvfrom(s, p, n, f, a, an))
GC_WAITING_ON(GcSockSize, sendto, (GcSock s, const void *p, size_t n, int f, const struct sockaddr *a, GcSockLen an), sendto(s, p, n, f, a, an), p)
#define accept gc_accept
#define connect gc_connect
#define recv gc_recv
#define send gc_send
#define recvfrom gc_recvfrom
#define sendto gc_sendto
GC_WAITING_ON(int, system, (const char *c), system(c), c)
#undef system
#define system gc_system
#ifdef _WIN32
GC_WAITING(int, select, (int n, fd_set *r, fd_set *w, fd_set *e, const struct timeval *t), select(n, r, w, e, t))
GC_WAITING(int, WSAPoll, (WSAPOLLFD *p, ULONG n, INT ms), WSAPoll(p, n, ms))
GC_WAITING(BOOL, ReadFile, (HANDLE h, void *p, DWORD n, DWORD *got, OVERLAPPED *o), ReadFile(h, p, n, got, o))
GC_WAITING(BOOL, LockFileEx, (HANDLE h, DWORD f, DWORD z, DWORD lo, DWORD hi, OVERLAPPED *o), LockFileEx(h, f, z, lo, hi, o))
GC_WAITING(DWORD, WaitForSingleObject, (HANDLE h, DWORD ms), WaitForSingleObject(h, ms))
GC_WAITING(DWORD, SleepEx, (DWORD ms, BOOL a), SleepEx(ms, a))
#define select gc_select
#define WSAPoll gc_WSAPoll
#define ReadFile gc_ReadFile
#define LockFileEx gc_LockFileEx
#define WaitForSingleObject gc_WaitForSingleObject
#define Sleep(ms) ((void)gc_SleepEx(ms, FALSE))
#else
GC_WAITING(int, poll, (struct pollfd *p, nfds_t n, int ms), poll(p, n, ms))
GC_WAITING(int, flock, (int fd, int op), flock(fd, op))
GC_WAITING(pid_t, waitpid, (pid_t p, int *st, int o), waitpid(p, st, o))
GC_WAITING(int, nanosleep, (const struct timespec *t, struct timespec *rest), nanosleep(t, rest))
GC_WAITING(int, pthread_join, (pthread_t t, void **res), pthread_join(t, res))
#define poll gc_poll
#define flock(fd, op) gc_flock(fd, op)
#define waitpid gc_waitpid
#define nanosleep gc_nanosleep
#define pthread_join gc_pthread_join
#endif
/* Waits until standard input has a character or ends. */
static GC_WAITS void lumen_stdin_wait(void) {
    __builtin_unwind_init();
    gc_wait_begin();
    int c = fgetc(stdin);
    if (c != EOF) ungetc(c, stdin);
    gc_wait_end();
}
