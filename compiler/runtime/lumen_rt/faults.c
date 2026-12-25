
/* Memory faults in a compiled program (SYS-12). An access violation, SIGSEGV
   or SIGBUS would otherwise end the process with no message, a signal status
   and stdout's buffered output lost. The handler flushes stdout, prints the
   error with lumen_die's heading and location, and exits 1.
   Installed only for programs (lumen_gc_init), never for DLL exports, whose
   host owns the process. Freestanding builds do not link this runtime. */
static volatile sig_atomic_t lumen_faulting = 0;
static char lumen_fault_msg[5000];

static const char lumen_help_memory[] =
    "  = help: a pointer read or write went outside memory the program owns; "
    "check pointer indices, sizes and freed memory\n";
/* Prints the report without allocating, so the POSIX signal handler can use
   it. The source line comes after the heading and location are out: if the
   fault left the process too damaged to read a file, the second fault ends it
   and only the rest of the report is lost. */
static void lumen_fault_report(const char *what, const char *help) {
    const size_t cap = sizeof lumen_fault_msg;
    size_t n = lumen_fmt_str(lumen_fault_msg, cap, 0, LUMEN_ERR_HEADING);
    n = lumen_fmt_str(lumen_fault_msg, cap, n, what);
    n = lumen_fmt_str(lumen_fault_msg, cap, n, "\n");
    n = lumen_fmt_location(lumen_fault_msg, cap, n, lumen_line());
    lumen_err_put(lumen_fault_msg, n);
    lumen_print_source_line(lumen_line());
    lumen_err_put(help, strlen(help));
}

#ifdef _WIN32
static LONG WINAPI lumen_fault_filter(EXCEPTION_POINTERS *ep) {
    DWORD code = ep->ExceptionRecord->ExceptionCode;
    const char *what = "invalid memory access (segmentation fault)";
    const char *help = lumen_help_memory;
    if (code == EXCEPTION_STACK_OVERFLOW) {
        what = "stack overflow";
        help = "  = help: recursion too deep; check the recursive call's base case, or use a loop\n";
    } else if (code == EXCEPTION_ACCESS_VIOLATION || code == EXCEPTION_IN_PAGE_ERROR) {
        ULONG_PTR addr = ep->ExceptionRecord->NumberParameters >= 2
                             ? ep->ExceptionRecord->ExceptionInformation[1]
                             : (ULONG_PTR)-1;
        /* Windows never maps the first 64 KiB. */
        if (addr < 65536) {
            what = "null pointer dereference";
            help = "";
        }
    } else {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (lumen_faulting) TerminateProcess(GetCurrentProcess(), 1);
    lumen_faulting = 1;
    /* An unhandled-exception filter is not a signal handler: the CRT is
       usable, and SetThreadStackGuarantee left stack for it after an
       overflow. */
    fflush(stdout);
    lumen_fault_report(what, help);
    if (code != EXCEPTION_STACK_OVERFLOW) {
        void *frames[LUMEN_TRACE_FRAMES];
        int nframes = lumen_capture_frames(frames);
        lumen_print_stack_trace(frames, nframes);
    }
    fflush(stderr);
    TerminateProcess(GetCurrentProcess(), 1);
    return EXCEPTION_EXECUTE_HANDLER;
}

static void lumen_install_fault_handlers(void) {
    ULONG guarantee = 64 * 1024;
    SetThreadStackGuarantee(&guarantee);
    SetUnhandledExceptionFilter(lumen_fault_filter);
}
#elif defined(__wasm__)
/* A wasm host traps memory faults itself. */
static void lumen_install_fault_handlers(void) {}
#else
/* The alternate stack lets the handler run after a stack overflow. */
static char lumen_fault_stack[64 * 1024];

static void lumen_fault_signal(int sig, siginfo_t *info, void *uctx) {
    (void)uctx;
    if (lumen_faulting) _exit(1);
    lumen_faulting = 1;
    const char *what = sig == SIGBUS ? "invalid memory access (bus error)"
                                     : "invalid memory access (segmentation fault)";
    const char *help = lumen_help_memory;
    int has_addr = info != NULL;
#ifdef SI_KERNEL
    /* A non-canonical x86-64 address reports SI_KERNEL and si_addr 0. */
    if (info && info->si_code == SI_KERNEL) has_addr = 0;
#endif
    if (has_addr && (uintptr_t)info->si_addr < 4096) {
        what = "null pointer dereference";
        help = "";
    }
    /* fflush is not async-signal-safe, but this fault is synchronous and
       glibc/libSystem stdio locks are recursive per thread. A second fault
       inside it ends the process through the guard above. */
    fflush(stdout);
    lumen_fault_report(what, help);
    _exit(1);
}

static void lumen_install_fault_handlers(void) {
    stack_t ss;
    memset(&ss, 0, sizeof ss);
    ss.ss_sp = lumen_fault_stack;
    ss.ss_size = sizeof lumen_fault_stack;
    sigaltstack(&ss, NULL);
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = lumen_fault_signal;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);
}
#endif

// Set on a thread whose whole stack belongs to Lumen: the main thread of a
// program and threads that the runtime starts. Export calls on it are made by
// C code that Lumen called, so the frames below them hold live values.
static LUMEN_TLS int gc_own_stack = 0;

// Shared runtime initialization. `standalone` means the runtime owns the
// process (an .exe): it may put stdout in binary mode and register its exit
// reporter. A DLL must not mutate its host's stdout mode or install host-wide
// exit hooks, so it passes 0 and skips both.
static void lumen_runtime_init(void *stack_bottom, int standalone) {
    gc_own_stack = standalone;
    gc_stack_bottom = stack_bottom;
    gc_enabled = 1;
    if (standalone) {
        lumen_install_fault_handlers();
        lumen_owns_output = 1;
        atexit(output_flush_at_exit);
#ifdef _WIN32
        // Emit LF on both streams, not the CRT's text-mode CRLF, so compiled
        // output is byte-identical to `lumen run` and to every other platform
        // (P3-12).
        _setmode(_fileno(stdout), _O_BINARY);
        _setmode(_fileno(stderr), _O_BINARY);
#endif
    }
    const char *e = getenv("LUMEN_GC");
    const char *stats = getenv("LUMEN_GC_STATS");
    if (standalone && ((e && e[0] == '1') || (stats && stats[0] == '1')))
        atexit(lumen_gc_report);
    if (e && e[0] == '0') gc_enabled = 0; // LUMEN_GC=0 disables collection (diag)
    if (stats && stats[0] == '1') gc_stats_enabled = 1;
    const char *s = getenv("LUMEN_GC_STRESS");
    if (s) gc_stress = (size_t)strtoul(s, NULL, 10);
    count_begin();
    if (getenv("LUMEN_NO_ARENA")) arena_enabled = 0; // force all allocs to the heap (diag)
    if (!standalone) gc_threads_used = 1;   // the host may call from any thread
}

static void lumen_tls_thread_init(void *stack_anchor) {
    gc_stack_bottom = stack_anchor;
    gc_pause_depth = 0;
    lumen_try_stack = NULL;
    lumen_try_arena = NULL;
    lumen_try_cleanup = NULL;
    lumen_try_depth = 0;
    lumen_try_cap = 0;
    arena_depth = 0;
    count_begin();
    lumen_line_put(0);
    async_spawn_q = 0;
}

/* Gives back the tables of this thread. A later call makes new ones. */
static void lumen_tls_free_tables(void) {
    xfree(gc_objects);
    gc_objects = NULL;
    gc_count = 0;
    gc_cap = 0;
    free(gc_walk.cand);
    xfree(gc_walk.gray);
    memset(&gc_walk, 0, sizeof gc_walk);
    while (arena_head) {
        ArenaChunk *c = arena_head;
        arena_head = c->next;
        free(c->base);
        free(c);
    }
    xfree(arena_objs);
    arena_objs = NULL;
    arena_objs_len = 0;
    arena_objs_cap = 0;
    arena_depth = 0;
    free(lumen_try_stack);
    lumen_try_stack = NULL;
    free(lumen_try_arena);
    lumen_try_arena = NULL;
    free(lumen_try_cleanup);
    lumen_try_cleanup = NULL;
    free(lumen_try_scratch);
    lumen_try_scratch = NULL;
    lumen_try_depth = 0;
    lumen_try_cap = 0;
    free(lumen_scratch);
    lumen_scratch = NULL;
    lumen_scratch_n = 0;
    lumen_scratch_cap = 0;
    async_spawn_q = 0;
}

static void lumen_tls_thread_cleanup(void) {
    gc_thread_end();
    count_end();
    lumen_tls_free_tables();
    gc_stack_bottom = NULL;
}

void lumen_gc_init(void *stack_bottom) {
    lumen_runtime_init(stack_bottom, 1);
}

/* A thread of the host that keeps its tables between two export calls: the one
   that made the first call, and those that called lumen_thread_attach. */
static LUMEN_TLS int lumen_thread_attached = 0;

// Lazy DLL entry. Called by every generated export wrapper with that wrapper's
// frame address, which becomes the conservatively scanned stack bottom. Returns
// 1 exactly once, so the wrapper knows to run the program's top-level library
// initializer. Deliberately not DllMain: the loader lock is the wrong place for
// arbitrary initialization (Microsoft DLL best practices).
static int lumen_dll_initialized = 0;
int lumen_dll_begin(void *stack_bottom) {
    static LumenLock lock = LUMEN_LOCK_INIT;
    if (__atomic_load_n(&lumen_dll_initialized, __ATOMIC_ACQUIRE)) return 0;
    lumen_lock_acq(&lock);
    int first = !lumen_dll_initialized;
    if (first) {
        lumen_runtime_init(stack_bottom, 0);
        lumen_thread_attached = 1;
        __atomic_store_n(&lumen_dll_initialized, 1, __ATOMIC_RELEASE);
    }
    lumen_lock_rel(&lock);
    return first;
}

/* Every generated export wrapper brackets its work with these two calls.
   The outermost export frame on a thread of the host is the bottom of the
   stack that collections look through: keeping the first call's frame would
   leave a later call made from a shallower host frame unscanned, so the
   collector could free objects that call still uses. After the result has
   been converted to its C form, no Lumen value of the call is live. What
   other calls can reach is shared, so all other objects are freed then.
   Between two calls the runtime keeps no pointer to the thread, and no memory
   for it unless it is attached: the host may end it at any time. Nested exports (Lumen calls C, which calls
   another export) leave both steps to the outer call. Keying on the frame
   instead of a depth counter stays correct when an error unwinds an inner
   export with longjmp. */
static LUMEN_TLS void *lumen_export_outer = NULL;
static LUMEN_TLS void *lumen_export_saved_bottom = NULL;
int lumen_export_enter(void *frame) {
    int first = lumen_dll_begin(frame);
    if (!lumen_export_outer && !gc_own_stack) {
        lumen_export_outer = frame;
        lumen_export_saved_bottom = gc_stack_bottom;
        gc_stack_bottom = frame;
        gc_thread_begin();
    }
    return first;
}
void lumen_export_leave(void *frame) {
    if (frame != lumen_export_outer) return;
    gc_thread_end();
    if (!lumen_thread_attached) lumen_tls_free_tables();
    gc_stack_bottom = lumen_export_saved_bottom;
    lumen_export_outer = NULL;
}

int32_t lumen_thread_attach(void) {
    void *anchor = __builtin_frame_address(0);
    if (!anchor) {
        volatile char stack_probe = 0;
        anchor = (void *)&stack_probe;
    }
    if (!lumen_dll_initialized) {
        lumen_dll_begin(anchor);
    } else if (!gc_stack_bottom) {
        lumen_tls_thread_init(anchor);
    }
    lumen_thread_attached = 1;
    return 0;
}

void lumen_thread_detach(void) {
    if (gc_stack_bottom) {
        lumen_tls_thread_cleanup();
    }
    lumen_thread_attached = 0;
}

void lumen_release(LumenVal v);

void lumen_retain(LumenVal v) {
    // Tracing GC owns lifetime. A partial retain/release protocol cannot keep
    // values alive because the collector does not scan reference counts.
    (void)v;
}

void lumen_release(LumenVal v) {
    /*
     * Compiled backends are callers only through optional drop(). They do not
     * retain aliases, while every heap object remains registered with the GC.
     * Decrementing rc here can free a live alias and leave a stale registry
     * entry for the next sweep. Let tracing GC own reclamation until a complete
     * ownership protocol exists; this preserves drop's documented no-op safety.
     */
    (void)v;
}

/* Allocate a GC-registered string of n bytes with the bytes stored right
 * after the header, so one allocation (and one free) serves both (PERF-04).
 * The caller fills data[0..n) and data[n] = '\0'. gc_free() skips the
 * separate free for strings whose data is inline. */
static LumenStr *str_alloc(size_t n) {
    size_t bytes = lumen_size_add(sizeof(LumenStr),
                                  lumen_size_add(n, 1, "string too large"),
                                  "string too large");
    /* Not zeroed: every header field is set below and the caller writes all
       n + 1 bytes, so calloc's clearing was wasted work (PERF-07). */
    LumenStr *s = xalloc_uninit(bytes);
    gc_register(s);   // sets gc_mark to this heap's tag
    s->kind = OBJ_STR;
    s->rc = 1;
    s->hash = 0;
    s->len = n;
    s->data = (char *)(s + 1);
    return s;
}

LumenVal lumen_str_new_len(const char *p, size_t n) {
    LumenStr *s = str_alloc(n);
    if (n) memcpy(s->data, p, n);
    s->data[n] = '\0';
    return box_ptr(s);
}

/* A string literal, created once per literal site and shared by every later
 * evaluation (PERF-04). `slot` is a zero-initialised global the compiler
 * emits for each literal. The string is never registered with the GC:
 * the collector ignores it, so it is never swept and nothing frees it. This is
 * sound because no runtime operation mutates a string's bytes in place;
 * every string operation builds a new string. Threads that race on the
 * first use each build a copy; one publishes it with a compare-exchange and
 * the others free theirs and return the published one, so every evaluation
 * of a site sees the same string and no copy is lost. */
#ifndef LUMEN_LITERAL_MALLOC
#define LUMEN_LITERAL_MALLOC(n) malloc(n)
#define LUMEN_LITERAL_FREE(p) free(p)
#endif
LumenVal lumen_str_lit(const char *p, size_t n, LumenVal *slot) {
    LumenVal v = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    if (v) return v;
    /* Plain malloc: the string is immortal, so it stays out of the live
       allocation count that leak checks read (lumen_live_count). */
    LumenStr *s = LUMEN_LITERAL_MALLOC(sizeof(LumenStr) + n + 1);
    if (!s) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    s->kind = OBJ_STR;
    s->rc = 1;
    s->gc_mark = 0;
    s->hash = 0;
    s->len = n;
    s->data = (char *)(s + 1);
    if (n) memcpy(s->data, p, n);
    s->data[n] = '\0';
    v = box_ptr(s);
    LumenVal expected = 0;
    if (__atomic_compare_exchange_n(slot, &expected, v, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE))
        return v;
    LUMEN_LITERAL_FREE(s); /* another thread published first */
    return expected;
}

LumenVal lumen_str_new(const char *cstr) {
    /* C-string boundary (FFI/domain names/paths): embedded NUL truncates here
       by design; Lumen-internal strings use lumen_str_new_len instead. */
    return lumen_str_new_len(cstr, strlen(cstr));
}

LumenVal lumen_str_concat(LumenVal a, LumenVal b) {
    LumenStr *sa = unbox_ptr(a);
    LumenStr *sb = unbox_ptr(b);
    LumenStr *r = str_alloc(lumen_size_add(sa->len, sb->len, "string too large"));
    memcpy(r->data, sa->data, sa->len);
    memcpy(r->data + sa->len, sb->data, lumen_size_add(sb->len, 1, "string too large"));
    return box_ptr(r);
}
