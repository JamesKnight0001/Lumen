
/* Where an error was raised. */
typedef struct {
    uint32_t line;
    int nframes;
    void *frames[LUMEN_TRACE_FRAMES];
} LumenErrOrigin;
/* The line of the last error that a `try` caught. */
static LUMEN_TLS uint32_t lumen_caught_line;
/* Origin of the error in lumen_err_buf, when a cleanup try caught it. */
static LUMEN_TLS LumenErrOrigin lumen_err_origin;
/* Errors whose cleanup is running, newest overwriting oldest. The caught
   value finds the entry; of entries with the same value, the newest is meant. An error pushed out by cleanups nested
   deeper than this reports the cleanup's line instead of its own. */
#define LUMEN_CLEANUP_ERRORS 8
static LUMEN_TLS struct {
    LumenVal msg;
    LumenErrOrigin origin;
} lumen_cleanup_errors[LUMEN_CLEANUP_ERRORS];
static LUMEN_TLS unsigned lumen_cleanup_next;

/* The value of the `raise` whose message is in lumen_err_buf, for the `catch`.
   Nothing is allocated before that takes it. An error of the runtime has none. */
static LUMEN_TLS LumenVal lumen_err_value;
static LUMEN_TLS int lumen_err_has_value;

/* What `catch e` binds: the raised value, or the message. */
LumenVal lumen_caught(void) {
    if (!lumen_err_has_value) return lumen_str_new(lumen_err_buf);
    LumenVal v = lumen_err_value;
    lumen_err_has_value = 0;
    lumen_err_value = 0;
    return v;
}

/* lumen_caught for the catch of a `defer` or `errdefer`. */
LumenVal lumen_caught_cleanup(void) {
    LumenVal msg = lumen_caught();
    unsigned i = lumen_cleanup_next++ % LUMEN_CLEANUP_ERRORS;
    lumen_cleanup_errors[i].msg = msg;
    lumen_cleanup_errors[i].origin = lumen_err_origin;
    return msg;
}

/* The program's source files. A line number carries the file id in the bits
   above LUMEN_LINE_BITS (the compiler's srcmap); id 0 is the entry file.
   columns[line - 1] is where the line's statement starts, 0 if unknown. The
   hash is srcmap::text_hash of the source text. The generated `main`
   registers the table (srcmap::native_table); it is read only when an error
   is reported. */
#define LUMEN_LINE_BITS 20
typedef struct {
    const char *path;
    const uint8_t *columns;
    uint32_t nlines;
    uint32_t hash;
} LumenSrcFile;
static const LumenSrcFile *lumen_src_files;
static uint32_t lumen_src_nfiles;
void lumen_set_src_files(const LumenSrcFile *files, int32_t n) {
    lumen_src_files = files;
    lumen_src_nfiles = n > 0 ? (uint32_t)n : 0;
}
/* How to fix common errors: a copy of HINTS in the compiler's hints.rs, whose
   test compares the two. With prefix set, the message goes on after text. */
static const struct {
    const char *text;
    int prefix;
    const char *help;
} lumen_hints[] = {
    {"index out of range: -", 1, "an index does not count from the end; the last item is xs[len(xs) - 1]"},
    {"index out of range: ", 1, "valid indexes run from 0 to len(xs) - 1; compare the index with len(xs) first"},
    {"key not found: ", 1, "m.get(key, default) returns the default for a missing key; m.has(key) tests for one"},
    {"division by zero", 0, "check that the divisor is not 0 before dividing"},
};

/* Bounded text building without stdio or allocation, so a signal handler can
   use it (SYS-12). Each call appends at n, truncates at cap and returns the
   new length; the text stays NUL-terminated. */
static size_t lumen_fmt_str(char *buf, size_t cap, size_t n, const char *s) {
    while (*s && n + 1 < cap) buf[n++] = *s++;
    buf[n] = '\0';
    return n;
}
static size_t lumen_fmt_u32(char *buf, size_t cap, size_t n, uint32_t v) {
    char d[11];
    int k = (int)sizeof d - 1;
    d[k] = '\0';
    do {
        d[--k] = (char)('0' + v % 10);
        v /= 10;
    } while (v);
    return lumen_fmt_str(buf, cap, n, d + k);
}

/* The heading `lumen run` prints (print_runtime in main.rs), and the location
   line under it. A library has no file table, so its errors give the line
   alone. line 0 means unknown and adds nothing. */
#define LUMEN_ERR_HEADING "runtime error[E0006]: "
static size_t lumen_fmt_location(char *buf, size_t cap, size_t n, uint32_t line) {
    buf[n] = '\0';
    if (!line) return n;
    uint32_t id = line >> LUMEN_LINE_BITS;
    if (id >= lumen_src_nfiles) {
        n = lumen_fmt_str(buf, cap, n, "  --> line ");
        n = lumen_fmt_u32(buf, cap, n, line);
        return lumen_fmt_str(buf, cap, n, "\n");
    }
    const LumenSrcFile *f = &lumen_src_files[id];
    line &= (1u << LUMEN_LINE_BITS) - 1;
    unsigned column = line && line <= f->nlines ? f->columns[line - 1] : 0;
    n = lumen_fmt_str(buf, cap, n, "  --> ");
    n = lumen_fmt_str(buf, cap, n, f->path);
    n = lumen_fmt_str(buf, cap, n, ":");
    n = lumen_fmt_u32(buf, cap, n, line);
    if (column) {
        n = lumen_fmt_str(buf, cap, n, ":");
        n = lumen_fmt_u32(buf, cap, n, column);
    }
    return lumen_fmt_str(buf, cap, n, "\n");
}

static void lumen_err_put(const char *p, size_t n) {
#if defined(_WIN32) || defined(__wasm__)
    fwrite(p, 1, n, stderr);
#else
    while (n) {
        ssize_t w = write(2, p, n);
        if (w <= 0) break;
        p += w;
        n -= (size_t)w;
    }
#endif
}

/* The source line of an error (LANG-25, decision 0015). The executable holds
   no source text: the line is read from the file at the recorded path, and
   shown only when the whole file still has the text it was built from.
   The memory-fault handlers use this too, so nothing here allocates or uses
   stdio on POSIX, where open, fstat, lseek, read, close and write are
   async-signal-safe, and the buffers fit the handlers' small stacks. On
   Windows the path conversion allocates; see lumen_fault_report. */
#define LUMEN_SRC_MAX_BYTES (16 * 1024 * 1024)
#ifdef _WIN32
typedef HANDLE LumenSrcHandle;
#else
typedef int LumenSrcHandle;
#endif

/* Opens a regular file of at most LUMEN_SRC_MAX_BYTES. A directory, pipe or
   device is refused, and opening one does not block. */
static int lumen_src_open(const char *path, LumenSrcHandle *out) {
#ifdef _WIN32
    LARGE_INTEGER size;
    HANDLE h = lumen_win_create_file(path, GENERIC_READ,
                                     FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                     OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    *out = h;
    if (GetFileType(h) == FILE_TYPE_DISK && GetFileSizeEx(h, &size) &&
        size.QuadPart <= LUMEN_SRC_MAX_BYTES) return 1;
    CloseHandle(h);
#else
    struct stat st;
    int fd = open(path, O_RDONLY | O_NONBLOCK);
    if (fd < 0) return 0;
    *out = fd;
    if (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size <= LUMEN_SRC_MAX_BYTES) return 1;
    close(fd);
#endif
    return 0;
}
static void lumen_src_close(LumenSrcHandle h) {
#ifdef _WIN32
    CloseHandle(h);
#else
    close(h);
#endif
}
static int lumen_src_rewind(LumenSrcHandle h) {
#ifdef _WIN32
    LARGE_INTEGER start = {0};
    return SetFilePointerEx(h, start, NULL, FILE_BEGIN) != 0;
#else
    return lseek(h, 0, SEEK_SET) == 0;
#endif
}
/* Bytes read, 0 at the end of the file, -1 on failure. */
static int lumen_src_read(LumenSrcHandle h, uint8_t *buf, int cap) {
#ifdef _WIN32
    DWORD got = 0;
    return ReadFile(h, buf, (DWORD)cap, &got, NULL) ? (int)got : -1;
#else
    return (int)read(h, buf, (size_t)cap);
#endif
}

typedef struct {
    uint32_t hash, line, want;
    size_t indent; /* blanks before the text of line `want` */
    int cr, in_text, print;
    size_t n;
    char out[256];
} LumenSrcScan;
static void lumen_src_char(LumenSrcScan *s, uint8_t c) {
    s->hash = (s->hash ^ c) * 16777619u;
    if (c == '\n' || c == '\r') { s->line++; return; } /* a CR alone ends a line too */
    if (s->line != s->want) return;
    if (c != ' ' && c != '\t') s->in_text = 1;
    if (!s->in_text) s->indent++;
    if (!s->print) return;
    s->out[s->n++] = (char)c;
    if (s->n == sizeof s->out) { lumen_err_put(s->out, s->n); s->n = 0; }
}
/* Reads the whole file: finds the hash and indent, or prints line `want`.
   CRLF counts as LF, so a checkout with other line endings still matches. */
static int lumen_src_scan(LumenSrcHandle h, LumenSrcScan *s, uint32_t want, int print) {
    uint8_t buf[2048];
    int got, total = 0;
    memset(s, 0, sizeof *s);
    s->hash = 2166136261u;
    s->line = 1;
    s->want = want;
    s->print = print;
    while ((got = lumen_src_read(h, buf, (int)sizeof buf)) > 0) {
        if ((total += got) > LUMEN_SRC_MAX_BYTES) return 0; /* it is growing */
        for (int i = 0; i < got; i++) {
            if (s->cr && buf[i] != '\n') lumen_src_char(s, '\r');
            s->cr = buf[i] == '\r';
            if (!s->cr) lumen_src_char(s, buf[i]);
        }
    }
    if (s->cr) lumen_src_char(s, '\r');
    if (s->n) lumen_err_put(s->out, s->n);
    return got == 0;
}

/* Prints the source line and a caret under its statement, as
   print_runtime_location in main.rs does: the caret is indented by one space
   for each byte before the statement, a tab included. */
static void lumen_print_source_line(uint32_t line) {
    uint32_t id = line >> LUMEN_LINE_BITS;
    line &= (1u << LUMEN_LINE_BITS) - 1;
    if (id >= lumen_src_nfiles) return;
    const LumenSrcFile *f = &lumen_src_files[id];
    LumenSrcHandle h;
    if (!line || line > f->nlines || !lumen_src_open(f->path, &h)) return;
    LumenSrcScan s;
    if (lumen_src_scan(h, &s, line, 0) && s.hash == f->hash && lumen_src_rewind(h)) {
        /* A column above 255 is not in the table. */
        size_t indent = f->columns[line - 1] ? f->columns[line - 1] - 1u : s.indent;
        char head[32], number[12];
        size_t n = lumen_fmt_str(head, sizeof head, 0, "  ");
        for (size_t i = lumen_fmt_u32(number, sizeof number, 0, line); i < 4; i++)
            n = lumen_fmt_str(head, sizeof head, n, " ");
        n = lumen_fmt_str(head, sizeof head, n, number);
        n = lumen_fmt_str(head, sizeof head, n, " | ");
        lumen_err_put(head, n);
        lumen_src_scan(h, &s, line, 1);
        lumen_err_put("\n       | ", 10);
        while (indent--) lumen_err_put(" ", 1);
        lumen_err_put("^\n", 2);
    }
    lumen_src_close(h);
}

static void lumen_print_err_line(const char *msg, uint32_t line) {
    char where[4200];
    lumen_fmt_location(where, sizeof where, 0, line);
    fprintf(stderr, LUMEN_ERR_HEADING "%s\n%s", msg, where);
    lumen_print_source_line(line);
    for (size_t i = 0; i < sizeof lumen_hints / sizeof *lumen_hints; i++) {
        size_t n = strlen(lumen_hints[i].text) + (lumen_hints[i].prefix ? 0 : 1);
        if (strncmp(msg, lumen_hints[i].text, n) != 0) continue;
        fprintf(stderr, "  = help: %s\n", lumen_hints[i].help);
        break;
    }
}

static void lumen_receivers_unwind_to(int64_t depth);

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn, noinline))
#endif
static void lumen_die_with(const char *msg, const LumenErrOrigin *origin, const LumenVal *value) {
    // value is that of a `raise`, or NULL. origin is where an error raised again after a cleanup came from; NULL
    // for a new error, which comes from here.
    // If we are inside a try, stash the message and longjmp back to the nearest
    // catch instead of aborting. With no active try this is a fatal error: print
    // the message (with source line if known) and exit.
    if (lumen_try_depth > 0) {

        snprintf(lumen_err_buf, sizeof(lumen_err_buf), "%s", msg);
        lumen_err_has_value = value != NULL;
        if (value) lumen_err_value = *value;
        lumen_try_depth--;
        lumen_caught_line = origin ? origin->line : lumen_line();
        if (lumen_try_cleanup[lumen_try_depth]) {
            if (origin) {
                lumen_err_origin = *origin;
            } else {
                lumen_err_origin.line = lumen_line();
                lumen_err_origin.nframes = lumen_capture_frames(lumen_err_origin.frames);
            }
        }
        lumen_receivers_unwind_to(lumen_try_depth + 1);
        lumen_longjmp(&lumen_try_stack[lumen_try_depth], 1);
    }
    // Output printed before the fault comes first even when stdout is a pipe
    // (fully buffered) and stderr is not, as on the interpreter and VM.
    output_flush(stdout);
    LumenErrOrigin here;
    if (!origin) {
        here.line = lumen_line();
        here.nframes = lumen_capture_frames(here.frames);
        origin = &here;
    }
    lumen_print_err_line(msg, origin->line);
    lumen_print_stack_trace((void **)origin->frames, origin->nframes);
    output_check(stderr);
    exit(1);
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn))
#endif
static void lumen_die_from(const char *msg, const LumenErrOrigin *origin) {
    lumen_die_with(msg, origin, NULL);
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn, noinline))
#endif
static void lumen_die(const char *msg) {
    lumen_die_from(msg, NULL);
}

LumenVal lumen_to_str(LumenVal v);

/* `raise v`. The message is the string form of the value. */
LumenVal lumen_raise(LumenVal v) {
    lumen_die_with(lumen_cstr(lumen_to_str(v)), NULL, &v);
    return lumen_nil();
}

/* Raise the error a cleanup caught again, as it was first raised. */
LumenVal lumen_reraise(LumenVal v) {
    const LumenErrOrigin *origin = NULL;
    for (unsigned k = 1; k <= LUMEN_CLEANUP_ERRORS && !origin; k++) {
        unsigned i = (lumen_cleanup_next - k) % LUMEN_CLEANUP_ERRORS;
        if (lumen_cleanup_errors[i].msg == v) origin = &lumen_cleanup_errors[i].origin;
    }
    lumen_die_with(lumen_cstr(lumen_to_str(v)), origin, &v);
    return lumen_nil();
}

static size_t lumen_size_add(size_t a, size_t b, const char *what) {
    if (b > SIZE_MAX - a) lumen_die(what);
    return a + b;
}

/* Length-aware byte-substring search over a Lumen string (LB-09). Returns the
   offset of the first occurrence at or after `from`, or (size_t)-1 if absent.
   Callers handle the empty-needle case themselves (Python semantics). */
static size_t sfind(const char *h, size_t hn, size_t from, const char *n, size_t nn) {
    if (nn == 0 || nn > hn || from > hn - nn) return (size_t)-1;
    /* memchr jumps to each candidate first byte (vectorized in libc), so a
       one-byte separator, the common split/find case, never runs memcmp
       (PERF-07). */
    const char *last = h + (hn - nn);
    const char *p = h + from;
    while (p <= last) {
        p = (const char *)memchr(p, (unsigned char)n[0], (size_t)(last - p) + 1);
        if (!p) return (size_t)-1;
        if (nn == 1 || memcmp(p + 1, n + 1, nn - 1) == 0) return (size_t)(p - h);
        p++;
    }
    return (size_t)-1;
}

/* Raw bytes of a Lumen string value live near as_str() below. */
static const char *str_bytes(LumenVal v, size_t *len_out);

/* Length-aware string compare (LB-09/LB-27): byte compare, then length. */
static int str_cmp(const LumenStr *a, const LumenStr *b) {
    size_t n = a->len < b->len ? a->len : b->len;
    int r = n ? memcmp(a->data, b->data, n) : 0;
    if (r != 0) return r < 0 ? -1 : 1;
    return a->len < b->len ? -1 : (a->len > b->len ? 1 : 0);
}

static size_t lumen_size_mul(size_t a, size_t b, const char *what) {
    if (a != 0 && b > SIZE_MAX / a) lumen_die(what);
    return a * b;
}

static size_t lumen_size_capacity(size_t current, size_t needed) {
    if (needed <= current) return current;
    size_t cap = current ? current : 1;
    while (cap < needed) {
        if (cap > SIZE_MAX / 2) return needed;
        cap *= 2;
    }
    return cap;
}

static int64_t lumen_double_to_i64(double d, const char *what) {
    if (!isfinite(d) || d < -0x1p63 || d >= 0x1p63) lumen_die(what);
    return (int64_t)d;
}

// Saturating variant for int()/round() builtins: clamps inf/NaN/out-of-range
// doubles into full signed 64-bit i64 so all engines agree.
// +inf -> INT64_MAX, -inf -> INT64_MIN, NaN -> 0.
static int64_t lumen_double_to_i64_sat(double d) {
    if (d != d) return 0;                                   // NaN
    if (d >= 9223372036854775808.0) return INT64_MAX;
    if (d <= -9223372036854775808.0) return INT64_MIN;
    return (int64_t)d;
}

static int lumen_i64_to_int(int64_t n, const char *what) {
    if (n < (int64_t)INT_MIN || n > (int64_t)INT_MAX) lumen_die(what);
    return (int)n;
}

/* The blocks of all threads. A counter that every thread changes at every
   allocation would make them wait for each other, so a thread counts for
   itself (count_begin) and adds its numbers here when it collects, waits or
   ends (count_flush). Threads without a heap change the sums directly. */
static int64_t lumen_live_allocs = 0;
static int64_t lumen_total_allocs = 0;

/* Generated code calls lumen_gc_collect at a safepoint when this is 512 or
   more. It is not a count any more: gc_ask() sets it to ask for a collection. */
int64_t lumen_allocs_since_gc = 0;
static void gc_ask(void) {
    const int64_t asked = INT64_C(1) << 40;
    if (__atomic_load_n(&lumen_allocs_since_gc, __ATOMIC_RELAXED) != asked)
        __atomic_store_n(&lumen_allocs_since_gc, asked, __ATOMIC_RELAXED);
}
static void gc_ask_over(void) { __atomic_store_n(&lumen_allocs_since_gc, 0, __ATOMIC_RELAXED); }

/* LUMEN_GC_STRESS=n: a collection after every n allocations, to find values
   that the collector does not see. 0 is off. */
static size_t gc_stress = 0;

typedef struct {
    size_t since_gc;       // allocations since the last collection of this thread
    size_t limit;          // so many ask for the next one; 0 without a heap
    int64_t live, total;   // not in the sums yet
} LumenAllocCounts;
static LUMEN_TLS LumenAllocCounts alloc_counts;

static void count_begin(void) {
    alloc_counts.since_gc = 0;
    alloc_counts.limit = gc_stress ? gc_stress : 512;
}
static void count_flush(void) {
    LumenAllocCounts *c = &alloc_counts;
    if (c->live) __atomic_add_fetch(&lumen_live_allocs, c->live, __ATOMIC_RELAXED);
    if (c->total) __atomic_add_fetch(&lumen_total_allocs, c->total, __ATOMIC_RELAXED);
    c->live = c->total = 0;
}
static void count_end(void) {
    count_flush();
    alloc_counts.limit = 0;
}
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void count_limit(LumenAllocCounts *c) {
    if (c->limit) gc_ask();
    else count_flush();
}
/* A large buffer counts as one more allocation for each 4 KB. Without that, a
   few hundred lists of a million elements would wait for one collection. */
static inline void count_bytes(size_t n) { alloc_counts.since_gc += n >> 12; }
static inline void count_alloc(void) {
    LumenAllocCounts *c = &alloc_counts;
    c->live++;
    c->total++;
    if (__builtin_expect(++c->since_gc >= c->limit, 0)) count_limit(c);
}
static inline void count_free(void) {
    LumenAllocCounts *c = &alloc_counts;
    c->live--;
    if (__builtin_expect(!c->limit, 0)) count_flush();
}

/* Optional allocator injection (ABI v3). A C host may install this before the
   first export call; every runtime allocation then goes through it. `alloc`
   must return zero-filled memory (the runtime assumes calloc semantics),
   `realloc` must preserve bytes, and `free` must accept NULL. The vtable and
   its context must outlive the library. */
typedef struct LumenAllocator {
    void *ctx;
    void *(*alloc)(void *ctx, size_t size);
    void *(*realloc)(void *ctx, void *ptr, size_t size);
    void (*free)(void *ctx, void *ptr);
} LumenAllocator;

static LumenAllocator lumen_allocator;
static int lumen_allocator_set = 0;

int32_t lumen_set_allocator(const LumenAllocator *a) {
    if (!a || !a->alloc || !a->realloc || !a->free) return -1;
    /* Switching after the runtime has allocated would hand old blocks to a
       different free(). Reject it instead of corrupting the heap. */
    if (lumen_total_allocs != 0 || lumen_live_allocs != 0) return -2;
    lumen_allocator = *a;
    lumen_allocator_set = 1;
    return 0;
}

/* These two stay calls: inlined into the rare path of a small function, such as
   lumen_from_int, they would make its usual path save registers. */
#if defined(__GNUC__) || defined(__clang__)
#define XALLOC_CALL __attribute__((noinline))
#else
#define XALLOC_CALL
#endif
// For a size that a program asked for: raises `message` when there is no room.
// xalloc ends the program instead.
static void *xalloc_or_raise(size_t n, const char *message) {
    void *p = lumen_allocator_set
                  ? lumen_allocator.alloc(lumen_allocator.ctx, n)
                  : calloc(1, n);
    if (!p) lumen_die(message);
    count_bytes(n);
    count_alloc();
    return p;
}

XALLOC_CALL static void *xalloc(size_t n) {
    void *p = lumen_allocator_set
                  ? lumen_allocator.alloc(lumen_allocator.ctx, n)
                  : calloc(1, n);
    if (!p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    count_bytes(n);
    count_alloc();
    return p;
}

/* xalloc without zeroing, for objects whose every byte the caller writes. A
   custom allocator is used as-is (it may or may not zero). */
XALLOC_CALL static void *xalloc_uninit(size_t n) {
    void *p = lumen_allocator_set
                  ? lumen_allocator.alloc(lumen_allocator.ctx, n)
                  : malloc(n);
    if (!p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    count_bytes(n);
    count_alloc();
    return p;
}

static void *xrealloc(void *p, size_t n) {
    /* realloc(p, 0) is impl-defined: MSVC frees p and may return NULL, leaving
       callers (l->items, b->p, ...) with a dangling NULL. Pin a 1-byte
       placeholder so the never-NULL contract holds. */
    if (n == 0) n = 1;
    void *q = lumen_allocator_set
                  ? lumen_allocator.realloc(lumen_allocator.ctx, p, n)
                  : realloc(p, n);
    if (!q) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    count_bytes(n);
    if (!p) {
        /* realloc(NULL, n) allocates: count it like xalloc, so the xfree
           that releases it balances and lumen_set_allocator sees that the
           runtime has allocated. */
        count_alloc();
    }
    return q;
}
