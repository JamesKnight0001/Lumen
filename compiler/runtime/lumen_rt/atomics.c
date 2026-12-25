
// ───────────────────────── Atomics (boxed runtime fallback) ───────────────
#define LUMEN_ATOMIC_FENCE(symbol, order) \
    LumenVal symbol(void) { \
        __atomic_thread_fence(order); \
        return lumen_nil(); \
    }
LUMEN_ATOMIC_FENCE(lumen_atomic_fence, __ATOMIC_SEQ_CST)
LUMEN_ATOMIC_FENCE(lumen_atomic_fence_seq_cst, __ATOMIC_SEQ_CST)
LUMEN_ATOMIC_FENCE(lumen_atomic_fence_acquire, __ATOMIC_ACQUIRE)
LUMEN_ATOMIC_FENCE(lumen_atomic_fence_release, __ATOMIC_RELEASE)

#define LUMEN_ATOMIC_LOAD(symbol, name, type) \
    LumenVal symbol(LumenVal pv) { \
        type *p = (type *)lumen_mem_ptr(pv, name ": ptr must be an int"); \
        return lumen_from_int((int64_t)__atomic_load_n(p, __ATOMIC_SEQ_CST)); \
    }
#define LUMEN_ATOMIC_STORE(symbol, name, type) \
    LumenVal symbol(LumenVal pv, LumenVal vv) { \
        type *p = (type *)lumen_mem_ptr(pv, name ": ptr must be an int"); \
        type v = (type)lumen_require_int(vv, name ": val must be an int"); \
        __atomic_store_n(p, v, __ATOMIC_SEQ_CST); \
        return lumen_nil(); \
    }
/* `op` changes the number and gives the one that was there before. */
#define LUMEN_ATOMIC_CHANGE(symbol, name, type, op) \
    LumenVal symbol(LumenVal pv, LumenVal vv) { \
        type *p = (type *)lumen_mem_ptr(pv, name ": ptr must be an int"); \
        type v = (type)lumen_require_int(vv, name ": val must be an int"); \
        return lumen_from_int((int64_t)op(p, v, __ATOMIC_SEQ_CST)); \
    }
#define LUMEN_ATOMIC_CAS(symbol, name, type) \
    LumenVal symbol(LumenVal pv, LumenVal ev, LumenVal nv) { \
        type *p = (type *)lumen_mem_ptr(pv, name ": ptr must be an int"); \
        type e = (type)lumen_require_int(ev, name ": expected must be an int"); \
        type n = (type)lumen_require_int(nv, name ": new must be an int"); \
        return lumen_bool(__atomic_compare_exchange_n(p, &e, n, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)); \
    }

/* The names are written out so that a search finds them. */
LUMEN_ATOMIC_LOAD(lumen_atomic_load_u32, "atomic.load_u32", uint32_t)
LUMEN_ATOMIC_STORE(lumen_atomic_store_u32, "atomic.store_u32", uint32_t)
LUMEN_ATOMIC_CHANGE(lumen_atomic_add_u32, "atomic.add_u32", uint32_t, __atomic_fetch_add)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_add_u32, "atomic.fetch_add_u32", uint32_t, __atomic_fetch_add)
LUMEN_ATOMIC_CHANGE(lumen_atomic_sub_u32, "atomic.sub_u32", uint32_t, __atomic_fetch_sub)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_sub_u32, "atomic.fetch_sub_u32", uint32_t, __atomic_fetch_sub)
LUMEN_ATOMIC_CHANGE(lumen_atomic_xchg_u32, "atomic.xchg_u32", uint32_t, __atomic_exchange_n)
LUMEN_ATOMIC_CAS(lumen_atomic_cas_u32, "atomic.cas_u32", uint32_t)

LUMEN_ATOMIC_LOAD(lumen_atomic_load_u64, "atomic.load_u64", uint64_t)
LUMEN_ATOMIC_STORE(lumen_atomic_store_u64, "atomic.store_u64", uint64_t)
LUMEN_ATOMIC_CHANGE(lumen_atomic_add_u64, "atomic.add_u64", uint64_t, __atomic_fetch_add)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_add_u64, "atomic.fetch_add_u64", uint64_t, __atomic_fetch_add)
LUMEN_ATOMIC_CHANGE(lumen_atomic_sub_u64, "atomic.sub_u64", uint64_t, __atomic_fetch_sub)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_sub_u64, "atomic.fetch_sub_u64", uint64_t, __atomic_fetch_sub)
LUMEN_ATOMIC_CHANGE(lumen_atomic_xchg_u64, "atomic.xchg_u64", uint64_t, __atomic_exchange_n)
LUMEN_ATOMIC_CAS(lumen_atomic_cas_u64, "atomic.cas_u64", uint64_t)

LUMEN_ATOMIC_LOAD(lumen_atomic_load_i64, "atomic.load_i64", int64_t)
LUMEN_ATOMIC_STORE(lumen_atomic_store_i64, "atomic.store_i64", int64_t)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_add_i64, "atomic.fetch_add_i64", int64_t, __atomic_fetch_add)
LUMEN_ATOMIC_CHANGE(lumen_atomic_fetch_sub_i64, "atomic.fetch_sub_i64", int64_t, __atomic_fetch_sub)
LUMEN_ATOMIC_CAS(lumen_atomic_cas_i64, "atomic.cas_i64", int64_t)

// ───────────────────────── Multithreading (TLS + pool + sync) ──────────────
static int64_t lumen_hw_cpu_count(void) {
#ifdef _WIN32
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return si.dwNumberOfProcessors > 0 ? (int64_t)si.dwNumberOfProcessors : 1;
#else
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return n > 0 ? (int64_t)n : 1;
#endif
}

typedef struct {
    int is_closure;
    LumenVal fn_val;
    LumenVal arg_val;
    LumenVal result_val;
    int64_t (*raw_fn)(int64_t);
    int64_t raw_arg;
    int64_t raw_res;
    /* LUMEN_THREAD_RUNNING, then FINISHED (set by the thread) or DETACHED
       (set by thread.detach); whichever side moves second frees the record. */
    int state;
#ifdef _WIN32
    HANDLE handle;
#else
    pthread_t handle;
#endif
} LumenThread;
#define LUMEN_THREAD_RUNNING 0
#define LUMEN_THREAD_FINISHED 1
#define LUMEN_THREAD_DETACHED 2

static LumenLock gc_roots_lock = LUMEN_LOCK_INIT;
static LumenThread **gc_thread_roots = NULL;
static size_t gc_thread_roots_len = 0, gc_thread_roots_cap = 0;

static void gc_register_thread_root(LumenThread *t) {
    lumen_lock_acq(&gc_roots_lock);
    if (gc_thread_roots_len == gc_thread_roots_cap) {
        size_t cap = gc_thread_roots_cap ? gc_thread_roots_cap * 2 : 32;
        gc_thread_roots = (LumenThread **)xrealloc(gc_thread_roots, cap * sizeof(LumenThread *));
        gc_thread_roots_cap = cap;
    }
    gc_thread_roots[gc_thread_roots_len++] = t;
    lumen_lock_rel(&gc_roots_lock);
}

static void gc_unregister_thread_root(LumenThread *t) {
    lumen_lock_acq(&gc_roots_lock);
    for (size_t i = 0; i < gc_thread_roots_len; i++) {
        if (gc_thread_roots[i] == t) {
            gc_thread_roots[i] = gc_thread_roots[--gc_thread_roots_len];
            break;
        }
    }
    lumen_lock_rel(&gc_roots_lock);
}

#ifdef _WIN32
static unsigned __stdcall lumen_thread_trampoline(void *param) {
#else
static void *lumen_thread_trampoline(void *param) {
#endif
    volatile int stack_anchor = 0;
    lumen_tls_thread_init((void *)&stack_anchor);
    gc_own_stack = 1;
    gc_thread_begin();
    LumenThread *t = (LumenThread *)param;
    if (t->is_closure) {
        LumenFunc *fn = as_func(t->fn_val);
        LumenVal av[1] = { t->arg_val };
        int n = fn->arity > 0 ? 1 : 0;
        LumenVal res = call_closure(t->fn_val, av, n);
        gc_publish(res);
        __atomic_store_n(&t->result_val, res, __ATOMIC_RELEASE);
        t->raw_res = lumen_to_int(res);
    } else {
        t->raw_res = t->raw_fn(t->raw_arg);
        __atomic_store_n(&t->result_val, lumen_from_int(t->raw_res), __ATOMIC_RELEASE);
    }
    lumen_tls_thread_cleanup();
    int expected = LUMEN_THREAD_RUNNING;
    if (!__atomic_compare_exchange_n(&t->state, &expected, LUMEN_THREAD_FINISHED, 0,
                                     __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        /* Detached: nobody will join, so release the record here. The OS
           handle was already closed (Windows) or detached (pthreads). */
        if (t->is_closure) gc_unregister_thread_root(t);
        free(t);
    }
#ifdef _WIN32
    return 0;
#else
    return NULL;
#endif
}

int64_t lumen_raw_thread_spawn(void *fn_ptr, int64_t arg) {
    // No system puts code in the first 64 KiB: such a number is not a function.
    if ((uintptr_t)fn_ptr < 65536) lumen_die("thread.spawn: expected function or fn ptr");
    gc_threads_begin();
    LumenThread *t = (LumenThread *)calloc(1, sizeof(LumenThread));
    if (!t) lumen_die("thread.spawn: out of memory");
    t->is_closure = 0;
    t->raw_fn = (int64_t (*)(int64_t))fn_ptr;
    t->raw_arg = arg;
#ifdef _WIN32
    uintptr_t h = _beginthreadex(NULL, 0, lumen_thread_trampoline, t, 0, NULL);
    if (!h) { free(t); lumen_die("thread.spawn: failed to start thread"); }
    t->handle = (HANDLE)h;
#else
    if (pthread_create(&t->handle, NULL, lumen_thread_trampoline, t) != 0) {
        free(t); lumen_die("thread.spawn: pthread_create failed");
    }
#endif
    rt_handle_add(t, RT_THREAD);
    return (int64_t)(uintptr_t)t;
}

int64_t lumen_raw_thread_join(int64_t h) {
    if (!h) return 0;
    LumenThread *t = (LumenThread *)(uintptr_t)h;
#ifdef _WIN32
    WaitForSingleObject(t->handle, INFINITE);
    CloseHandle(t->handle);
#else
    pthread_join(t->handle, NULL);
#endif
    int64_t res = t->raw_res;
    rt_handle_remove(t, RT_THREAD);
    free(t);
    return res;
}

LumenVal lumen_thread_spawn(LumenVal fn_val, LumenVal arg_val) {
    if (lumen_is_ptr(fn_val) && obj_kind(fn_val) == OBJ_FUNC) {
        LumenThread *t = (LumenThread *)calloc(1, sizeof(LumenThread));
        if (!t) lumen_die("thread.spawn: out of memory");
        t->is_closure = 1;
        gc_threads_begin();
        gc_publish(fn_val);
        gc_publish(arg_val);
        t->fn_val = fn_val;
        t->arg_val = arg_val;
        gc_register_thread_root(t);
        rt_handle_add(t, RT_THREAD);
#ifdef _WIN32
        uintptr_t h = _beginthreadex(NULL, 0, lumen_thread_trampoline, t, 0, NULL);
        if (!h) { gc_unregister_thread_root(t); free(t); lumen_die("thread.spawn: failed to start thread"); }
        t->handle = (HANDLE)h;
#else
        if (pthread_create(&t->handle, NULL, lumen_thread_trampoline, t) != 0) {
            gc_unregister_thread_root(t); free(t); lumen_die("thread.spawn: pthread_create failed");
        }
#endif
        return lumen_from_int((int64_t)(uintptr_t)t);
    }
    void *fn_ptr = (void *)lumen_mem_addr(fn_val, "thread.spawn: expected function or fn ptr");
    int64_t raw_arg = is_int(arg_val) ? lumen_to_int(arg_val) : 0;
    return lumen_from_int(lumen_raw_thread_spawn(fn_ptr, raw_arg));
}

LumenVal lumen_thread_join(LumenVal hv) {
    int64_t h = (int64_t)(uintptr_t)rt_handle(hv, RT_THREAD, "thread.join");
    if (!h) return lumen_nil();
    LumenThread *t = (LumenThread *)(uintptr_t)h;
#ifdef _WIN32
    WaitForSingleObject(t->handle, INFINITE);
    CloseHandle(t->handle);
#else
    pthread_join(t->handle, NULL);
#endif
    LumenVal rv = t->is_closure ? __atomic_load_n(&t->result_val, __ATOMIC_ACQUIRE) : lumen_from_int(t->raw_res);
    gc_unregister_thread_root(t);
    rt_handle_remove(t, RT_THREAD);
    free(t);
    return rv;
}

/* thread.detach(h): the thread keeps running and frees its own record when it
   finishes, so a server that starts one thread per connection does not keep
   a handle per connection forever. The handle must not be joined after this. */
LumenVal lumen_thread_detach_handle(LumenVal hv) {
    int64_t h = (int64_t)(uintptr_t)rt_handle(hv, RT_THREAD, "thread.detach");
    if (!h) return lumen_nil();
    LumenThread *t = (LumenThread *)(uintptr_t)h;
    rt_handle_remove(t, RT_THREAD);
#ifdef _WIN32
    CloseHandle(t->handle);
#else
    pthread_detach(t->handle);
#endif
    int expected = LUMEN_THREAD_RUNNING;
    if (!__atomic_compare_exchange_n(&t->state, &expected, LUMEN_THREAD_DETACHED, 0,
                                     __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        /* Already finished: release the record now. */
        if (t->is_closure) gc_unregister_thread_root(t);
        free(t);
    }
    return lumen_nil();
}

LumenVal lumen_thread_cpu_count(void) { return lumen_from_int(lumen_hw_cpu_count()); }
LumenVal lumen_thread_current_id(void) {
    return lumen_from_int(lumen_raw_thread_current_id());
}
LumenVal lumen_thread_yield(void) {
#ifdef _WIN32
    SwitchToThread();
#else
    sched_yield();
#endif
    return lumen_nil();
}
LumenVal lumen_thread_sleep_ms(LumenVal msv) {
    int64_t ms = lumen_require_int(msv, "thread.sleep_ms: ms must be an int");
    lumen_raw_thread_sleep_ms(ms);
    return lumen_nil();
}
