
// Persistent fork-join worker pool
#define LUMEN_PAR_MAX 64
typedef struct {
    LumenLock mu;
    LumenCond cv_work;
    LumenCond cv_done;
    int initialized;
    int32_t num_threads;
    int32_t spawned_workers;
    uint64_t job_seq;
    int32_t remaining;
    int32_t active_threads;
    int64_t start;
    int64_t end;
    void (*fn)(int64_t, int64_t, void *);
    void *ctx;
    int32_t busy;
    /* The caller has a `try`: the error of the lowest part waits here until
       all parts are done, because they use the memory of the caller. Without
       a `try` an error ends the program at once. */
    int32_t catching;
    int32_t failed_part;     /* LUMEN_PAR_MAX: none */
    char err_msg[sizeof lumen_err_buf];
    LumenErrOrigin err_origin;
    int32_t err_has_value;
    LumenVal err_value;      /* what the part raised; a root of the collector */
} LumenParPool;

static LumenParPool lumen_par = {
    LUMEN_LOCK_INIT, LUMEN_COND_INIT, LUMEN_COND_INIT,
    0, 0, 0, 0, 0, 0, 0, 0, NULL, NULL, 0, 0, LUMEN_PAR_MAX, {0}, {0}, 0, 0
};

static void par_run_part(void (*fn)(int64_t, int64_t, void *), int64_t lo, int64_t hi, void *ctx,
                         int32_t part) {
    LumenJmp *guard = lumen_try_push_cleanup();
    if (lumen_setjmp(guard) != 0) {
        lumen_try_unwind_arena();
        int has_value = lumen_err_has_value;
        LumenVal value = has_value ? lumen_caught() : lumen_nil();
        gc_publish(value);
        lumen_lock_acq(&lumen_par.mu);
        if (part < lumen_par.failed_part) {
            lumen_par.err_has_value = has_value;
            lumen_par.err_value = value;
            lumen_par.failed_part = part;
            memcpy(lumen_par.err_msg, lumen_err_buf, sizeof lumen_par.err_msg);
            lumen_par.err_origin = lumen_err_origin;
        }
        lumen_lock_rel(&lumen_par.mu);
        return;
    }
    fn(lo, hi, ctx);
    lumen_try_pop();
}

#ifdef _WIN32
static unsigned __stdcall lumen_par_worker(void *param) {
#else
static void *lumen_par_worker(void *param) {
#endif
    int wid = (int)(intptr_t)param;
    volatile int stack_anchor = 0;
    lumen_tls_thread_init((void *)&stack_anchor);
    gc_own_stack = 1;
    gc_thread_begin();
    uint64_t seen = 0;
    for (;;) {
        lumen_lock_acq(&lumen_par.mu);
        while (lumen_par.job_seq == seen || wid >= lumen_par.active_threads) {
            if (lumen_par.job_seq > seen && wid >= lumen_par.active_threads) {
                seen = lumen_par.job_seq;
            }
            lumen_cond_wait_gc(&lumen_par.cv_work, &lumen_par.mu);
        }
        seen = lumen_par.job_seq;
        int64_t total = lumen_par.end - lumen_par.start;
        int32_t nthr = lumen_par.active_threads;
        int64_t lo = lumen_par.start + (total * wid) / nthr;
        int64_t hi = lumen_par.start + (total * (wid + 1)) / nthr;
        void (*fn)(int64_t, int64_t, void *) = lumen_par.fn;
        void *ctx = lumen_par.ctx;
        int32_t catching = lumen_par.catching;
        lumen_lock_rel(&lumen_par.mu);

        if (lo < hi && fn) {
            if (catching) par_run_part(fn, lo, hi, ctx, wid);
            else fn(lo, hi, ctx);
        }

        lumen_lock_acq(&lumen_par.mu);
        lumen_par.remaining--;
        if (lumen_par.remaining == 0) {
            lumen_cond_signal(&lumen_par.cv_done);
        }
        lumen_lock_rel(&lumen_par.mu);
    }
    lumen_tls_thread_cleanup();
#ifdef _WIN32
    return 0;
#else
    return NULL;
#endif
}

static void lumen_par_ensure_threads(int32_t want) {
    if (want < 1) want = 1;
    if (want > LUMEN_PAR_MAX) want = LUMEN_PAR_MAX;
    lumen_lock_acq(&lumen_par.mu);
    if (!lumen_par.initialized) {
        int64_t hw = lumen_hw_cpu_count();
        lumen_par.num_threads = (int32_t)(hw > LUMEN_PAR_MAX ? LUMEN_PAR_MAX : (hw < 1 ? 1 : hw));
        lumen_par.initialized = 1;
    }
    if (want > 0) {
        if (lumen_par.spawned_workers < lumen_par.num_threads - 1) {
            if (lumen_par.spawned_workers == 0) lumen_gc_add_global_root(&lumen_par.err_value);
            gc_threads_begin();
        }
        while (lumen_par.spawned_workers < lumen_par.num_threads - 1) {
            int wid = lumen_par.spawned_workers + 1;
#ifdef _WIN32
            uintptr_t h = _beginthreadex(NULL, 0, lumen_par_worker, (void *)(intptr_t)wid, 0, NULL);
            if (!h) break;
            CloseHandle((HANDLE)h);
#else
            pthread_t pt;
            if (pthread_create(&pt, NULL, lumen_par_worker, (void *)(intptr_t)wid) != 0) break;
            pthread_detach(pt);
#endif
            lumen_par.spawned_workers++;
        }
    }
    lumen_lock_rel(&lumen_par.mu);
}

void lumen_raw_parallel_for(int64_t start, int64_t end, void *fn_ptr, void *ctx_ptr) {
    if (!fn_ptr || end <= start) return;
    void (*fn)(int64_t, int64_t, void *) = (void (*)(int64_t, int64_t, void *))fn_ptr;
    lumen_par_ensure_threads(1);
    int64_t total = end - start;
    if (total == 1) { fn(start, end, ctx_ptr); return; }

    lumen_lock_acq(&lumen_par.mu);
    if (lumen_par.busy || lumen_par.num_threads <= 1) {
        lumen_lock_rel(&lumen_par.mu);
        fn(start, end, ctx_ptr);
        return;
    }
    int32_t nthr = lumen_par.num_threads;
    if (total < nthr) nthr = (int32_t)total;
    if (nthr > lumen_par.spawned_workers + 1) nthr = lumen_par.spawned_workers + 1;
    if (nthr <= 1) {
        lumen_lock_rel(&lumen_par.mu);
        fn(start, end, ctx_ptr);
        return;
    }
    lumen_par.busy = 1;
    lumen_par.start = start;
    lumen_par.end = end;
    lumen_par.fn = fn;
    lumen_par.ctx = ctx_ptr;
    lumen_par.active_threads = nthr;
    lumen_par.remaining = nthr - 1;
    int32_t catching = lumen_try_depth > 0;
    lumen_par.catching = catching;
    lumen_par.failed_part = LUMEN_PAR_MAX;
    lumen_par.job_seq++;
    lumen_cond_broadcast(&lumen_par.cv_work);
    lumen_lock_rel(&lumen_par.mu);

    int64_t c0_hi = start + total / nthr;
    if (catching) par_run_part(fn, start, c0_hi, ctx_ptr, 0);
    else fn(start, c0_hi, ctx_ptr);

    lumen_lock_acq(&lumen_par.mu);
    while (lumen_par.remaining > 0) {
        lumen_cond_wait_gc(&lumen_par.cv_done, &lumen_par.mu);
    }
    lumen_par.busy = 0;
    if (lumen_par.failed_part == LUMEN_PAR_MAX) {
        lumen_lock_rel(&lumen_par.mu);
        return;
    }
    /* The next job may start as soon as the lock is free. */
    char msg[sizeof lumen_par.err_msg];
    memcpy(msg, lumen_par.err_msg, sizeof msg);
    LumenErrOrigin origin = lumen_par.err_origin;
    int has_value = lumen_par.err_has_value;
    LumenVal value = lumen_par.err_value;
    lumen_par.err_value = lumen_nil();
    lumen_lock_rel(&lumen_par.mu);
    lumen_die_with(msg, &origin, has_value ? &value : NULL);
}

LumenVal lumen_parallel_num_threads(void) {
    lumen_par_ensure_threads(0);
    return lumen_from_int(lumen_par.num_threads);
}

LumenVal lumen_parallel_set_threads(LumenVal nv) {
    int64_t n = lumen_require_int(nv, "parallel.set_threads: count must be an int");
    if (n < 1) n = 1;
    if (n > LUMEN_PAR_MAX) n = LUMEN_PAR_MAX;
    lumen_lock_acq(&lumen_par.mu);
    lumen_par.num_threads = (int32_t)n;
    lumen_par.initialized = 1;
    lumen_lock_rel(&lumen_par.mu);
    lumen_par_ensure_threads((int32_t)n);
    return lumen_from_int(n);
}

typedef struct {
    LumenVal fn_val;
    LumenVal ctx_val;
} LumenParClosureArgs;

static void lumen_par_closure_trampoline(int64_t lo, int64_t hi, void *arg) {
    LumenParClosureArgs *ca = (LumenParClosureArgs *)arg;
    LumenFunc *fn = as_func(ca->fn_val);
    LumenVal av[3] = { lumen_from_int(lo), lumen_from_int(hi), ca->ctx_val };
    int n = fn->arity >= 3 ? 3 : 2;
    call_closure(ca->fn_val, av, n);
}

LumenVal lumen_parallel_for_range(LumenVal sv, LumenVal ev, LumenVal fnv, LumenVal ctxv) {
    int64_t s = lumen_require_int(sv, "parallel.for_range: start must be an int");
    int64_t e = lumen_require_int(ev, "parallel.for_range: end must be an int");
    if (lumen_is_ptr(fnv) && obj_kind(fnv) == OBJ_FUNC) {
        LumenParClosureArgs ca = { fnv, ctxv };
        lumen_par_ensure_threads(1);
        gc_publish(fnv);
        gc_publish(ctxv);
        lumen_raw_parallel_for(s, e, (void *)lumen_par_closure_trampoline, &ca);
        return lumen_nil();
    }
    void *fn_ptr = (void *)lumen_mem_addr(fnv, "parallel.for_range: the worker must be a function");
    /* No system puts code in the first 64 KiB or above 2^47: such a number is
       not a function. */
    if ((uintptr_t)fn_ptr < 65536 || (uintptr_t)fn_ptr >> 47) lumen_die("parallel.for_range: the worker must be a function");
    void *ctx_ptr = is_int(ctxv) ? (void *)(uintptr_t)lumen_to_int(ctxv) : NULL;
    lumen_raw_parallel_for(s, e, fn_ptr, ctx_ptr);
    return lumen_nil();
}

// Synchronization primitives
typedef struct { LumenLock lk; } LumenSyncMutex;
LumenVal lumen_sync_mutex_new(void) {
    LumenSyncMutex *m = (LumenSyncMutex *)malloc(sizeof(LumenSyncMutex));
    if (!m) lumen_die("sync.mutex_new: out of memory");
    lumen_lock_init(&m->lk);
    rt_handle_add(m, RT_MUTEX);
    return lumen_from_int((int64_t)(uintptr_t)m);
}
LumenVal lumen_sync_mutex_lock(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)rt_handle(mv, RT_MUTEX, "sync.mutex_lock");
    if (m) lumen_lock_wait(&m->lk);
    return lumen_nil();
}
LumenVal lumen_sync_mutex_unlock(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)rt_handle(mv, RT_MUTEX, "sync.mutex_unlock");
    if (m) lumen_lock_rel(&m->lk);
    return lumen_nil();
}
LumenVal lumen_sync_mutex_free(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)rt_handle(mv, RT_MUTEX, "sync.mutex_free");
#ifndef _WIN32
    if (m) pthread_mutex_destroy(&m->lk);
#endif
    if (m) rt_handle_remove(m, RT_MUTEX);
    free(m);
    return lumen_nil();
}

typedef struct { volatile int state; } LumenSpinlock;
LumenVal lumen_sync_spinlock_new(void) {
    LumenSpinlock *s = (LumenSpinlock *)calloc(1, sizeof(LumenSpinlock));
    if (!s) lumen_die("sync.spinlock_new: out of memory");
    rt_handle_add(s, RT_SPINLOCK);
    return lumen_from_int((int64_t)(uintptr_t)s);
}
LumenVal lumen_sync_spinlock_lock(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)rt_handle(sv, RT_SPINLOCK, "sync.spinlock_lock");
    if (!s) return lumen_nil();
    while (__atomic_exchange_n(&s->state, 1, __ATOMIC_ACQUIRE) != 0) {
        while (__atomic_load_n(&s->state, __ATOMIC_RELAXED) != 0) {
#if defined(__x86_64__) || defined(_M_X64)
            __asm__ volatile("pause" ::: "memory");
#elif defined(__aarch64__) || defined(_M_ARM64)
            __asm__ volatile("yield" ::: "memory");
#endif
        }
    }
    return lumen_nil();
}
LumenVal lumen_sync_spinlock_unlock(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)rt_handle(sv, RT_SPINLOCK, "sync.spinlock_unlock");
    if (s) __atomic_store_n(&s->state, 0, __ATOMIC_RELEASE);
    return lumen_nil();
}
LumenVal lumen_sync_spinlock_free(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)rt_handle(sv, RT_SPINLOCK, "sync.spinlock_free");
    if (s) rt_handle_remove(s, RT_SPINLOCK);
    free(s);
    return lumen_nil();
}

typedef struct {
    LumenLock mu;
    LumenCond cv;
    int64_t count;
    int64_t waiting;
    uint64_t gen;
} LumenBarrier;
LumenVal lumen_sync_barrier_new(LumenVal cv) {
    int64_t c = lumen_require_int(cv, "sync.barrier_new: count must be an int");
    if (c < 1) c = 1;
    LumenBarrier *b = (LumenBarrier *)calloc(1, sizeof(LumenBarrier));
    if (!b) lumen_die("sync.barrier_new: out of memory");
    lumen_lock_init(&b->mu);
    lumen_cond_init(&b->cv);
    b->count = c;
    rt_handle_add(b, RT_BARRIER);
    return lumen_from_int((int64_t)(uintptr_t)b);
}
LumenVal lumen_sync_barrier_wait(LumenVal bv) {
    LumenBarrier *b = (LumenBarrier *)rt_handle(bv, RT_BARRIER, "sync.barrier_wait");
    if (!b) return lumen_nil();
    lumen_lock_acq(&b->mu);
    uint64_t g = b->gen;
    b->waiting++;
    if (b->waiting >= b->count) {
        b->waiting = 0;
        b->gen++;
        lumen_cond_broadcast(&b->cv);
    } else {
        while (b->gen == g) lumen_cond_wait_gc(&b->cv, &b->mu);
    }
    lumen_lock_rel(&b->mu);
    return lumen_nil();
}
LumenVal lumen_sync_barrier_free(LumenVal bv) {
    LumenBarrier *b = (LumenBarrier *)rt_handle(bv, RT_BARRIER, "sync.barrier_free");
#ifndef _WIN32
    if (b) { pthread_cond_destroy(&b->cv); pthread_mutex_destroy(&b->mu); }
#endif
    if (b) rt_handle_remove(b, RT_BARRIER);
    free(b);
    return lumen_nil();
}

typedef struct {
    LumenLock mu;
    LumenCond cv_ne;
    LumenCond cv_nf;
    LumenVal *buf;
    size_t cap;
    size_t head;
    size_t tail;
    size_t len;
    int closed;
} LumenChannel;

static LumenChannel **gc_chan_roots = NULL;
static size_t gc_chan_roots_len = 0, gc_chan_roots_cap = 0;

static void gc_register_channel_root(LumenChannel *ch) {
    lumen_lock_acq(&gc_roots_lock);
    if (gc_chan_roots_len == gc_chan_roots_cap) {
        size_t cap = gc_chan_roots_cap ? gc_chan_roots_cap * 2 : 32;
        gc_chan_roots = (LumenChannel **)xrealloc(gc_chan_roots, cap * sizeof(LumenChannel *));
        gc_chan_roots_cap = cap;
    }
    gc_chan_roots[gc_chan_roots_len++] = ch;
    lumen_lock_rel(&gc_roots_lock);
}

static void gc_unregister_channel_root(LumenChannel *ch) {
    lumen_lock_acq(&gc_roots_lock);
    for (size_t i = 0; i < gc_chan_roots_len; i++) {
        if (gc_chan_roots[i] == ch) {
            gc_chan_roots[i] = gc_chan_roots[--gc_chan_roots_len];
            break;
        }
    }
    lumen_lock_rel(&gc_roots_lock);
}

static void gc_mark_thread_and_channel_roots(GcWalk *w) {
    for (size_t i = 0; i < gc_thread_roots_len; i++) {
        LumenThread *t = gc_thread_roots[i];
        gc_mark_child(w, t->fn_val);
        gc_mark_child(w, t->arg_val);
        gc_mark_child(w, t->result_val);
    }
    for (size_t i = 0; i < gc_chan_roots_len; i++) {
        LumenChannel *ch = gc_chan_roots[i];
        for (size_t j = 0; j < ch->len; j++) gc_mark_child(w, ch->buf[(ch->head + j) % ch->cap]);
    }
}

LumenVal lumen_sync_channel_new(LumenVal capv) {
    int64_t c = lumen_require_int(capv, "sync.channel_new: cap must be an int");
    if (c < 1) c = 1;
    if (c > 1 << 24) lumen_die("sync.channel_new: the capacity must be at most 16777216");
    LumenChannel *ch = (LumenChannel *)calloc(1, sizeof(LumenChannel));
    if (!ch) lumen_die("sync.channel_new: out of memory");
    ch->buf = (LumenVal *)malloc((size_t)c * sizeof(LumenVal));
    if (!ch->buf) { free(ch); lumen_die("sync.channel_new: out of memory"); }
    lumen_lock_init(&ch->mu);
    lumen_cond_init(&ch->cv_ne);
    lumen_cond_init(&ch->cv_nf);
    ch->cap = (size_t)c;
    gc_register_channel_root(ch);
    rt_handle_add(ch, RT_CHANNEL);
    return lumen_from_int((int64_t)(uintptr_t)ch);
}
LumenVal lumen_sync_channel_send(LumenVal chv, LumenVal v) {
    LumenChannel *ch = (LumenChannel *)rt_handle(chv, RT_CHANNEL, "sync.channel_send");
    if (!ch) return lumen_bool(0);
    gc_publish(v);
    lumen_lock_acq(&ch->mu);
    while (ch->len == ch->cap && !ch->closed) lumen_cond_wait_gc(&ch->cv_nf, &ch->mu);
    if (ch->closed) { lumen_lock_rel(&ch->mu); return lumen_bool(0); }
    ch->buf[ch->tail] = v;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->len++;
    lumen_cond_signal(&ch->cv_ne);
    lumen_lock_rel(&ch->mu);
    return lumen_bool(1);
}
LumenVal lumen_sync_channel_recv(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)rt_handle(chv, RT_CHANNEL, "sync.channel_recv");
    if (!ch) return lumen_nil();
    lumen_lock_acq(&ch->mu);
    while (ch->len == 0 && !ch->closed) lumen_cond_wait_gc(&ch->cv_ne, &ch->mu);
    if (ch->len == 0 && ch->closed) { lumen_lock_rel(&ch->mu); return lumen_nil(); }
    LumenVal v = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len--;
    lumen_cond_signal(&ch->cv_nf);
    lumen_lock_rel(&ch->mu);
    return v;
}
LumenVal lumen_sync_channel_try_recv(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)rt_handle(chv, RT_CHANNEL, "sync.channel_try_recv");
    if (!ch) return lumen_nil();
    lumen_lock_acq(&ch->mu);
    if (ch->len == 0) { lumen_lock_rel(&ch->mu); return lumen_nil(); }
    LumenVal v = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len--;
    lumen_cond_signal(&ch->cv_nf);
    lumen_lock_rel(&ch->mu);
    return v;
}
LumenVal lumen_sync_channel_close(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)rt_handle(chv, RT_CHANNEL, "sync.channel_close");
    if (!ch) return lumen_nil();
    lumen_lock_acq(&ch->mu);
    ch->closed = 1;
    lumen_cond_broadcast(&ch->cv_ne);
    lumen_cond_broadcast(&ch->cv_nf);
    lumen_lock_rel(&ch->mu);
    return lumen_nil();
}
LumenVal lumen_sync_channel_free(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)rt_handle(chv, RT_CHANNEL, "sync.channel_free");
    if (ch) {
        rt_handle_remove(ch, RT_CHANNEL);
        gc_unregister_channel_root(ch);
#ifndef _WIN32
        pthread_cond_destroy(&ch->cv_ne);
        pthread_cond_destroy(&ch->cv_nf);
        pthread_mutex_destroy(&ch->mu);
#endif
        free(ch->buf); free(ch);
    }
    return lumen_nil();
}

void *lumen_raw_sync_mutex_new(void) {
    LumenSyncMutex *m = (LumenSyncMutex *)rt_alloc(sizeof(LumenSyncMutex));
    if (m) { lumen_lock_init(&m->lk); rt_handle_add(m, RT_MUTEX); }
    return m;
}
void lumen_raw_sync_mutex_lock(void *mv) {
    if (mv) lumen_lock_acq(&((LumenSyncMutex *)mv)->lk);
}
void lumen_raw_sync_mutex_unlock(void *mv) {
    if (mv) lumen_lock_rel(&((LumenSyncMutex *)mv)->lk);
}
void lumen_raw_sync_mutex_free(void *mv) {
#ifndef _WIN32
    if (mv) pthread_mutex_destroy(&((LumenSyncMutex *)mv)->lk);
#endif
    if (mv) rt_handle_remove(mv, RT_MUTEX);
    free(mv);
}
void *lumen_raw_sync_spinlock_new(void) {
    void *s = calloc(1, sizeof(LumenSpinlock));
    if (s) rt_handle_add(s, RT_SPINLOCK);
    return s;
}
void lumen_raw_sync_spinlock_lock(void *sv) {
    LumenSpinlock *s = (LumenSpinlock *)sv;
    if (!s) return;
    while (__atomic_exchange_n(&s->state, 1, __ATOMIC_ACQUIRE) != 0) {
        while (__atomic_load_n(&s->state, __ATOMIC_RELAXED) != 0) {
#if defined(__x86_64__) || defined(_M_X64)
            __asm__ volatile("pause" ::: "memory");
#elif defined(__aarch64__) || defined(_M_ARM64)
            __asm__ volatile("yield" ::: "memory");
#endif
        }
    }
}
void lumen_raw_sync_spinlock_unlock(void *sv) {
    if (sv) __atomic_store_n(&((LumenSpinlock *)sv)->state, 0, __ATOMIC_RELEASE);
}
void lumen_raw_sync_spinlock_free(void *sv) {
    if (sv) rt_handle_remove(sv, RT_SPINLOCK);
    free(sv);
}
void *lumen_raw_sync_barrier_new(int64_t count) {
    int64_t c = count < 1 ? 1 : count;
    LumenBarrier *b = (LumenBarrier *)calloc(1, sizeof(LumenBarrier));
    if (!b) return NULL;
    lumen_lock_init(&b->mu);
    lumen_cond_init(&b->cv);
    b->count = c;
    rt_handle_add(b, RT_BARRIER);
    return b;
}
void lumen_raw_sync_barrier_wait(void *bv) {
    LumenBarrier *b = (LumenBarrier *)bv;
    if (!b) return;
    lumen_lock_acq(&b->mu);
    uint64_t g = b->gen;
    b->waiting++;
    if (b->waiting >= b->count) {
        b->waiting = 0;
        b->gen++;
        lumen_cond_broadcast(&b->cv);
    } else {
        while (b->gen == g) lumen_cond_wait_gc(&b->cv, &b->mu);
    }
    lumen_lock_rel(&b->mu);
}
void lumen_raw_sync_barrier_free(void *bv) {
    if (bv) rt_handle_remove(bv, RT_BARRIER);
    free(bv);
}
