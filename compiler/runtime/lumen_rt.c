/*
 * Lumen C runtime: the support library every native-compiled Lumen program
 * links against. It defines the NaN-boxed value representation, a conservative
 * generational mark/sweep garbage collector, the FFI / cbuf primitives, a
 * custom naked >-< asm setjmp/longjmp for try/catch, and a Win64 COM vtable
 * trampoline. Value semantics here must match the tree-walking interpreter.
 * 
 * THESE FUNCTIONS INTENTIALLY HAVE "LUMEN_" PREFIXES TO AVOID COLLISIONS WITH C LIBRARY NAMES,
 * DO NOT RENAME - JAMES <- MODIFY THIS FILE IF U KNOW WHAT YOU ARE DOING, DO NOT RENAME FUNCTIONS,
 * TO IDENTICAL TO EXISTING C LIBRARY FUNCTIONS!
 */

#include <stdint.h>
#include <inttypes.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <sys/stat.h>
#include <dirent.h>
#include <unistd.h>
#include <time.h>

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#define popen _popen
#define pclose _pclose
#else
#include <sys/wait.h>
#endif

typedef uint64_t LumenVal;

/*
 * NaN-box layout. Every value is a 64-bit double-or-tagged word.
 *   - A real double is any bit pattern that is NOT a quiet NaN (QNAN bits clear).
 *   - A boxed value sets all QNAN bits; the top SIGN bit then distinguishes
 *     a heap pointer (SIGN=1, 48-bit payload = pointer) from an immediate
 *     (SIGN=0, 3-bit tag at TAG_SHIFT selects int/bool/nil, 48-bit payload).
 * Pointers and ints are limited to 48 bits, which is why integers wrap at 48.
 */

// DO NOT CHANGE
#define QNAN      UINT64_C(0x7FF8000000000000)
#define SIGN      UINT64_C(0x8000000000000000)
#define TAG_SHIFT 48u
#define PAYLOAD_MASK UINT64_C(0x0000FFFFFFFFFFFF)
#define INT_SIGN_BIT (UINT64_C(1) << 47)

#define TAG_INT  1
#define TAG_BOOL 2
#define TAG_NIL  3

#define OBJ_STR    1
#define OBJ_LIST   2
#define OBJ_STRUCT 3
#define OBJ_MAP    4
#define OBJ_FUNC   5
#define OBJ_CBUF   6

typedef struct {
    int kind;
    int rc;
    int gc_mark;
} LumenObj;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    size_t len;
    char *data;
    /* Memoized FNV-1a hash for map keys (O2). 0 = not yet computed; a real
       hash can never be 0 because the final multiply mixes in a nonzero
       constant and the empty string hashes to that constant itself. */
    uint64_t hash;
} LumenStr;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    size_t len;
    size_t cap;
    LumenVal *items;
} LumenList;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    size_t len;
    uint8_t *data;
} LumenCBuf;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    const char *name;
    size_t nfields;
    const char **field_names;
    LumenVal *field_vals;
} LumenStruct;

typedef struct {
    uint32_t slot; // 0 = empty, slot k+1 -> entry at keys[k]/vals[k]
    uint32_t frag; // upper/folded hash fragment for fast rejection
} LumenMapBucket;

typedef struct {
    LumenVal key;
    LumenVal val;
} LumenMapEntry;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    size_t len;
    size_t cap;
    LumenMapEntry *entries;

    LumenMapBucket *buckets;
    size_t idx_cap;
} LumenMap;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    void *code;
    int arity;
    int ncap;
    LumenVal *caps;
} LumenFunc;

// A hardware NaN has all QNAN bits set, which collides with the "boxed value"
// tag space (boxed == (v & QNAN) == QNAN). Legit boxed values always carry a
// nonzero tag (int/bool/nil) or the SIGN bit (pointers), so the one QNAN pattern
// with tag==0 and SIGN==0 is free - we reserve it as the canonical NaN and treat
// it as a real double. lumen_from_double folds every NaN onto it so NaN results
// (log/sqrt of a negative, 0.0/0.0, ...) round-trip as doubles, matching interp.
#define LUMEN_CANON_NAN 0x7FF8000000000000ULL
static inline int is_double(LumenVal v) { return (v & QNAN) != QNAN; }
static inline int is_boxed(LumenVal v)  { return (v & QNAN) == QNAN; }

LumenVal lumen_from_double(double d) {
    if (d != d) return LUMEN_CANON_NAN; // canonicalize every NaN
    LumenVal v;
    memcpy(&v, &d, 8);
    return v;
}
double lumen_to_double(LumenVal v) {
    double d;
    memcpy(&d, &v, 8);
    return d;
}
LumenVal lumen_from_int(int64_t n) {
    return QNAN | ((uint64_t)TAG_INT << TAG_SHIFT) | ((uint64_t)n & PAYLOAD_MASK);
}

static inline int64_t lumen_wrap48_bits(uint64_t bits) {
    bits &= PAYLOAD_MASK;
    if (bits & INT_SIGN_BIT) return (int64_t)bits - (INT64_C(1) << 48);
    return (int64_t)bits;
}

static inline int64_t lumen_wrap48_add(int64_t a, int64_t b) {
    return lumen_wrap48_bits((uint64_t)a + (uint64_t)b);
}

static inline int64_t lumen_wrap48_sub(int64_t a, int64_t b) {
    return lumen_wrap48_bits((uint64_t)a - (uint64_t)b);
}

static inline int64_t lumen_wrap48_mul(int64_t a, int64_t b) {
    return lumen_wrap48_bits((uint64_t)a * (uint64_t)b);
}

static inline int64_t lumen_wrap48_neg(int64_t a) {
    return lumen_wrap48_bits(UINT64_C(0) - (uint64_t)a);
}

int64_t lumen_to_int(LumenVal v) {
    uint64_t p = v & PAYLOAD_MASK;
    return lumen_wrap48_bits(p);
}

LumenVal lumen_true(void)  { return QNAN | ((uint64_t)TAG_BOOL << TAG_SHIFT) | 1; }
LumenVal lumen_false(void) { return QNAN | ((uint64_t)TAG_BOOL << TAG_SHIFT) | 0; }
LumenVal lumen_bool(int b) { return b ? lumen_true() : lumen_false(); }
LumenVal lumen_nil(void)   { return QNAN | ((uint64_t)TAG_NIL << TAG_SHIFT); }

static LumenVal box_ptr(void *p) {
    return QNAN | SIGN | ((uint64_t)(uintptr_t)p & PAYLOAD_MASK);
}
static void *unbox_ptr(LumenVal v) {
    return (void *)(uintptr_t)(v & PAYLOAD_MASK);
}

static int tag_of(LumenVal v) { return (int)((v >> TAG_SHIFT) & 0x7); }

int is_int(LumenVal v)   { return is_boxed(v) && !(v & SIGN) && tag_of(v) == TAG_INT; }
int lumen_is_bool(LumenVal v)  { return is_boxed(v) && !(v & SIGN) && tag_of(v) == TAG_BOOL; }
int lumen_is_nil(LumenVal v)   { return is_boxed(v) && !(v & SIGN) && tag_of(v) == TAG_NIL; }
int lumen_is_ptr(LumenVal v)   { return is_boxed(v) && (v & SIGN); }

// volatile so the line update can't be reordered/elided across the custom
// setjmp/longjmp. noinline so LTO can't inline it into a caller (which would
// turn the call into a reorderable store and scramble the reported fault line).
volatile uint32_t lumen_current_line = 0;
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_set_line(uint32_t n) { lumen_current_line = n; }

#include <stdint.h>
#define LUMEN_TRY_MAX 256
// Win64 callee-saved state that a longjmp must restore: rbx, rbp, r12-r15,
// rdi, rsi, the caller's rsp, and the return address (8 bytes each), then
// xmm6-15 (16 bytes each). lumen_die and other callees clobber rsi/rdi/xmm,
// and the resume path (a second "return" of returns_twice setjmp) may use any
// callee-saved register — so all of them must round-trip.
typedef struct {
    void *slot[11];   // 0:rbx 1:rbp 2:r12 3:r13 4:r14 5:r15 6:rdi 7:rsi 8:rsp 9:ret
    char xmm[10][16]; // xmm6..xmm15
} LumenJmp;
static LumenJmp lumen_try_stack[LUMEN_TRY_MAX];
static int lumen_try_depth = 0;
static int lumen_try_arena[LUMEN_TRY_MAX]; // arena frame depth at each try entry
static int arena_depth;                    // current arena frame depth (defined below)
static char lumen_err_buf[512];

static void lumen_die(const char *msg);

LumenVal lumen_str_new(const char *cstr);           /* NUL-terminated (FFI) */
LumenVal lumen_str_new_len(const char *p, size_t n); /* exact bytes, NUL-safe */
const char *lumen_cstr(LumenVal v);                  /* FFI boundary: NUL-terminated */
int64_t lumen_ffi_argint(LumenVal v);
int64_t lumen_ffi_argdouble(LumenVal v);
int64_t lumen_ffi_argf32(LumenVal v);

static int64_t lumen_require_int(LumenVal v, const char *what) {
    if (!is_int(v)) lumen_die(what);
    return lumen_to_int(v);
}

#if defined(__GNUC__) || defined(__clang__)
// Custom setjmp/longjmp for try/catch. We roll our own (instead of libc setjmp)
// to control the exact save layout: ALL Win64 callee-saved regs (rbx, rbp,
// r12-r15, rdi, rsi), the caller's rsp, the return address, and xmm6-15,
// packed into LumenJmp. Naked + asm so the compiler adds no prologue that
// would corrupt the saved frame. Win64 ABI: first arg (buf) arrives in rcx.
//
// returns_twice is REQUIRED: it tells the compiler the function may return a
// second time via lumen_longjmp. Without it, at -O1+ the compiler keeps live
// locals in caller-saved registers across the call and the longjmp resume path
// (which only restores callee-saved regs) reads stale register state, causing
// an access violation on the SECOND longjmp in a process.
//
// It is critical that EVERY callee-saved register round-trips: lumen_die and
// other runtime helpers may use rdi/rsi/xmm in the middle of a try, and the
// resume path relies on the registers the caller kept live across the setjmp
// call being intact.
__attribute__((naked, noinline, returns_twice)) int lumen_setjmp(LumenJmp *buf __attribute__((unused))) {
    __asm__ volatile(
        "movq %rbx, 0(%rcx)\n\t"
        "movq %rbp, 8(%rcx)\n\t"
        "movq %r12, 16(%rcx)\n\t"
        "movq %r13, 24(%rcx)\n\t"
        "movq %r14, 32(%rcx)\n\t"
        "movq %r15, 40(%rcx)\n\t"
        "movq %rdi, 48(%rcx)\n\t"
        "movq %rsi, 56(%rcx)\n\t"
        "leaq 8(%rsp), %rax\n\t"
        "movq %rax, 64(%rcx)\n\t"
        "movq (%rsp), %rax\n\t"
        "movq %rax, 72(%rcx)\n\t"
        "movups %xmm6, 80(%rcx)\n\t"
        "movups %xmm7, 96(%rcx)\n\t"
        "movups %xmm8, 112(%rcx)\n\t"
        "movups %xmm9, 128(%rcx)\n\t"
        "movups %xmm10, 144(%rcx)\n\t"
        "movups %xmm11, 160(%rcx)\n\t"
        "movups %xmm12, 176(%rcx)\n\t"
        "movups %xmm13, 192(%rcx)\n\t"
        "movups %xmm14, 208(%rcx)\n\t"
        "movups %xmm15, 224(%rcx)\n\t"
        "xorl %eax, %eax\n\t"
        "ret\n\t");
}

// Restore the frame saved by lumen_setjmp and resume there, returning `val`
// (forced to 1 if zero, so the catch path always sees a nonzero result).
// Win64 args: buf in rcx, val in edx.
__attribute__((naked, noinline, noreturn)) void lumen_longjmp(LumenJmp *buf __attribute__((unused)), int val __attribute__((unused))) {
    // IF YOU DON'T UNDERSTAND IT, DO NOT TOUCH IT.
    __asm__ volatile(
        "movq 0(%rcx), %rbx\n\t"
        "movq 8(%rcx), %rbp\n\t"
        "movq 16(%rcx), %r12\n\t"
        "movq 24(%rcx), %r13\n\t"
        "movq 32(%rcx), %r14\n\t"
        "movq 40(%rcx), %r15\n\t"
        "movq 48(%rcx), %rdi\n\t"
        "movq 56(%rcx), %rsi\n\t"
        "movups 80(%rcx), %xmm6\n\t"
        "movups 96(%rcx), %xmm7\n\t"
        "movups 112(%rcx), %xmm8\n\t"
        "movups 128(%rcx), %xmm9\n\t"
        "movups 144(%rcx), %xmm10\n\t"
        "movups 160(%rcx), %xmm11\n\t"
        "movups 176(%rcx), %xmm12\n\t"
        "movups 192(%rcx), %xmm13\n\t"
        "movups 208(%rcx), %xmm14\n\t"
        "movups 224(%rcx), %xmm15\n\t"
        "movq 64(%rcx), %rsp\n\t"
        "movl %edx, %eax\n\t"
        "testl %eax, %eax\n\t"
        "jnz 1f\n\t"
        "movl $1, %eax\n\t"
        "1:\n\t"
        "jmp *72(%rcx)\n\t");
}
#else
#error "Lumen runtime requires GCC/Clang for try/catch (naked asm setjmp)"
#endif

LumenJmp *lumen_try_push(void) {
    if (lumen_try_depth >= LUMEN_TRY_MAX) {
        fprintf(stderr, "lumen: too many nested try blocks\n");
        exit(1);
    }
    lumen_try_arena[lumen_try_depth] = arena_depth; // remember arena frame for unwind
    return &lumen_try_stack[lumen_try_depth++];
}

void lumen_try_pop(void) {
    if (lumen_try_depth > 0) lumen_try_depth--;
}

// On a caught exception the stack unwinds via longjmp, skipping the normal
// lumen_arena_reset at each intervening function's return. Roll the arena back
// to where the catching try began so those frames' objects are bulk-freed.
void lumen_try_unwind_arena(void) {
    extern void lumen_arena_reset(int64_t);
    lumen_arena_reset((int64_t)lumen_try_arena[lumen_try_depth]);
}

LumenVal lumen_caught_msg(void) { return lumen_str_new(lumen_err_buf); }

// Best-effort native stack trace for an uncaught runtime error. Addresses are
// resolved to module+offset with kernel32 only (no dbghelp dependency); PDB
// symbolization is a debugger concern. Set LUMEN_NO_STACKTRACE=1 to suppress.
#ifdef _WIN32
typedef USHORT(WINAPI *LumenCaptureStackBackTrace)(ULONG, ULONG, PVOID *, PULONG);

static void lumen_print_stack_trace(void) {
    const char *off = getenv("LUMEN_NO_STACKTRACE");
    if (off && off[0] == '1') return;
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    if (!k32) return;
    LumenCaptureStackBackTrace capture =
        (LumenCaptureStackBackTrace)(void *)GetProcAddress(k32, "RtlCaptureStackBackTrace");
    if (!capture) return;

    void *frames[32];
    USHORT n = capture(0, 32, frames, NULL);
    if (n == 0) return;
    fprintf(stderr, "stack trace:\n");
    for (USHORT i = 0; i < n && i < 24; i++) {
        HMODULE mod = NULL;
        char path[MAX_PATH];
        path[0] = '\0';
        if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                   GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                               (LPCSTR)(uintptr_t)frames[i], &mod) &&
            mod) {
            DWORD len = GetModuleFileNameA(mod, path, (DWORD)sizeof path);
            if (len >= sizeof path) path[sizeof path - 1] = '\0';
            const char *base = strrchr(path, '\\');
            base = base ? base + 1 : path;
            unsigned long long rel =
                (unsigned long long)((uintptr_t)frames[i] - (uintptr_t)mod);
            fprintf(stderr, "  #%u %p  %s+0x%llx\n", (unsigned)i, frames[i],
                    base[0] ? base : "?", rel);
        } else {
            fprintf(stderr, "  #%u %p\n", (unsigned)i, frames[i]);
        }
    }
}
#else
static void lumen_print_stack_trace(void) {}
#endif

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn))
#endif
static void lumen_die(const char *msg) {
    // If we are inside a try, stash the message and longjmp back to the nearest
    // catch instead of aborting. With no active try this is a fatal error: print
    // the message (with source line if known) and exit.
    if (lumen_try_depth > 0) {

        snprintf(lumen_err_buf, sizeof(lumen_err_buf), "%s", msg);
        lumen_try_depth--;
        lumen_longjmp(&lumen_try_stack[lumen_try_depth], 1);
    }
    if (lumen_current_line)
        fprintf(stderr, "error: %s\n  --> line %u\n", msg, lumen_current_line);
    else
        fprintf(stderr, "error: %s\n", msg);
    lumen_print_stack_trace();
    exit(1);
}

LumenVal lumen_raise(LumenVal msg) {
    lumen_die(lumen_cstr(msg));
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
    for (size_t i = from; i + nn <= hn; i++) {
        if (memcmp(h + i, n, nn) == 0) return i;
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
// doubles INTO Lumen's 48-bit int domain so the three backends agree and the
// value fits the NaN-boxed int payload (lumen_from_int would otherwise wrap48
// any i64 outside [-2^47, 2^47-1]). +inf -> 2^47-1, -inf -> -2^47, NaN -> 0.
static int64_t lumen_double_to_i64_sat(double d) {
    if (d != d) return 0;                                   // NaN
    if (d >= (double)((INT64_C(1) << 47) - 1)) return (INT64_C(1) << 47) - 1;
    if (d <  (double)(-(INT64_C(1) << 47)))    return -(INT64_C(1) << 47);
    return (int64_t)d;
}

static int lumen_i64_to_int(int64_t n, const char *what) {
    if (n < (int64_t)INT_MIN || n > (int64_t)INT_MAX) lumen_die(what);
    return (int)n;
}

static int lumen_double_to_int(double d, const char *what) {
    return lumen_i64_to_int(lumen_double_to_i64(d, what), what);
}

static int64_t lumen_live_allocs = 0;
static int64_t lumen_total_allocs = 0;

int64_t lumen_allocs_since_gc = 0;

/* Optional allocator injection (ABI v2). A C host may install this before the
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

static void *xalloc(size_t n) {
    void *p = lumen_allocator_set
                  ? lumen_allocator.alloc(lumen_allocator.ctx, n)
                  : calloc(1, n);
    if (!p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    lumen_live_allocs++;
    lumen_total_allocs++;
    lumen_allocs_since_gc++;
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
    return q;
}

static void xfree(void *p) {
    if (p) {
        if (lumen_allocator_set) lumen_allocator.free(lumen_allocator.ctx, p);
        else free(p);
        lumen_live_allocs--;
    }
}

int64_t lumen_live_count(void) { return lumen_live_allocs; }
int64_t lumen_total_count(void) { return lumen_total_allocs; }

static void **gc_objects = NULL;
static size_t gc_count = 0;
// gc_old marks the boundary between the "old" generation (indices < gc_old,
// already survived a major collection) and the young nursery (>= gc_old).
// Minor collections only sweep the nursery; every 8th run promotes via a major.
static size_t gc_old = 0;
static uint64_t gc_minor_runs = 0;
static size_t gc_cap = 0;
static void *gc_stack_bottom = NULL;
static int gc_enabled = 0;
// LUMEN_GC_STRESS=1: every cooperative safepoint becomes a full collection.
// Useful for chasing conservative-scan misses; ~3-30x slower but correct.
static int gc_stress = 0;

static uint32_t gc_pause_depth = 0;

// Allocation budget between collections. Scales with live heap size so large
// heaps don't pay a near-full trace every 512 allocations (PERF-4/O4).
static size_t gc_threshold = 512;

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

#define LUMEN_CB_POOL 16
static LumenVal lumen_cb_fns[LUMEN_CB_POOL];
static uint8_t lumen_cb_used[LUMEN_CB_POOL];

// gc_set is an open-addressed pointer hash set mirroring gc_objects. It lets the
// conservative scanner answer "is this word a pointer we manage?" in O(1) so a
// random stack word that merely looks like a pointer is not treated as live.
static void **gc_set = NULL;
static size_t gc_set_cap = 0;
static size_t gc_set_len = 0;

static inline size_t gc_hash(void *p) {

    uint64_t x = (uint64_t)(uintptr_t)p;
    x *= 0x9E3779B97F4A7C15ull;
    return (size_t)(x >> 32);
}

// adds a pointer to a hashset if it isn't already present.
static void gcset_insert(void **tbl, size_t cap, void *p) {
    size_t mask = cap - 1;
    size_t i = gc_hash(p) & mask;
    while (tbl[i]) {
        if (tbl[i] == p) return;
        i = (i + 1) & mask;
    }
    tbl[i] = p;
}


static void gcset_grow(size_t want) {
    size_t cap = gc_set_cap ? gc_set_cap : 512;
    size_t needed = lumen_size_mul(want, 2, "gc set too large");
    cap = lumen_size_capacity(cap, needed);
    if (cap == gc_set_cap) return;
    size_t bytes = lumen_size_mul(cap, sizeof(void *), "gc set too large");
    void **tbl = calloc(1, bytes);
    if (!tbl) { fprintf(stderr, "lumen: gc set oom\n"); exit(1); }
    for (size_t i = 0; i < gc_set_cap; i++)
        if (gc_set[i]) gcset_insert(tbl, cap, gc_set[i]);
    free(gc_set);
    gc_set = tbl;
    gc_set_cap = cap;
}

static void gcset_add(void *p) {
    size_t next = lumen_size_add(gc_set_len, 1, "gc set too large");
    if (lumen_size_mul(next, 2, "gc set too large") >= gc_set_cap) gcset_grow(next);

    size_t mask = gc_set_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (gc_set[i]) { if (gc_set[i] == p) return; i = (i + 1) & mask; }
    gc_set[i] = p;
    gc_set_len = next;
}

static void gcset_rebuild(void) {
    if (gc_set_cap) {
        size_t bytes = lumen_size_mul(gc_set_cap, sizeof(void *), "gc set too large");
        memset(gc_set, 0, bytes);
    }
    gc_set_len = 0;
    if (lumen_size_mul(gc_count, 2, "gc set too large") >= gc_set_cap) gcset_grow(gc_count);
    for (size_t i = 0; i < gc_count; i++) gcset_add(gc_objects[i]);
}

static void gc_register(void *o) {
    if (gc_count == gc_cap) {
        gc_cap = gc_cap ? lumen_size_mul(gc_cap, 2, "gc object table too large") : 256;
        size_t bytes = lumen_size_mul(gc_cap, sizeof(void *), "gc object table too large");
        gc_objects = xrealloc(gc_objects, bytes);
        if (!gc_objects) { fprintf(stderr, "lumen: gc oom\n"); exit(1); }
    }
    gc_objects[gc_count++] = o;
    gcset_add(o);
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
static void gc_markval(LumenVal v); // defined with the GC, used by arena roots
typedef struct ArenaChunk { struct ArenaChunk *next; size_t used, cap; char *base; } ArenaChunk;
static ArenaChunk *arena_head = NULL;   // current chunk
static void **arena_objs = NULL;        // every live arena object pointer
static size_t arena_objs_len = 0, arena_objs_cap = 0;
static int arena_enabled = 1;

// A frame remembers where the arena was when a function entered, so reset frees
// exactly what that function (and its callees that already returned) allocated.
typedef struct { ArenaChunk *chunk; size_t used; size_t objs_len; } ArenaFrame;
static ArenaFrame arena_frames[4096];
static int arena_depth = 0;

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
    if (tok < 0) return;
    arena_depth = (int)tok;                     // pop this frame and any leaked above it
    ArenaFrame *f = &arena_frames[tok];
    while (arena_head && arena_head != f->chunk) {
        ArenaChunk *c = arena_head; arena_head = c->next;
        free(c->base); free(c);
    }
    if (arena_head) arena_head->used = f->used;
    arena_objs_len = f->objs_len;
}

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
                for (size_t k = 0; k < l->len; k++) gc_markval(l->items[k]);
                break; }
            case OBJ_MAP: { LumenMap *m = (LumenMap *)o;
                for (size_t k = 0; k < m->len; k++) { gc_markval(m->entries[k].key); gc_markval(m->entries[k].val); }
                break; }
            case OBJ_STRUCT: { LumenStruct *s = (LumenStruct *)o;
                for (size_t k = 0; k < s->nfields; k++) gc_markval(s->field_vals[k]);
                break; }
            default: break;
        }
    }
}

static int gc_isobj(void *p) {
    if (!gc_set_cap) return 0;
    size_t mask = gc_set_cap - 1;
    size_t i = gc_hash(p) & mask;
    while (gc_set[i]) {
        if (gc_set[i] == p) return 1;
        i = (i + 1) & mask;
    }
    return 0;
}

static void gc_markval(LumenVal v);

// Explicit gray worklist for the mark phase. Recursive marking used one C
// stack frame per nesting level, so a deeply nested (but perfectly valid)
// value overflowed the native stack at ~30k levels (P3-07). The worklist is
// reused across collections and bounded by the live heap, not by stack size.
static void **gc_gray = NULL;
static size_t gc_gray_len = 0, gc_gray_cap = 0;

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
    void *p = unbox_ptr(v);
    if (!gc_isobj(p)) return;
    LumenObj *o = (LumenObj *)p;
    if (o->gc_mark) return;
    o->gc_mark = 1;
    gc_gray_push(o);
}

static void gc_drain(void) {
    while (gc_gray_len) {
        LumenObj *o = (LumenObj *)gc_gray[--gc_gray_len];
        switch (o->kind) {
            case OBJ_LIST: {
                LumenList *l = (LumenList *)o;
                for (size_t i = 0; i < l->len; i++) gc_visit(l->items[i]);
                break;
            }
            case OBJ_MAP: {
                LumenMap *m = (LumenMap *)o;
                for (size_t i = 0; i < m->len; i++) { gc_visit(m->entries[i].key); gc_visit(m->entries[i].val); }
                break;
            }
            case OBJ_STRUCT: {
                LumenStruct *s = (LumenStruct *)o;
                for (size_t i = 0; i < s->nfields; i++) gc_visit(s->field_vals[i]);
                break;
            }
            case OBJ_FUNC: {
                LumenFunc *f = (LumenFunc *)o;
                for (int i = 0; i < f->ncap; i++) gc_visit(f->caps[i]);
                break;
            }
            default: break;
        }
    }
}

static void gc_markobj(void *p) {
    LumenObj *o = (LumenObj *)p;
    if (o->gc_mark) return;
    o->gc_mark = 1;
    gc_gray_push(o);
    gc_drain();
}

static void gc_markval(LumenVal v) {
    if (lumen_is_ptr(v)) {
        void *p = unbox_ptr(v);
        if (gc_isobj(p)) gc_markobj(p);
    }
}

static void gc_mark_callback_roots(void) {
    for (uint32_t i = 0; i < LUMEN_CB_POOL; i++)
        if (lumen_cb_used[i]) gc_markval(lumen_cb_fns[i]);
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

static LumenHandle *lumen_handles = NULL;
static size_t lumen_handles_len = 0, lumen_handles_cap = 0;

static void gc_mark_handle_roots(void) {
    for (size_t i = 0; i < lumen_handles_len; i++)
        if (lumen_handles[i].used) gc_markval(lumen_handles[i].val);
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
    // Conservative scan: walk the stack range one aligned word at a time and mark
    // any word that both looks NaN-boxed and is a registered object. We never move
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
        if (lumen_is_ptr(w)) {
            void *obj = unbox_ptr(w);
            if (gc_isobj(obj)) gc_markobj(obj);
        }
        if (cur > UINTPTR_MAX - word) break;
        cur += word;
    }
}

static void gc_free(LumenObj *o) {
    switch (o->kind) {
        case OBJ_STR:    xfree(((LumenStr *)o)->data); break;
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
    if (!gc_stress && (size_t)lumen_allocs_since_gc < gc_threshold) return;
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
    int major = gc_stress ? 1 : (++gc_minor_runs >= 8);

    for (size_t i = 0; i < gc_count; i++) ((LumenObj *)gc_objects[i])->gc_mark = 0;
    gc_gray_len = 0;

    gc_scan(lo, hi);
    arena_roots(); // keep heap objects that only an arena object references
    gc_mark_callback_roots();
    gc_mark_handle_roots();

    if (major) {
        // Sweep the entire object array, compacting survivors down. Everything
        // that survives becomes "old" (gc_old = w), and the minor counter resets.
        size_t w = 0;
        for (size_t i = 0; i < gc_count; i++) {
            LumenObj *o = (LumenObj *)gc_objects[i];
            if (o->gc_mark) gc_objects[w++] = o;
            else gc_free(o);
        }
        gc_count = w;
        gc_old = w;
        gc_minor_runs = 0;
        gcset_rebuild();
    } else {
        // Minor: only sweep from gc_old onward, leaving the old generation
        // untouched. Old objects keep whatever mark they have without being freed.
        size_t before = gc_count;
        size_t w = gc_old;
        for (size_t i = gc_old; i < gc_count; i++) {
            LumenObj *o = (LumenObj *)gc_objects[i];
            if (o->gc_mark) gc_objects[w++] = o;
            else gc_free(o);
        }
        gc_count = w;
        gc_old = w;
        // The mirror set only changes when the registry changed; skipping the
        // O(heap) rebuild when a minor freed nothing makes no-op minors cheap.
        if (w != before) gcset_rebuild();
    }

    // Next collection waits until roughly half the surviving heap has been
    // allocated again (floor 512 keeps tiny heaps responsive).
    gc_threshold = 512 + gc_count / 2;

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
// Shared runtime initialization. `standalone` means the runtime owns the
// process (an .exe): it may put stdout in binary mode and register its exit
// reporter. A DLL must not mutate its host's stdout mode or install host-wide
// exit hooks, so it passes 0 and skips both.
static void lumen_runtime_init(void *stack_bottom, int standalone) {
    gc_stack_bottom = stack_bottom;
    gc_enabled = 1;
    if (standalone) {
#ifdef _WIN32
        // Emit LF, not the CRT's text-mode CRLF, so compiled output is byte-identical
        // to `lumen run` and to every other platform (P3-12).
        _setmode(_fileno(stdout), _O_BINARY);
#endif
    }
    const char *e = getenv("LUMEN_GC");
    const char *stats = getenv("LUMEN_GC_STATS");
    if (standalone && ((e && e[0] == '1') || (stats && stats[0] == '1')))
        atexit(lumen_gc_report);
    if (e && e[0] == '0') gc_enabled = 0; // LUMEN_GC=0 disables collection (diag)
    if (stats && stats[0] == '1') gc_stats_enabled = 1;
    const char *s = getenv("LUMEN_GC_STRESS");
    if (s && s[0] == '1') {
        gc_stress = 1;
        gc_threshold = 1; // every safepoint collects (see lumen_gc_collect)
    }
    if (getenv("LUMEN_NO_ARENA")) arena_enabled = 0; // force all allocs to the heap (diag)
}

void lumen_gc_init(void *stack_bottom) {
    lumen_runtime_init(stack_bottom, 1);
}

// Lazy DLL entry. Called by every generated export wrapper with that wrapper's
// frame address, which becomes the conservatively scanned stack bottom. Returns
// 1 exactly once, so the wrapper knows to run the program's top-level library
// initializer. Deliberately not DllMain: the loader lock is the wrong place for
// arbitrary initialization (Microsoft DLL best practices).
static int lumen_dll_initialized = 0;
int lumen_dll_begin(void *stack_bottom) {
    if (lumen_dll_initialized) return 0;
    lumen_dll_initialized = 1;
    lumen_runtime_init(stack_bottom, 0);
    return 1;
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

LumenVal lumen_str_new_len(const char *p, size_t n) {
    LumenStr *s = xalloc(sizeof(LumenStr));
    gc_register(s);
    s->kind = OBJ_STR;
    s->rc = 1;
    s->hash = 0;
    s->len = n;
    s->data = xalloc(lumen_size_add(n, 1, "string too large"));
    if (n) memcpy(s->data, p, n);
    s->data[n] = '\0';
    return box_ptr(s);
}

LumenVal lumen_str_new(const char *cstr) {
    /* C-string boundary (FFI/domain names/paths): embedded NUL truncates here
       by design; Lumen-internal strings use lumen_str_new_len instead. */
    return lumen_str_new_len(cstr, strlen(cstr));
}

LumenVal lumen_str_concat(LumenVal a, LumenVal b) {
    LumenStr *sa = unbox_ptr(a);
    LumenStr *sb = unbox_ptr(b);
    LumenStr *r = xalloc(sizeof(LumenStr));
    gc_register(r);
    r->kind = OBJ_STR;
    r->rc = 1;
    r->len = lumen_size_add(sa->len, sb->len, "string too large");
    size_t bytes = lumen_size_add(r->len, 1, "string too large");
    r->data = xalloc(bytes);
    memcpy(r->data, sa->data, sa->len);
    memcpy(r->data + sa->len, sb->data, lumen_size_add(sb->len, 1, "string too large"));
    return box_ptr(r);
}

/* Concatenate n already-string values in one allocation. Used by f-strings:
 * the old lowering did n-1 binary concats, each copying the whole prefix,
 * which is O(total^2) for a long message (LB-15). `parts` points at n
 * conservative-GC-visible stack slots, so the inputs stay live across the
 * call. */
LumenVal lumen_str_concat_n(LumenVal *parts, int64_t n) {
    if (n <= 0) return lumen_str_new("");
    size_t total = 0;
    for (int64_t i = 0; i < n; i++) {
        LumenStr *s = unbox_ptr(parts[i]);
        total = lumen_size_add(total, s->len, "string too large");
    }
    LumenStr *r = xalloc(sizeof(LumenStr));
    gc_register(r);
    r->kind = OBJ_STR;
    r->rc = 1;
    r->len = total;
    r->data = xalloc(lumen_size_add(total, 1, "string too large"));
    size_t off = 0;
    for (int64_t i = 0; i < n; i++) {
        LumenStr *s = unbox_ptr(parts[i]);
        memcpy(r->data + off, s->data, s->len);
        off += s->len;
    }
    r->data[total] = '\0';
    return box_ptr(r);
}

LumenVal lumen_list_new(int64_t n) {
    LumenList *l = xalloc(sizeof(LumenList));
    gc_register(l);
    l->kind = OBJ_LIST;
    l->rc = 1;
    l->len = 0;
    l->cap = n > 0 ? (size_t)n : (size_t)4;
    l->items = xalloc(lumen_size_mul(l->cap, sizeof(LumenVal), "list too large"));
    return box_ptr(l);
}
// Arena variant: same layout, bump-allocated, not GC-tracked. Its items buffer
// also lives in the arena. rc is set to ARENA_RC (-1) to flag an arena object so
// list_push / map_set grow via the arena instead of heap realloc. cap stays a
// plain capacity (no readers elsewhere need adjusting).
LumenVal lumen_list_new_arena(int64_t n) {
    if (!arena_enabled) return lumen_list_new(n);
    LumenList *l = arena_alloc(sizeof(LumenList));
    arena_track(l);
    l->kind = OBJ_LIST;
    l->rc = ARENA_RC;
    l->len = 0;
    l->cap = n > 0 ? (size_t)n : (size_t)4;
    l->items = arena_alloc(lumen_size_mul(l->cap, sizeof(LumenVal), "list too large"));
    return box_ptr(l);
}
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void lumen_list_grow(LumenList *l, size_t next_len) {
    size_t ncap = lumen_size_capacity(l->cap, next_len);
    size_t bytes = lumen_size_mul(ncap, sizeof(LumenVal), "list too large");
    if (l->rc == ARENA_RC) {
        LumenVal *ni = arena_alloc(bytes);
        memcpy(ni, l->items, lumen_size_mul(l->len, sizeof(LumenVal), "list too large"));
        l->items = ni;
    } else {
        l->items = xrealloc(l->items, bytes);
    }
    l->cap = ncap;
}

void lumen_list_push(LumenVal lst, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    size_t next_len = lumen_size_add(l->len, 1, "list too large");
    if (l->len == l->cap) {
        lumen_list_grow(l, next_len);
    }
    l->items[l->len] = v;
    l->len = next_len;
}
LumenVal lumen_list_get(LumenVal lst, int64_t i) {
    LumenList *l = unbox_ptr(lst);
    if (i < 0 || (size_t)i >= l->len) { lumen_die("index out of range"); }
    return l->items[i];
}
void lumen_list_set(LumenVal lst, int64_t i, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    if (i < 0 || (size_t)i >= l->len) { lumen_die("index out of range"); }
    l->items[i] = v;
}
int64_t lumen_len(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_LIST) return (int64_t)((LumenList *)o)->len;
        if (o->kind == OBJ_STR)  return (int64_t)((LumenStr *)o)->len;
        if (o->kind == OBJ_MAP)  return (int64_t)((LumenMap *)o)->len;
    }
    lumen_die("len() of non-collection");
}

LumenVal lumen_struct_new(const char *name, int64_t nfields, const char **field_names) {
    if (nfields < 0) lumen_die("struct field count must be >= 0");
    LumenStruct *s = xalloc(sizeof(LumenStruct));
    gc_register(s);
    s->kind = OBJ_STRUCT;
    s->rc = 1;
    s->name = name;
    s->nfields = (size_t)nfields;
    s->field_names = field_names;
    size_t count = nfields ? (size_t)nfields : (size_t)1;
    s->field_vals = xalloc(lumen_size_mul(count, sizeof(LumenVal), "struct too large"));
    for (int64_t i = 0; i < nfields; i++) s->field_vals[i] = lumen_nil();
    return box_ptr(s);
}
// Arena variant: struct + field_vals bump-allocated, not GC-tracked. field_names
// points at the same immortal rodata table the heap ctor uses. Structs never
// grow, so no arena-aware mutation path is needed.
LumenVal lumen_struct_new_arena(const char *name, int64_t nfields, const char **field_names) {
    if (!arena_enabled) return lumen_struct_new(name, nfields, field_names);
    if (nfields < 0) lumen_die("struct field count must be >= 0");
    LumenStruct *s = arena_alloc(sizeof(LumenStruct));
    arena_track(s);
    s->kind = OBJ_STRUCT;
    s->rc = ARENA_RC;
    s->name = name;
    s->nfields = (size_t)nfields;
    s->field_names = field_names;
    size_t count = nfields ? (size_t)nfields : (size_t)1;
    s->field_vals = arena_alloc(lumen_size_mul(count, sizeof(LumenVal), "struct too large"));
    for (int64_t i = 0; i < nfields; i++) s->field_vals[i] = lumen_nil();
    return box_ptr(s);
}
static int field_index(LumenStruct *s, const char *fname) {
    for (size_t i = 0; i < s->nfields; i++)
        if (s->field_names[i] == fname) return (int)i;
    for (size_t i = 0; i < s->nfields; i++)
        if (strcmp(s->field_names[i], fname) == 0) return (int)i;
    return -1;
}
void lumen_struct_set(LumenVal sv, const char *fname, LumenVal v) {
    LumenStruct *s = unbox_ptr(sv);
    int i = field_index(s, fname);
    if (i < 0) { char b[128]; snprintf(b, sizeof b, "no field '%s'", fname); lumen_die(b); }
    s->field_vals[i] = v;
}
LumenVal lumen_struct_get(LumenVal sv, const char *fname) {
    LumenStruct *s = unbox_ptr(sv);
    int i = field_index(s, fname);
    if (i < 0) { char b[128]; snprintf(b, sizeof b, "no field '%s'", fname); lumen_die(b); }
    return s->field_vals[i];
}

static double as_num(LumenVal v) {
    if (v == LUMEN_CANON_NAN) return lumen_to_double(v); // canonical NaN reads as a double
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v))    return (double)lumen_to_int(v);
    lumen_die("arithmetic on non-number");
}
static int both_int(LumenVal a, LumenVal b) { return is_int(a) && is_int(b); }

LumenVal lumen_add(LumenVal a, LumenVal b) {
    if (lumen_is_ptr(a) && lumen_is_ptr(b)) {
        LumenObj *o = unbox_ptr(a);
        if (o->kind == OBJ_STR) return lumen_str_concat(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_wrap48_add(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) + as_num(b));
}
LumenVal lumen_sub(LumenVal a, LumenVal b) {
    if (both_int(a, b)) return lumen_from_int(lumen_wrap48_sub(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) - as_num(b));
}
LumenVal lumen_mul(LumenVal a, LumenVal b) {
    if (both_int(a, b)) return lumen_from_int(lumen_wrap48_mul(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) * as_num(b));
}

LumenVal lumen_pow(LumenVal a, LumenVal b) {
    if (both_int(a, b)) {
        int64_t base = lumen_to_int(a);
        int64_t exp = lumen_to_int(b);
        if (exp >= 0) {
            // Exponentiation by squaring: O(log exp) instead of O(exp), with
            // the same 48-bit wrapping at every multiply.
            int64_t acc = 1;
            int64_t b = base;
            int64_t e = exp;
            while (e > 0) {
                if (e & 1) acc = lumen_wrap48_mul(acc, b);
                e >>= 1;
                if (e) b = lumen_wrap48_mul(b, b);
            }
            return lumen_from_int(acc);
        }
        return lumen_from_double(pow((double)base, (double)exp));
    }
    return lumen_from_double(pow(as_num(a), as_num(b)));
}
LumenVal lumen_div(LumenVal a, LumenVal b) {
    if (both_int(a, b)) {
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("division by zero"); }
        return lumen_from_int(lumen_to_int(a) / d);
    }
    return lumen_from_double(as_num(a) / as_num(b));
}
LumenVal lumen_mod(LumenVal a, LumenVal b) {
    if (both_int(a, b)) {
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("modulo by zero"); }
        return lumen_from_int(lumen_to_int(a) % d);
    }
    double bb = as_num(b);
    return lumen_from_double(fmod(as_num(a), bb));
}
LumenVal lumen_neg(LumenVal a) {
    if (is_int(a)) return lumen_from_int(lumen_wrap48_neg(lumen_to_int(a)));
    return lumen_from_double(-as_num(a));
}
LumenVal lumen_bitnot(LumenVal a) {
    int64_t ia = lumen_require_int(a, "bitwise '~' expects int");
    return lumen_from_int(~ia);
}
LumenVal lumen_bitand(LumenVal a, LumenVal b) {
    if (!both_int(a, b)) lumen_die("bitwise '&' expects int");
    return lumen_from_int(lumen_to_int(a) & lumen_to_int(b));
}
LumenVal lumen_bitor(LumenVal a, LumenVal b) {
    if (!both_int(a, b)) lumen_die("bitwise '|' expects int");
    return lumen_from_int(lumen_to_int(a) | lumen_to_int(b));
}
LumenVal lumen_bitxor(LumenVal a, LumenVal b) {
    if (!both_int(a, b)) lumen_die("bitwise '^' expects int");
    return lumen_from_int(lumen_to_int(a) ^ lumen_to_int(b));
}
LumenVal lumen_shl(LumenVal a, LumenVal b) {
    if (!both_int(a, b)) lumen_die("bitwise '<<' expects int");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 48) return lumen_from_int(0);
    return lumen_from_int((int64_t)((uint64_t)ia << (unsigned)ib));
}
LumenVal lumen_shr(LumenVal a, LumenVal b) {
    if (!both_int(a, b)) lumen_die("bitwise '>>' expects int");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 48) return lumen_from_int(ia < 0 ? -1 : 0);
    return lumen_from_int(ia >> (unsigned)ib);
}

static int num_cmp(LumenVal a, LumenVal b) {

    if (lumen_is_ptr(a) && lumen_is_ptr(b)
        && ((LumenObj *)unbox_ptr(a))->kind == OBJ_STR
        && ((LumenObj *)unbox_ptr(b))->kind == OBJ_STR) {
        /* Length-aware compare: embedded NULs must not truncate (LB-09/LB-27). */
        int r = str_cmp((LumenStr *)unbox_ptr(a), (LumenStr *)unbox_ptr(b));
        return r;
    }
    double x = as_num(a), y = as_num(b);
    return x < y ? -1 : (x > y ? 1 : 0);
}
LumenVal lumen_lt(LumenVal a, LumenVal b) { return lumen_bool(num_cmp(a, b) < 0); }
LumenVal lumen_le(LumenVal a, LumenVal b) { return lumen_bool(num_cmp(a, b) <= 0); }
LumenVal lumen_gt(LumenVal a, LumenVal b) { return lumen_bool(num_cmp(a, b) > 0); }
LumenVal lumen_ge(LumenVal a, LumenVal b) { return lumen_bool(num_cmp(a, b) >= 0); }

int lumen_truthy(LumenVal v) {
    if (lumen_is_bool(v)) return (int)(v & 1);
    if (lumen_is_nil(v))  return 0;
    lumen_die("condition must be a bool (strict truthiness)");
}

static int vals_eq(LumenVal a, LumenVal b) {
    /* Pointer-identity fast path (O2): the SAME heap object is always equal to
       itself (interned/repeated string keys hit this constantly). Pointers
       only - raw double bit-patterns must fall through so NaN stays unequal
       to itself, matching the interpreter. */
    if (lumen_is_ptr(a) && a == b) return 1;
    if (is_int(a) && is_int(b)) return a == b;
    if (is_double(a) || is_double(b)) {
        if ((is_double(a) || is_int(a)) && (is_double(b) || is_int(b)))
            return as_num(a) == as_num(b);
    }
    if (lumen_is_bool(a) && lumen_is_bool(b)) return (a & 1) == (b & 1);
    if (lumen_is_nil(a) && lumen_is_nil(b)) return 1;
    if (lumen_is_ptr(a) && lumen_is_ptr(b)) {
        LumenObj *oa = unbox_ptr(a), *ob = unbox_ptr(b);
        if (oa->kind == OBJ_STR && ob->kind == OBJ_STR)
            return str_cmp((LumenStr *)oa, (LumenStr *)ob) == 0;
        // Lists, maps, structs, functions, and buffers do not have value
        // equality in the interpreter. Pointer identity must not leak into
        // native equality or map/list membership.
        return 0;
    }
    return 0;
}
LumenVal lumen_eq(LumenVal a, LumenVal b) { return lumen_bool(vals_eq(a, b)); }
LumenVal lumen_ne(LumenVal a, LumenVal b) { return lumen_bool(!vals_eq(a, b)); }

static size_t val_hash(LumenVal v) {
    uint64_t h;
    // Hash canonicalization: an int and a float with the same numeric value must
    // hash (and compare) equal, so a whole-valued double is folded to its int64
    // form before hashing. Integer keys fast-path directly without floating-point ops.
    if (is_int(v)) {
        h = (uint64_t)lumen_to_int(v);
    } else if (is_double(v)) {
        double d = lumen_to_double(v);
        if (isfinite(d) && floor(d) == d && d >= -0x1p63 && d < 0x1p63) {
            int64_t iv = lumen_double_to_i64(d, "hash number out of range");
            h = (uint64_t)iv;
        } else {
            uint64_t bits;
            memcpy(&bits, &d, 8);
            h = bits;
        }
    } else if (lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_STR) {

        LumenStr *s = (LumenStr *)unbox_ptr(v);
        if (s->hash == 0) {
            uint64_t f = 1469598103934665603ull;
            for (size_t i = 0; i < s->len; i++) {
                f ^= (unsigned char)s->data[i];
                f *= 1099511628211ull;
            }
            s->hash = f;   /* memoized; never 0 (see LumenStr comment) */
        }
        h = s->hash;
    } else {

        h = (uint64_t)v;
    }

    h *= 0x9E3779B97F4A7C15ull;
    return (size_t)h;
}

static void fmt_double(double d, char *out, size_t cap) {
    // match the interpreter's spelling for non-finite values
    if (d != d) { snprintf(out, cap, "NaN"); return; }
    if (isinf(d)) { snprintf(out, cap, d < 0 ? "-inf" : "inf"); return; }

    if (isfinite(d) && floor(d) == d) {
        snprintf(out, cap, "%.1f", d);
        return;
    }

    char tmp[64];
    int prec = 17;
    for (int p = 1; p <= 17; p++) {
        snprintf(tmp, sizeof tmp, "%.*g", p, d);
        if (strtod(tmp, NULL) == d) { prec = p; break; }
    }

    if (strchr(tmp, 'e') || strchr(tmp, 'E')) {

        double ad = d < 0 ? -d : d;
        int exp10 = ad > 0.0 ? lumen_double_to_int(floor(log10(ad)), "float exponent out of range") : 0;
        int decimals = prec - 1 - exp10;
        if (decimals < 0) decimals = 0;
        if (decimals > 330) decimals = 330;
        snprintf(out, cap, "%.*f", decimals, d);

        char *dot = strchr(out, '.');
        if (dot) {
            char *end = out + strlen(out) - 1;
            while (end > dot + 1 && *end == '0') *end-- = 0;
        }
    } else {
        snprintf(out, cap, "%s", tmp);
    }
}

// Matches the interpreter's Value::REPR_DEPTH_LIMIT: deeper containers render
// as `...` instead of recursing, so printing a deeply nested value cannot
// overflow the native stack and both engines produce the same text.
#define LUMEN_REPR_DEPTH_LIMIT 64

static void print_val(LumenVal v, int top, int depth);

static void print_inner(LumenVal v, int depth) { print_val(v, 0, depth); }

static void print_val(LumenVal v, int top, int depth) {
    if (depth >= LUMEN_REPR_DEPTH_LIMIT) { printf("..."); return; }
    if (is_double(v) || v == LUMEN_CANON_NAN) {
        char nb[64];
        fmt_double(lumen_to_double(v), nb, sizeof nb);
        printf("%s", nb);
    } else if (is_int(v)) {
        printf("%lld", (long long)lumen_to_int(v));
    } else if (lumen_is_bool(v)) {
        printf(v & 1 ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        printf("nil");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr*)o;
            /* Write exactly s->len bytes: embedded NUL is a data byte (LB-09).
               FFI/text boundaries still go through lumen_cstr(). */
            if (!top) printf("\"");
            fwrite(s->data, 1, s->len, stdout);
            if (!top) printf("\"");
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList*)o;
            printf("[");
            for (size_t i = 0; i < l->len; i++) { if (i) printf(", "); print_inner(l->items[i], depth + 1); }
            printf("]");
        } else if (o->kind == OBJ_STRUCT) {
            LumenStruct *s = (LumenStruct*)o;
            printf("%s(", s->name);
            for (size_t i = 0; i < s->nfields; i++) {
                if (i) printf(", ");
                printf("%s: ", s->field_names[i]);
                print_inner(s->field_vals[i], depth + 1);
            }
            printf(")");
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap*)o;
            printf("{");
            for (size_t i = 0; i < m->len; i++) {
                if (i) printf(", ");
                print_inner(m->entries[i].key, depth + 1);
                printf(": ");
                print_inner(m->entries[i].val, depth + 1);
            }
            printf("}");
        } else if (o->kind == OBJ_FUNC) {
            printf("<fn>");
        }
    }
}

void lumen_print(LumenVal v) { print_val(v, 1, 0); printf("\n"); }

/* Multi-arg print(): each value at top-level, space-separated, one trailing
   newline  matching the interpreter's parts.join(" ") + newline. */
void lumen_print_part(LumenVal v) { print_val(v, 1, 0); }
void lumen_print_space(void) { printf(" "); }
void lumen_print_nl(void) { printf("\n"); }

/* Growable string buffer + a buffer-writing mirror of print_val, so str() of a
   list/map/struct/fn produces the SAME text print() shows. Both backends must
   agree: this matches the interpreter's Display (top-level unquoted strings,
   nested strings quoted via repr). */
typedef struct { char *p; size_t len, cap; } SBuf;
static void sb_need(SBuf *b, size_t extra) {
    size_t needed = lumen_size_add(lumen_size_add(b->len, extra, "string buffer too large"),
                                   1, "string buffer too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = xrealloc(b->p, b->cap);
    }
}
static void sb_puts_len(SBuf *b, const char *s, size_t n) {
    sb_need(b, n);
    memcpy(b->p + b->len, s, n);
    b->len += n;
    b->p[b->len] = 0;
}
static void sb_puts(SBuf *b, const char *s) {
    sb_puts_len(b, s, strlen(s));
}
static void sfmt_val(SBuf *b, LumenVal v, int top, int depth) {
    if (depth >= LUMEN_REPR_DEPTH_LIMIT) { sb_puts(b, "..."); return; }
    char nb[64];
    if (is_double(v)) {
        fmt_double(lumen_to_double(v), nb, sizeof nb);
        sb_puts(b, nb);
    } else if (is_int(v)) {
        snprintf(nb, sizeof nb, "%lld", (long long)lumen_to_int(v));
        sb_puts(b, nb);
    } else if (lumen_is_bool(v)) {
        sb_puts(b, (v & 1) ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        sb_puts(b, "nil");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            /* Exact bytes, no strlen roundtrip (LB-09). */
            if (top) { sb_puts_len(b, s->data, s->len); }
            else { sb_puts(b, "\""); sb_puts_len(b, s->data, s->len); sb_puts(b, "\""); }
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            sb_puts(b, "[");
            for (size_t i = 0; i < l->len; i++) { if (i) sb_puts(b, ", "); sfmt_val(b, l->items[i], 0, depth + 1); }
            sb_puts(b, "]");
        } else if (o->kind == OBJ_STRUCT) {
            LumenStruct *s = (LumenStruct *)o;
            sb_puts(b, s->name); sb_puts(b, "(");
            for (size_t i = 0; i < s->nfields; i++) {
                if (i) sb_puts(b, ", ");
                sb_puts(b, s->field_names[i]); sb_puts(b, ": ");
                sfmt_val(b, s->field_vals[i], 0, depth + 1);
            }
            sb_puts(b, ")");
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            sb_puts(b, "{");
            for (size_t i = 0; i < m->len; i++) {
                if (i) sb_puts(b, ", ");
                sfmt_val(b, m->entries[i].key, 0, depth + 1); sb_puts(b, ": "); sfmt_val(b, m->entries[i].val, 0, depth + 1);
            }
            sb_puts(b, "}");
        } else if (o->kind == OBJ_CBUF) {
            snprintf(nb, sizeof nb, "<cbuf %zu>", ((LumenCBuf *)o)->len);
            sb_puts(b, nb);
        } else if (o->kind == OBJ_FUNC) {
            sb_puts(b, "<fn>");
        }
    }
}
static LumenVal sfmt_str(LumenVal v) {
    SBuf b = {0};
    sb_need(&b, 0);
    b.p[0] = 0;
    sfmt_val(&b, v, 1, 0);
    LumenVal r = lumen_str_new_len(b.p, b.len);
    free(b.p);
    return r;
}

LumenVal lumen_to_str(LumenVal v) {
    char buf[512];
    if (is_double(v) || v == LUMEN_CANON_NAN) {
        fmt_double(lumen_to_double(v), buf, sizeof buf);
    } else if (is_int(v)) {
        snprintf(buf, sizeof buf, "%lld", (long long)lumen_to_int(v));
    } else if (lumen_is_bool(v)) {
        snprintf(buf, sizeof buf, "%s", (v & 1) ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        snprintf(buf, sizeof buf, "nil");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return v;
        if (o->kind == OBJ_CBUF) {
            snprintf(buf, sizeof buf, "<cbuf %zu>", ((LumenCBuf *)o)->len);
        } else {
            // list/map/struct/fn: format via the same logic as print_val so
            // str(x) == what print(x) shows. Build into a temp file-less buffer
            // by redirecting through sfmt_val (mirrors print_val exactly).
            return sfmt_str(v);
        }
    } else {
        buf[0] = 0;
    }
    return lumen_str_new(buf);
}

LumenVal lumen_to_int_val(LumenVal v) {
    if (is_int(v)) return v;
    // is_double() excludes the canonical NaN (it shares the QNAN tag space),
    // so we accept it explicitly and route via the saturating helper (NaN→0).
    if (is_double(v) || v == LUMEN_CANON_NAN)
        return lumen_from_int(lumen_double_to_i64_sat(lumen_to_double(v)));
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return lumen_from_int(strtoll(((LumenStr*)o)->data, NULL, 10));
    }
    lumen_die("int() bad arg");
}
LumenVal lumen_to_float_val(LumenVal v) {
    if (is_double(v)) return v;
    if (is_int(v)) return lumen_from_double((double)lumen_to_int(v));
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return lumen_from_double(strtod(((LumenStr*)o)->data, NULL));
    }
    lumen_die("float() bad arg");
}

// Checked return converters for the DLL export boundary. A dynamic Lumen body
// can return any value regardless of its declared signature; reinterpreting the
// raw word would silently hand C garbage. These validate first and die with a
// clear diagnostic on an incompatible value. i64 is strict; f64 also accepts an
// integer result and converts it, since that is a lossless numeric widening.
int64_t lumen_export_i64(LumenVal v) {
    if (!is_int(v)) lumen_die("export: function declared -> i64 returned a non-integer");
    return lumen_to_int(v);
}

double lumen_export_f64(LumenVal v) {
    if (is_double(v) || v == LUMEN_CANON_NAN) return lumen_to_double(v);
    if (is_int(v)) return (double)lumen_to_int(v);
    lumen_die("export: function declared -> f64 returned a non-number");
}

// Validate a managed string result and hand C an owned NUL-terminated copy.
// The copy is ordinary malloc memory, released with lumen_string_free; it is
// deliberately outside the GC so C ownership is unambiguous.
char *lumen_export_str(LumenVal v) {
    if (!lumen_is_ptr(v)) lumen_die("export: function declared -> str returned a non-string");
    LumenObj *o = unbox_ptr(v);
    if (o->kind != OBJ_STR) lumen_die("export: function declared -> str returned a non-string");
    LumenStr *s = (LumenStr *)o;
    char *p = xalloc(s->len + 1);
    memcpy(p, s->data, s->len);
    p[s->len] = '\0';
    return p;
}

void lumen_string_free(char *p) { xfree(p); }

int64_t lumen_export_ptr(LumenVal v) {
    if (!is_int(v)) lumen_die("export: function declared -> ptr returned a non-pointer");
    return lumen_to_int(v);
}

int64_t lumen_export_handle(LumenVal v) {
    if (!lumen_is_ptr(v)) lumen_die("export: function declared -> handle returned a non-managed value");
    if (!gc_isobj(unbox_ptr(v))) lumen_die("export: handle value is not a live managed object");
    size_t idx = lumen_handles_len;
    for (size_t i = 0; i < lumen_handles_len; i++) {
        if (!lumen_handles[i].used) { idx = i; break; }
    }
    if (idx == lumen_handles_len) {
        if (lumen_handles_len == lumen_handles_cap) {
            lumen_handles_cap = lumen_handles_cap ? lumen_handles_cap * 2 : 64;
            lumen_handles = xrealloc(lumen_handles, lumen_handles_cap * sizeof(LumenHandle));
            if (!lumen_handles) lumen_die("export: handle table out of memory");
        }
        lumen_handles_len++;
        lumen_handles[idx].gen = 0;
    }
    LumenHandle *h = &lumen_handles[idx];
    h->used = 1;
    h->val = v;
    return (int64_t)lumen_handle_token(idx, h->gen & LUMEN_HANDLE_GEN_MASK);
}

LumenVal lumen_handle_get(LumenVal hv) {
    int64_t tok = lumen_require_int(hv, "handle_get: handle is not an integer token");
    LumenHandle *h = lumen_handle_lookup((uint64_t)tok);
    if (!h) lumen_die("handle_get: invalid or released handle");
    return h->val;
}

int32_t lumen_handle_release(uint64_t token) {
    LumenHandle *h = lumen_handle_lookup(token);
    if (!h) return -1;
    h->used = 0;
    h->val = lumen_nil();
    h->gen = (h->gen + 1) & LUMEN_HANDLE_GEN_MASK;
    return 0;
}

LumenVal lumen_handle_release_val(LumenVal hv) {
    int64_t tok = lumen_require_int(hv, "handle_release: handle is not an integer token");
    return lumen_from_int(lumen_handle_release((uint64_t)tok));
}

// Error text for fallible exports. Cleared on a successful guarded call; set by
// the wrapper's catch path. The pointer stays valid until the next export call.
static char lumen_last_error_buf[512];
const char *lumen_last_error(void) { return lumen_last_error_buf; }
void lumen_clear_last_error(void) { lumen_last_error_buf[0] = '\0'; }
void lumen_store_last_error(LumenVal v) {
    if (!lumen_is_ptr(v)) { lumen_last_error_buf[0] = '\0'; return; }
    LumenObj *o = unbox_ptr(v);
    if (o->kind != OBJ_STR) { lumen_last_error_buf[0] = '\0'; return; }
    LumenStr *s = (LumenStr *)o;
    size_t n = s->len < sizeof(lumen_last_error_buf) - 1 ? s->len : sizeof(lumen_last_error_buf) - 1;
    memcpy(lumen_last_error_buf, s->data, n);
    lumen_last_error_buf[n] = '\0';
}

#include <math.h>
LumenVal lumen_math_sqrt(LumenVal v){ return lumen_from_double(sqrt(as_num(v))); }
LumenVal lumen_math_sin(LumenVal v){ return lumen_from_double(sin(as_num(v))); }
LumenVal lumen_math_cos(LumenVal v){ return lumen_from_double(cos(as_num(v))); }
LumenVal lumen_math_tan(LumenVal v){ return lumen_from_double(tan(as_num(v))); }
LumenVal lumen_math_abs(LumenVal v){ return lumen_from_double(fabs(as_num(v))); }
LumenVal lumen_math_floor(LumenVal v){ return lumen_from_double(floor(as_num(v))); }
LumenVal lumen_math_ceil(LumenVal v){ return lumen_from_double(ceil(as_num(v))); }
LumenVal lumen_math_pow(LumenVal a, LumenVal b){ return lumen_from_double(pow(as_num(a), as_num(b))); }
LumenVal lumen_math_log(LumenVal v){ return lumen_from_double(log(as_num(v))); }
LumenVal lumen_math_log10(LumenVal v){ return lumen_from_double(log10(as_num(v))); }
LumenVal lumen_math_exp(LumenVal v){ return lumen_from_double(exp(as_num(v))); }

LumenVal lumen_math_log2(LumenVal v){ return lumen_from_double(log2(as_num(v))); }
LumenVal lumen_math_cbrt(LumenVal v){ return lumen_from_double(cbrt(as_num(v))); }
LumenVal lumen_math_asin(LumenVal v){ return lumen_from_double(asin(as_num(v))); }
LumenVal lumen_math_acos(LumenVal v){ return lumen_from_double(acos(as_num(v))); }
LumenVal lumen_math_atan(LumenVal v){ return lumen_from_double(atan(as_num(v))); }
LumenVal lumen_math_atan2(LumenVal a, LumenVal b){ return lumen_from_double(atan2(as_num(a), as_num(b))); }
LumenVal lumen_math_sinh(LumenVal v){ return lumen_from_double(sinh(as_num(v))); }
LumenVal lumen_math_cosh(LumenVal v){ return lumen_from_double(cosh(as_num(v))); }
LumenVal lumen_math_tanh(LumenVal v){ return lumen_from_double(tanh(as_num(v))); }
LumenVal lumen_math_hypot(LumenVal a, LumenVal b){ return lumen_from_double(hypot(as_num(a), as_num(b))); }
LumenVal lumen_math_round(LumenVal v){ return lumen_from_double(round(as_num(v))); }
LumenVal lumen_math_trunc(LumenVal v){ return lumen_from_double(trunc(as_num(v))); }
LumenVal lumen_math_min(LumenVal a, LumenVal b){ double x=as_num(a), y=as_num(b); return lumen_from_double(x<y?x:y); }
LumenVal lumen_math_max(LumenVal a, LumenVal b){ double x=as_num(a), y=as_num(b); return lumen_from_double(x>y?x:y); }
LumenVal lumen_math_sign(LumenVal v){ double x=as_num(v); return lumen_from_double(x>0?1.0:(x<0?-1.0:0.0)); }
LumenVal lumen_math_deg(LumenVal v){ return lumen_from_double(as_num(v) * (180.0/3.14159265358979311600)); }
LumenVal lumen_math_rad(LumenVal v){ return lumen_from_double(as_num(v) * (3.14159265358979311600/180.0)); }
LumenVal lumen_math_isnan(LumenVal v){ double x=as_num(v); return lumen_bool(x != x); }
LumenVal lumen_math_isinf(LumenVal v){ double x=as_num(v); return lumen_bool(x > 1.7976931348623157e308 || x < -1.7976931348623157e308); }

LumenVal lumen_math_pi(void){ return lumen_from_double(3.14159265358979311600); }
LumenVal lumen_math_e(void){ return lumen_from_double(2.71828182845904509080); }
LumenVal lumen_math_tau(void){ return lumen_from_double(6.28318530717958623200); }
LumenVal lumen_math_inf(void){ return lumen_from_double(1.0/0.0); }

static int64_t lumen_num_to_i48(LumenVal v, const char *what) {
    return lumen_wrap48_bits((uint64_t)lumen_double_to_i64(as_num(v), what));
}

LumenVal lumen_math_gcd(LumenVal a, LumenVal b){
    int64_t x = lumen_num_to_i48(a, "gcd number out of range"); if (x < 0) x = -x;
    int64_t y = lumen_num_to_i48(b, "gcd number out of range"); if (y < 0) y = -y;
    while (y) { int64_t t = x % y; x = y; y = t; }
    return lumen_from_int(x);
}

LumenVal lumen_math_lcm(LumenVal a, LumenVal b){
    int64_t x = lumen_num_to_i48(a, "lcm number out of range"); if (x < 0) x = -x;
    int64_t y = lumen_num_to_i48(b, "lcm number out of range"); if (y < 0) y = -y;
    if (x == 0 || y == 0) return lumen_from_int(0);
    int64_t g = x, h = y; while (h) { int64_t t = g % h; g = h; h = t; }
    return lumen_from_int(lumen_wrap48_mul(x / g, y));
}

LumenVal lumen_math_factorial(LumenVal n){
    int64_t k = lumen_num_to_i48(n, "factorial number out of range");
    if (k < 0) return lumen_from_int(0);
    int64_t r = 1; for (int64_t i = 2; i <= k; i++) r = lumen_wrap48_mul(r, i);
    return lumen_from_int(r);
}

LumenVal lumen_math_fmod(LumenVal a, LumenVal b){ return lumen_from_double(fmod(as_num(a), as_num(b))); }
LumenVal lumen_math_copysign(LumenVal a, LumenVal b){ return lumen_from_double(copysign(as_num(a), as_num(b))); }
LumenVal lumen_math_log1p(LumenVal v){ return lumen_from_double(log1p(as_num(v))); }
LumenVal lumen_math_expm1(LumenVal v){ return lumen_from_double(expm1(as_num(v))); }
LumenVal lumen_math_isfinite(LumenVal v){ double x=as_num(v); return lumen_bool(x==x && x<1.7976931348623157e308 && x>-1.7976931348623157e308); }

const char *lumen_cstr(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return ((LumenStr*)o)->data;
    }
    return "";
}

static LumenCBuf *as_cbuf(LumenVal v, const char *who) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_CBUF) return (LumenCBuf *)o;
    }
    char m[64];
    snprintf(m, sizeof(m), "%s: expected a cbuf", who);
    lumen_die(m);
}

LumenVal lumen_cbuf(LumenVal size_v) {
    int64_t n = lumen_ffi_argint(size_v);
    if (n < 0) lumen_die("cbuf: size must be >= 0");
    LumenCBuf *b = xalloc(sizeof(LumenCBuf));
    gc_register(b);
    b->kind = OBJ_CBUF;
    b->rc = 1;
    b->len = (size_t)n;
    b->data = xalloc((size_t)n ? (size_t)n : 1);
    memset(b->data, 0, (size_t)n);
    return box_ptr(b);
}

LumenVal lumen_cbuf_addr(LumenVal v) {
    LumenCBuf *b = as_cbuf(v, "cbuf_addr");
    return lumen_from_int((int64_t)(intptr_t)b->data);
}

LumenVal lumen_cbuf_len(LumenVal v) {
    LumenCBuf *b = as_cbuf(v, "cbuf_len");
    return lumen_from_int((int64_t)b->len);
}

static void cbuf_check(LumenCBuf *b, int64_t off, size_t width, const char *who) {
    if (off < 0 || (size_t)off > b->len || width > b->len - (size_t)off) {
        char m[80];
        snprintf(m, sizeof(m), "%s: offset %lld out of bounds (size %zu)",
                 who, (long long)off, b->len);
        lumen_die(m);
    }
}

LumenVal lumen_cset_i8(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i8"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 1, "cset_i8"); int8_t x = (int8_t)lumen_ffi_argint(val);
    memcpy(b->data + off, &x, 1); return lumen_nil();
}
LumenVal lumen_cset_i16(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i16"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 2, "cset_i16"); int16_t x = (int16_t)lumen_ffi_argint(val);
    memcpy(b->data + off, &x, 2); return lumen_nil();
}
LumenVal lumen_cset_i32(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cset_i32"); int32_t x = (int32_t)lumen_ffi_argint(val);
    memcpy(b->data + off, &x, 4); return lumen_nil();
}
LumenVal lumen_cset_i64(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_i64"); int64_t x = lumen_ffi_argint(val);
    memcpy(b->data + off, &x, 8); return lumen_nil();
}
LumenVal lumen_cset_ptr(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_ptr"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_ptr"); int64_t x = lumen_ffi_argint(val);
    memcpy(b->data + off, &x, 8); return lumen_nil();
}
LumenVal lumen_cset_f32(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_f32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cset_f32");
    double d; int64_t bits = lumen_ffi_argdouble(val); memcpy(&d, &bits, 8);
    float f = (float)d; memcpy(b->data + off, &f, 4); return lumen_nil();
}
LumenVal lumen_cset_f64(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_f64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_f64");
    int64_t bits = lumen_ffi_argdouble(val); memcpy(b->data + off, &bits, 8);
    return lumen_nil();
}

LumenVal lumen_cget_i8(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i8"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 1, "cget_i8"); int8_t x; memcpy(&x, b->data + off, 1);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i16(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i16"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 2, "cget_i16"); int16_t x; memcpy(&x, b->data + off, 2);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i32(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cget_i32"); int32_t x; memcpy(&x, b->data + off, 4);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i64(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_i64"); int64_t x; memcpy(&x, b->data + off, 8);
    return lumen_from_int(x);
}
LumenVal lumen_cget_ptr(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_ptr"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_ptr"); int64_t x; memcpy(&x, b->data + off, 8);
    return lumen_from_int(x);
}
LumenVal lumen_cget_f32(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_f32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cget_f32"); float f; memcpy(&f, b->data + off, 4);
    return lumen_from_double((double)f);
}
LumenVal lumen_cget_f64(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_f64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_f64"); double d; memcpy(&d, b->data + off, 8);
    return lumen_from_double(d);
}

LumenVal lumen_peek_i64(LumenVal addr_v) {
    int64_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint(addr_v), 8);
    return lumen_from_int(x);
}
LumenVal lumen_poke_i64(LumenVal addr_v, LumenVal val) {
    int64_t x = lumen_ffi_argint(val);
    memcpy((void *)(intptr_t)lumen_ffi_argint(addr_v), &x, 8);
    return lumen_nil();
}
LumenVal lumen_peek_i32(LumenVal addr_v) {
    int32_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint(addr_v), 4);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_poke_i32(LumenVal addr_v, LumenVal val) {
    int32_t x = (int32_t)lumen_ffi_argint(val);
    memcpy((void *)(intptr_t)lumen_ffi_argint(addr_v), &x, 4);
    return lumen_nil();
}

LumenVal lumen_str_ptr(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return lumen_from_int((int64_t)(intptr_t)((LumenStr *)o)->data);
    }
    return lumen_from_int(0);
}

static int hexnib(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}
LumenVal lumen_guid(LumenVal s_v) {
    const char *s = lumen_cstr(s_v);

    unsigned char nib[32];
    int n = 0;
    for (const char *p = s; *p && n < 32; p++) {
        int h = hexnib(*p);
        if (h >= 0) nib[n++] = (unsigned char)h;
    }
    if (n != 32) lumen_die("guid: expected 32 hex digits");
    unsigned char b[16];
    for (int i = 0; i < 16; i++) b[i] = (unsigned char)((nib[i * 2] << 4) | nib[i * 2 + 1]);

    LumenCBuf *cb;
    LumenVal cbv = lumen_cbuf(lumen_from_int(16));
    cb = (LumenCBuf *)unbox_ptr(cbv);
    unsigned char *d = cb->data;
    d[0]=b[3]; d[1]=b[2]; d[2]=b[1]; d[3]=b[0];
    d[4]=b[5]; d[5]=b[4];
    d[6]=b[7]; d[7]=b[6];
    for (int i = 8; i < 16; i++) d[i] = b[i];
    return cbv;
}

LumenVal lumen_os_read(LumenVal path) {
    FILE *f = fopen(lumen_cstr(path), "rb");
    if (!f) return lumen_nil();
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return lumen_nil(); }
    long n = ftell(f);
    if (n < 0) { fclose(f); return lumen_nil(); }
    rewind(f);
    size_t file_len = (size_t)n;
    char *buf = xalloc(lumen_size_add(file_len, 1, "file too large"));
    size_t got = fread(buf, 1, file_len, f);
    fclose(f);
    buf[got] = '\0';
    LumenVal r = lumen_str_new_len(buf, got);
    xfree(buf);
    return r;
}

static LumenVal os_wmode(LumenVal path, LumenVal text, const char *mode) {
    FILE *f = fopen(lumen_cstr(path), mode);
    if (!f) return lumen_false();
    /* Write full bytes; internal strings may contain embedded NULs (LB-09). */
    size_t n = 0;
    const char *s = str_bytes(text, &n);
    size_t wrote = fwrite(s, 1, n, f);
    int ok = (fclose(f) == 0) && (wrote == n);
    return lumen_bool(ok);
}

LumenVal lumen_os_write(LumenVal path, LumenVal text) { return os_wmode(path, text, "wb"); }

LumenVal lumen_os_append(LumenVal path, LumenVal text) { return os_wmode(path, text, "ab"); }

LumenVal lumen_os_exists(LumenVal path) {
    struct stat st;
    return lumen_bool(stat(lumen_cstr(path), &st) == 0);
}

LumenVal lumen_os_is_file(LumenVal path) {
    struct stat st;
    if (stat(lumen_cstr(path), &st) != 0) return lumen_false();
    return lumen_bool((st.st_mode & S_IFMT) == S_IFREG);
}

LumenVal lumen_os_is_dir(LumenVal path) {
    struct stat st;
    if (stat(lumen_cstr(path), &st) != 0) return lumen_false();
    return lumen_bool((st.st_mode & S_IFMT) == S_IFDIR);
}

LumenVal lumen_os_remove(LumenVal path) { return lumen_bool(remove(lumen_cstr(path)) == 0); }

LumenVal lumen_os_rmdir(LumenVal path) { return lumen_bool(rmdir(lumen_cstr(path)) == 0); }

LumenVal lumen_os_rename(LumenVal from, LumenVal to) {
    return lumen_bool(rename(lumen_cstr(from), lumen_cstr(to)) == 0);
}

LumenVal lumen_os_mkdir(LumenVal path) {
#if defined(_WIN32)
    return lumen_bool(mkdir(lumen_cstr(path)) == 0);
#else
    return lumen_bool(mkdir(lumen_cstr(path), 0777) == 0);
#endif
}

static int os_cmpstr(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

LumenVal lumen_os_listdir(LumenVal path) {
    DIR *d = opendir(lumen_cstr(path));
    if (!d) return lumen_nil();
    char **names = NULL;
    size_t n = 0, cap = 0;
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        if (n == cap) {
            size_t needed = cap ? lumen_size_add(n, 1, "directory listing too large") : (size_t)8;
            cap = lumen_size_capacity(cap, needed);
            names = xrealloc(names, lumen_size_mul(cap, sizeof(char *), "directory listing too large"));
        }
        names[n] = xalloc(lumen_size_add(strlen(e->d_name), 1, "directory entry too long"));
        strcpy(names[n], e->d_name);
        n = lumen_size_add(n, 1, "directory listing too large");
    }
    closedir(d);
    if (n > 1) qsort(names, n, sizeof(char *), os_cmpstr);
    LumenVal list = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) { lumen_list_push(list, lumen_str_new(names[i])); xfree(names[i]); }
    free(names);
    return list;
}

LumenVal lumen_os_getenv(LumenVal name) {
    const char *v = getenv(lumen_cstr(name));
    return v ? lumen_str_new(v) : lumen_nil();
}

LumenVal lumen_os_setenv(LumenVal name, LumenVal val) {
    const char *k = lumen_cstr(name);
    const char *v = lumen_cstr(val);
    size_t n = lumen_size_add(lumen_size_add(strlen(k), strlen(v), "environment value too large"),
                              2, "environment value too large");
    char *buf = xalloc(n);
    snprintf(buf, n, "%s=%s", k, v);
    int rc = putenv(buf);
#ifdef _WIN32
    xfree(buf);
#endif
    return lumen_bool(rc == 0);
}

LumenVal lumen_os_cwd(void) {
    char buf[4096];
    if (getcwd(buf, sizeof(buf))) return lumen_str_new(buf);
    return lumen_nil();
}

LumenVal lumen_os_time(void) {
    return lumen_from_int((int64_t)time(NULL));
}

LumenVal lumen_os_clock(void) {
    return lumen_from_int((int64_t)clock() * 1000 / CLOCKS_PER_SEC);
}

LumenVal lumen_os_getpid(void) {
    return lumen_from_int((int64_t)getpid());
}

LumenVal lumen_os_sep(void) {
#ifdef _WIN32
    return lumen_str_new("\\");
#else
    return lumen_str_new("/");
#endif
}

LumenVal lumen_os_platform(void) {
#ifdef _WIN32
    return lumen_str_new("windows");
#elif defined(__APPLE__)
    return lumen_str_new("macos");
#else
    return lumen_str_new("linux");
#endif
}

LumenVal lumen_os_system(LumenVal cmd) {
    int rc = system(lumen_cstr(cmd));
#ifndef _WIN32

    if (rc != -1 && WIFEXITED(rc)) rc = WEXITSTATUS(rc);
#endif
    return lumen_from_int((int64_t)rc);
}

LumenVal lumen_os_exec(LumenVal cmd) {
    FILE *p = popen(lumen_cstr(cmd), "r");
    if (!p) return lumen_nil();
    size_t cap = 256, len = 0;
    char *buf = xalloc(cap);
    size_t n;
    char tmp[4096];
    while ((n = fread(tmp, 1, sizeof(tmp), p)) > 0) {
        size_t needed = lumen_size_add(lumen_size_add(len, n, "command output too large"),
                                       1, "command output too large");
        if (needed > cap) {
            cap = lumen_size_capacity(cap, needed);
            buf = xrealloc(buf, cap);
        }
        memcpy(buf + len, tmp, n);
        len = lumen_size_add(len, n, "command output too large");
    }
    buf[len] = '\0';
    pclose(p);
    LumenVal s = lumen_str_new_len(buf, len);
    xfree(buf);
    return s;
}

LumenVal lumen_os_exit(LumenVal code) {
    int c = is_int(code) ? lumen_i64_to_int(lumen_to_int(code), "exit code out of range") : 0;
    exit(c);
}

static int lumen_argc = 0;
static char **lumen_argv = NULL;
void lumen_set_args(int argc, char **argv) {
    lumen_argc = argc;
    lumen_argv = argv;
}

LumenVal lumen_os_args(void) {
    LumenVal list = lumen_list_new((int64_t)(lumen_argc > 0 ? lumen_argc : 1));
    for (int i = 0; i < lumen_argc; i++) {
        lumen_list_push(list, lumen_str_new(lumen_argv[i] ? lumen_argv[i] : ""));
    }
    return list;
}

/* net: Winsock2 TCP/UDP sockets mirroring src/net.rs. A socket is an int handle
 * (-1 = error). recv/recvfrom return text (or nil on error); recvfrom returns a
 * map {data, host, port}. Windows-only (matches interp). 
 * DO NOT TOUCH IF YOU DO NOT KNOW WHAT YOU ARE DOING!!!
 * DO NOT RENAME THE FUNCTIONS, THIS FUNCTIONS ARE NAMED LIKE THIS SPECFICALLY,
 * FOR COLLISION WITHIN OTHER FUNCTIONS!!!
 */

LumenVal lumen_map_new(void);
void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val);

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>

static int net_started = 0;
static void net_start(void) {
    if (!net_started) {
        WSADATA d;
        WSAStartup(MAKEWORD(2, 2), &d);
        net_started = 1;
    }
}

/* Fill a sockaddr_in for host:port. host "" = INADDR_ANY. Returns 1 on success. */
static int net_addr(const char *host, int port, struct sockaddr_in *sa) {
    memset(sa, 0, sizeof(*sa));
    sa->sin_family = AF_INET;
    sa->sin_port = htons((unsigned short)port);
    if (!host || !host[0]) {
        sa->sin_addr.s_addr = INADDR_ANY;
        return 1;
    }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || !res) return 0;
    struct sockaddr_in *r = (struct sockaddr_in *)res->ai_addr;
    sa->sin_addr = r->sin_addr;
    freeaddrinfo(res);
    return 1;
}

static LumenVal net_ipstr(struct in_addr a) {
    unsigned char *o = (unsigned char *)&a.s_addr;
    char buf[32];
    snprintf(buf, sizeof buf, "%u.%u.%u.%u", o[0], o[1], o[2], o[3]);
    return lumen_str_new(buf);
}

LumenVal lumen_net_listen(LumenVal host, LumenVal port) {
    net_start();
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return lumen_from_int(-1);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (char *)&one, sizeof one);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || bind(s, (struct sockaddr *)&sa, sizeof sa) == SOCKET_ERROR
        || listen(s, 128) == SOCKET_ERROR) {
        closesocket(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_accept(LumenVal sock) {
    SOCKET c = accept((SOCKET)lumen_to_int(sock), NULL, NULL);
    return lumen_from_int(c == INVALID_SOCKET ? -1 : (int64_t)c);
}

LumenVal lumen_net_connect(LumenVal host, LumenVal port) {
    net_start();
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return lumen_from_int(-1);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || connect(s, (struct sockaddr *)&sa, sizeof sa) == SOCKET_ERROR) {
        closesocket(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_udp(LumenVal host, LumenVal port) {
    net_start();
    SOCKET s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s == INVALID_SOCKET) return lumen_from_int(-1);
    const char *h = lumen_cstr(host);
    int p = (int)lumen_to_int(port);
    struct sockaddr_in sa;
    if (!net_addr(h, p, &sa)) { closesocket(s); return lumen_from_int(-1); }
    if ((h[0] || p != 0) && bind(s, (struct sockaddr *)&sa, sizeof sa) == SOCKET_ERROR) {
        closesocket(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_send(LumenVal sock, LumenVal data) {
    /* send() takes an explicit length: embedded NUL is data, not a terminator
       (LB-09). Only the socket API's int limit applies. */
    size_t slen = 0;
    const char *p = str_bytes(data, &slen);
    int chunk = slen > INT_MAX ? INT_MAX : (int)slen;
    int n = send((SOCKET)lumen_to_int(sock), p, chunk, 0);
    return lumen_from_int((int64_t)n);
}

static int net_recv_max(LumenVal max) {
    int64_t m = is_int(max) ? lumen_to_int(max) : 0;
    if (m < 0) m = 0;
    if (m > INT_MAX) m = INT_MAX;   /* (int)huge was wrapping negative -> clamped to 0 */
    return (int)m;
}

LumenVal lumen_net_recv(LumenVal sock, LumenVal max) {
    int m = net_recv_max(max);
    char *buf = xalloc(lumen_size_add((size_t)m, 1, "network buffer too large"));
    int n = recv((SOCKET)lumen_to_int(sock), buf, m, 0);
    if (n < 0) { xfree(buf); return lumen_nil(); }
    buf[n] = '\0';
    LumenVal r = lumen_str_new_len(buf, (size_t)n);
    xfree(buf);
    return r;
}

LumenVal lumen_net_sendto(LumenVal sock, LumenVal data, LumenVal host, LumenVal port) {
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)) return lumen_from_int(-1);
    size_t slen = 0;
    const char *p = str_bytes(data, &slen);
    int chunk = slen > INT_MAX ? INT_MAX : (int)slen;
    int n = sendto((SOCKET)lumen_to_int(sock), p, chunk, 0,
                   (struct sockaddr *)&sa, sizeof sa);
    return lumen_from_int((int64_t)n);
}

LumenVal lumen_net_recvfrom(LumenVal sock, LumenVal max) {
    int m = net_recv_max(max);
    char *buf = xalloc(lumen_size_add((size_t)m, 1, "network buffer too large"));
    struct sockaddr_in from;
    int flen = sizeof from;
    memset(&from, 0, sizeof from);
    int n = recvfrom((SOCKET)lumen_to_int(sock), buf, m, 0, (struct sockaddr *)&from, &flen);
    if (n < 0) { xfree(buf); return lumen_nil(); }
    buf[n] = '\0';
    LumenVal mp = lumen_map_new();
    lumen_map_set(mp, lumen_str_new("data"), lumen_str_new_len(buf, (size_t)n));
    lumen_map_set(mp, lumen_str_new("host"), net_ipstr(from.sin_addr));
    lumen_map_set(mp, lumen_str_new("port"), lumen_from_int((int64_t)ntohs(from.sin_port)));
    xfree(buf);
    return mp;
}

LumenVal lumen_net_close(LumenVal sock) {
    closesocket((SOCKET)lumen_to_int(sock));
    return lumen_nil();
}

LumenVal lumen_net_shutdown(LumenVal sock, LumenVal how) {
    return lumen_from_int((int64_t)shutdown((SOCKET)lumen_to_int(sock), (int)lumen_to_int(how)));
}

LumenVal lumen_net_set_timeout(LumenVal sock, LumenVal ms) {
    SOCKET s = (SOCKET)lumen_to_int(sock);
    DWORD t = (DWORD)lumen_to_int(ms);
    int r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&t, sizeof t);
    int r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (char *)&t, sizeof t);
    return lumen_from_int((r1 == 0 && r2 == 0) ? 0 : -1);
}

LumenVal lumen_net_set_blocking(LumenVal sock, LumenVal blocking) {
    u_long mode = lumen_to_int(blocking) ? 0 : 1;
    return lumen_from_int((int64_t)ioctlsocket((SOCKET)lumen_to_int(sock), (long)FIONBIO, &mode));
}

LumenVal lumen_net_set_opt(LumenVal sock, LumenVal name, LumenVal val) {
    SOCKET s = (SOCKET)lumen_to_int(sock);
    const char *n = lumen_cstr(name);
    int v = (int)lumen_to_int(val);
    int level = SOL_SOCKET, opt = -1;
    if (!strcmp(n, "reuseaddr")) opt = SO_REUSEADDR;
    else if (!strcmp(n, "keepalive")) opt = SO_KEEPALIVE;
    else if (!strcmp(n, "broadcast")) opt = SO_BROADCAST;
    else if (!strcmp(n, "sndbuf")) opt = SO_SNDBUF;
    else if (!strcmp(n, "rcvbuf")) opt = SO_RCVBUF;
    else if (!strcmp(n, "nodelay")) { level = IPPROTO_TCP; opt = TCP_NODELAY; }
    else return lumen_from_int(-1);
    return lumen_from_int((int64_t)setsockopt(s, level, opt, (char *)&v, sizeof v));
}

LumenVal lumen_net_poll(LumenVal sock, LumenVal ms) {
    SOCKET s = (SOCKET)lumen_to_int(sock);
    int64_t t = lumen_to_int(ms);
    fd_set rd, wr;
    FD_ZERO(&rd); FD_ZERO(&wr);
    FD_SET(s, &rd); FD_SET(s, &wr);
    struct timeval tv;
    tv.tv_sec = (long)(t / 1000);
    tv.tv_usec = (long)((t % 1000) * 1000);
    int r = select(0, &rd, &wr, NULL, t < 0 ? NULL : &tv);
    if (r < 0) return lumen_from_int(-1);
    int64_t mask = 0;
    if (FD_ISSET(s, &rd)) mask |= 1;
    if (FD_ISSET(s, &wr)) mask |= 2;
    return lumen_from_int(mask);
}

LumenVal lumen_net_resolve(LumenVal host) {
    net_start();
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), 0, &sa) || sa.sin_addr.s_addr == 0) return lumen_nil();
    return net_ipstr(sa.sin_addr);
}

LumenVal lumen_net_local_port(LumenVal sock) {
    struct sockaddr_in sa;
    int len = sizeof sa;
    if (getsockname((SOCKET)lumen_to_int(sock), (struct sockaddr *)&sa, &len) == SOCKET_ERROR)
        return lumen_from_int(-1);
    return lumen_from_int((int64_t)ntohs(sa.sin_port));
}

LumenVal lumen_net_errno(void) { return lumen_from_int((int64_t)WSAGetLastError()); }
#else
static LumenVal net_unsupported(void) {
    lumen_raise(lumen_str_new("net: only supported on Windows"));
    return lumen_nil();
}
LumenVal lumen_net_listen(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_accept(LumenVal a) { (void)a; return net_unsupported(); }
LumenVal lumen_net_connect(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_udp(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_send(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_recv(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_sendto(LumenVal a, LumenVal b, LumenVal c, LumenVal d) { (void)a; (void)b; (void)c; (void)d; return net_unsupported(); }
LumenVal lumen_net_recvfrom(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_close(LumenVal a) { (void)a; return net_unsupported(); }
LumenVal lumen_net_shutdown(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_set_timeout(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_set_blocking(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_set_opt(LumenVal a, LumenVal b, LumenVal c) { (void)a; (void)b; (void)c; return net_unsupported(); }
LumenVal lumen_net_poll(LumenVal a, LumenVal b) { (void)a; (void)b; return net_unsupported(); }
LumenVal lumen_net_resolve(LumenVal a) { (void)a; return net_unsupported(); }
LumenVal lumen_net_local_port(LumenVal a) { (void)a; return net_unsupported(); }
LumenVal lumen_net_errno(void) { return net_unsupported(); }
#endif

static uint64_t lumen_rng_state = 0x9E3779B97F4A7C15ull;
static uint64_t lumen_splitmix64(void) {
    lumen_rng_state += 0x9E3779B97F4A7C15ull;
    uint64_t z = lumen_rng_state;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
    return z ^ (z >> 31);
}

LumenVal lumen_rand_seed(LumenVal n) {
    lumen_rng_state = (uint64_t)(is_int(n) ? lumen_to_int(n) : 0);
    return lumen_nil();
}

LumenVal lumen_rand_int(LumenVal lov, LumenVal hiv) {
    int64_t lo = is_int(lov) ? lumen_to_int(lov) : 0;
    int64_t hi = is_int(hiv) ? lumen_to_int(hiv) : 0;
    if (hi < lo) return lumen_from_int(lo);
    /* (uint64_t)hi - (uint64_t)lo does the subtraction in unsigned (well-
       defined wraparound); the old (uint64_t)(hi - lo) was signed UB for
       ranges like [INT64_MIN, INT64_MAX]. When the span covers the full
       uint64 range span + 1 would wrap to 0 (modulo-by-zero UB), so use the
       raw 64-bit draw in that one case. */
    uint64_t span = (uint64_t)hi - (uint64_t)lo;
    uint64_t r = (span == UINT64_MAX) ? lumen_splitmix64()
                                      : lumen_splitmix64() % (span + 1ull);
    return lumen_from_int(lo + (int64_t)r);
}

LumenVal lumen_rand_float(void) {
    uint64_t r = lumen_splitmix64() >> 11;
    return lumen_from_double((double)r / 9007199254740992.0 );
}

LumenVal lumen_time_now(void) {
#ifdef _WIN32
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER ticks;
    ticks.LowPart = ft.dwLowDateTime;
    ticks.HighPart = ft.dwHighDateTime;
    const uint64_t unix_epoch_100ns = UINT64_C(116444736000000000);
    if (ticks.QuadPart < unix_epoch_100ns) return lumen_from_int(0);
    return lumen_from_int((int64_t)((ticks.QuadPart - unix_epoch_100ns) / 10000));
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return lumen_from_int((int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
#endif
}

LumenVal lumen_time_format(LumenVal secs) {
    time_t t = (time_t)lumen_double_to_i64(as_num(secs), "time value out of range");
    struct tm tmv = {0};
#ifdef _WIN32
    if (gmtime_s(&tmv, &t) != 0) lumen_die("time value out of range");
#else
    if (!gmtime_r(&t, &tmv)) lumen_die("time value out of range");
#endif
    char buf[32];
    strftime(buf, sizeof buf, "%Y-%m-%d %H:%M:%S", &tmv);
    return lumen_str_new(buf);
}

LumenVal lumen_time_sleep(LumenVal ms) {
    int64_t m = lumen_double_to_i64(as_num(ms), "sleep duration out of range");
    if (m > 0) {
#ifdef _WIN32
        Sleep((unsigned long)m);
#else
        struct timespec req;
        req.tv_sec = m / 1000;
        req.tv_nsec = (m % 1000) * 1000000L;
        nanosleep(&req, NULL);
#endif
    }
    return lumen_nil();
}

LumenVal lumen_map_new(void);
void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val);

typedef struct { char *p; size_t len, cap; } JBuf;
static void jb_init(JBuf *b) { b->cap = 64; b->len = 0; b->p = xalloc(b->cap); b->p[0] = 0; }
static void jb_putc(JBuf *b, char c) {
    size_t needed = lumen_size_add(b->len, 2, "json output too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = xrealloc(b->p, b->cap);
    }
    b->p[b->len] = c;
    b->len = lumen_size_add(b->len, 1, "json output too large");
    b->p[b->len] = 0;
}
static void jb_puts(JBuf *b, const char *s) {
    size_t n = strlen(s);
    size_t needed = lumen_size_add(lumen_size_add(b->len, n, "json output too large"),
                                   1, "json output too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = xrealloc(b->p, b->cap);
    }
    memcpy(b->p + b->len, s, n);
    b->len = lumen_size_add(b->len, n, "json output too large");
    b->p[b->len] = 0;
}

static void jb_putstr_len(JBuf *b, const char *s, size_t n) {
    jb_putc(b, '"');
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"') { jb_puts(b, "\\\""); }
        else if (c == '\\') { jb_puts(b, "\\\\"); }
        else if (c == '\n') { jb_puts(b, "\\n"); }
        else if (c == '\t') { jb_puts(b, "\\t"); }
        else if (c == 13) { jb_puts(b, "\\" "r"); }
        else if (c == '\b') { jb_puts(b, "\\b"); }
        else if (c == '\f') { jb_puts(b, "\\f"); }
        else if (c < 0x20) { char u[8]; snprintf(u, sizeof u, "\\u%04x", c); jb_puts(b, u); }
        else { jb_putc(b, (char)c); }
    }
    jb_putc(b, '"');
}

static void jb_putstr(JBuf *b, const char *s) {
    jb_putstr_len(b, s, strlen(s));
}

static void json_write(JBuf *b, LumenVal v, int depth) {
    // JSON has no truncation marker; a value nested past this bound is not
    // representable in any practical document. Fail cleanly instead of
    // overflowing the native stack on hostile input (P3-07).
    if (depth > 512) lumen_die("json: value nesting too deep");
    char num[512];
    if (is_int(v)) {
        snprintf(num, sizeof num, "%lld", (long long)lumen_to_int(v));
        jb_puts(b, num);
    } else if (is_double(v)) {
        fmt_double(lumen_to_double(v), num, sizeof num);
        jb_puts(b, num);
    } else if (lumen_is_bool(v)) {
        jb_puts(b, (v & 1) ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        jb_puts(b, "null");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            jb_putstr_len(b, s->data, s->len);
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            jb_putc(b, '[');
            for (size_t i = 0; i < l->len; i++) { if (i) jb_putc(b, ','); json_write(b, l->items[i], depth + 1); }
            jb_putc(b, ']');
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            jb_putc(b, '{');
            for (size_t i = 0; i < m->len; i++) {
                if (i) jb_putc(b, ',');

                LumenVal ks = lumen_to_str(m->entries[i].key);
                LumenStr *kstr = unbox_ptr(ks);
                jb_putstr_len(b, kstr->data, kstr->len);
                jb_putc(b, ':');
                json_write(b, m->entries[i].val, depth + 1);
            }
            jb_putc(b, '}');
        } else {
            jb_puts(b, "null");
        }
    } else {
        jb_puts(b, "null");
    }
}

LumenVal lumen_json_stringify(LumenVal v) {
    JBuf b; jb_init(&b);
    json_write(&b, v, 0);
    LumenVal s = lumen_str_new_len(b.p, b.len);
    xfree(b.p);
    return s;
}

typedef struct { const char *s; int ok; } JP;
static void jp_ws(JP *p) {
    while (*p->s == ' ' || *p->s == '\t' || *p->s == '\n' || *p->s == (char)13) p->s++;
}
static LumenVal jp_value(JP *p);

static LumenVal jp_string(JP *p) {

    p->s++;
    JBuf b; jb_init(&b);
    while (*p->s && *p->s != '"') {
        char c = *p->s++;
        if (c == '\\') {
            char e = *p->s++;
            switch (e) {
                case '"': jb_putc(&b, '"'); break;
                case '\\': jb_putc(&b, '\\'); break;
                case '/': jb_putc(&b, '/'); break;
                case 'n': jb_putc(&b, '\n'); break;
                case 't': jb_putc(&b, '\t'); break;
                case 'r': jb_putc(&b, (char)13); break;
                case 'b': jb_putc(&b, '\b'); break;
                case 'f': jb_putc(&b, '\f'); break;
                case 'u': {

                    char hex[5] = {0};
                    for (int i = 0; i < 4; i++) {
                        char c = p->s[i];
                        if (!c) { p->ok = 0; xfree(b.p); return lumen_nil(); }
                        hex[i] = c;
                    }
                    p->s += 4;
                    unsigned cp = (unsigned)strtoul(hex, NULL, 16);
                    if (cp < 0x80) jb_putc(&b, (char)cp);
                    else if (cp < 0x800) {
                        jb_putc(&b, (char)(0xC0 | (cp >> 6)));
                        jb_putc(&b, (char)(0x80 | (cp & 0x3F)));
                    } else {
                        jb_putc(&b, (char)(0xE0 | (cp >> 12)));
                        jb_putc(&b, (char)(0x80 | ((cp >> 6) & 0x3F)));
                        jb_putc(&b, (char)(0x80 | (cp & 0x3F)));
                    }
                    break;
                }
                default: jb_putc(&b, e); break;
            }
        } else {
            jb_putc(&b, c);
        }
    }
    if (*p->s != '"') { p->ok = 0; xfree(b.p); return lumen_nil(); }
    p->s++;
    LumenVal s = lumen_str_new_len(b.p, b.len); // \u0000 survives (LB-09)
    xfree(b.p);
    return s;
}

static LumenVal jp_number(JP *p) {
    const char *start = p->s;
    int is_float = 0;
    if (*p->s == '-') p->s++;
    while ((*p->s >= '0' && *p->s <= '9')) p->s++;
    if (*p->s == '.') { is_float = 1; p->s++; while (*p->s >= '0' && *p->s <= '9') p->s++; }
    if (*p->s == 'e' || *p->s == 'E') {
        is_float = 1; p->s++;
        if (*p->s == '+' || *p->s == '-') p->s++;
        while (*p->s >= '0' && *p->s <= '9') p->s++;
    }
    char tmp[64];
    size_t n = (size_t)(p->s - start);
    if (n >= sizeof tmp) n = sizeof tmp - 1;
    memcpy(tmp, start, n); tmp[n] = 0;
    if (is_float) return lumen_from_double(strtod(tmp, NULL));
    return lumen_from_int((int64_t)strtoll(tmp, NULL, 10));
}

static LumenVal jp_array(JP *p) {
    p->s++;
    LumenVal list = lumen_list_new(4);
    jp_ws(p);
    if (*p->s == ']') { p->s++; return list; }
    for (;;) {
        LumenVal el = jp_value(p);
        if (!p->ok) return lumen_nil();
        lumen_list_push(list, el);
        jp_ws(p);
        if (*p->s == ',') { p->s++; jp_ws(p); continue; }
        if (*p->s == ']') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return list;
}

static LumenVal jp_object(JP *p) {
    p->s++;
    LumenVal map = lumen_map_new();
    jp_ws(p);
    if (*p->s == '}') { p->s++; return map; }
    for (;;) {
        jp_ws(p);
        if (*p->s != '"') { p->ok = 0; return lumen_nil(); }
        LumenVal key = jp_string(p);
        if (!p->ok) return lumen_nil();
        jp_ws(p);
        if (*p->s != ':') { p->ok = 0; return lumen_nil(); }
        p->s++;
        LumenVal val = jp_value(p);
        if (!p->ok) return lumen_nil();
        lumen_map_set(map, key, val);
        jp_ws(p);
        if (*p->s == ',') { p->s++; continue; }
        if (*p->s == '}') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return map;
}

static LumenVal jp_value(JP *p) {
    jp_ws(p);
    char c = *p->s;
    if (c == '"') return jp_string(p);
    if (c == '{') return jp_object(p);
    if (c == '[') return jp_array(p);
    if (c == '-' || (c >= '0' && c <= '9')) return jp_number(p);
    if (strncmp(p->s, "true", 4) == 0)  { p->s += 4; return lumen_bool(1); }
    if (strncmp(p->s, "false", 5) == 0) { p->s += 5; return lumen_bool(0); }
    if (strncmp(p->s, "null", 4) == 0)  { p->s += 4; return lumen_nil(); }
    p->ok = 0;
    return lumen_nil();
}

LumenVal lumen_json_parse(LumenVal sv) {
    JP p = { lumen_cstr(sv), 1 };
    LumenVal v = jp_value(&p);
    if (!p.ok) return lumen_nil();
    jp_ws(&p);
    if (*p.s != 0) return lumen_nil();
    return v;
}

int64_t lumen_ffi_argint(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    if (lumen_is_bool(v)) return (v & 1);
    if (lumen_is_nil(v)) return 0;
    if (is_double(v)) return lumen_double_to_i64(lumen_to_double(v), "FFI integer argument out of range");
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);

        if (o->kind == OBJ_CBUF) return (int64_t)(intptr_t)((LumenCBuf *)o)->data;
        return (int64_t)(intptr_t)lumen_cstr(v);
    }
    return 0;
}

int64_t lumen_ffi_argdouble(LumenVal v) {
    // FFI float arg: coerce any numeric Lumen value to a double, then return its
    // raw bits so the caller/asm can place it in an xmm register unchanged.
    double d;
    if (is_double(v)) d = lumen_to_double(v);
    else if (is_int(v)) d = (double)lumen_to_int(v);
    else if (lumen_is_bool(v)) d = (double)(v & 1);
    else d = 0.0;
    int64_t bits;
    memcpy(&bits, &d, 8);
    return bits;
}

int64_t lumen_ffi_argf32(LumenVal v) {
    double d;
    if (is_double(v)) d = lumen_to_double(v);
    else if (is_int(v)) d = (double)lumen_to_int(v);
    else if (lumen_is_bool(v)) d = (double)(v & 1);
    else d = 0.0;
    float f = (float)d;
    uint32_t bits;
    memcpy(&bits, &f, sizeof bits);
    return (int64_t)bits;
}

#if defined(__GNUC__) || defined(__clang__)
// Win64 COM call trampoline. Marshals a flat int64 arg array into the Microsoft
// x64 calling convention to invoke a virtual method by raw function pointer:
//   - obj is passed as the implicit `this` in the first integer slot (rcx),
//   - the first 3 user args go in rdx/r8/r9 (mirrored into xmm1-3 in case the
//     callee expects floating-point), and any beyond that are spilled to the
//     stack above the 32-byte shadow space, keeping rsp 16-byte aligned,
//   - integer return comes back in rax; the xmm0 return is copied out via out_xmm
//     so the C caller can reinterpret it as a double when needed.
extern int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm);
__asm__(
    ".globl lumen_com_trampoline\n"
    "lumen_com_trampoline:\n"

    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rsi\n"
    "    pushq %rdi\n"
    "    pushq %rbx\n"
    "    movq %rcx, %rax\n"
    "    movq %rdx, %rsi\n"
    "    movq %r8, %rbx\n"
    "    movq %r9, %rdi\n"
    "    movq 48(%rbp), %r10\n"
    "    pushq %r10\n"

    "    movq %rbx, %r11\n"
    "    subq $3, %r11\n"
    "    jg 1f\n"
    "    xorq %r11, %r11\n"
    "1:  leaq 32(,%r11,8), %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    andq $-16, %rsp\n"

    "    movq $3, %r10\n"
    "2:  cmpq %rbx, %r10\n"
    "    jge 3f\n"
    "    movq (%rdi,%r10,8), %r11\n"
    "    leaq -3(%r10), %rcx\n"
    "    movq %r11, 32(%rsp,%rcx,8)\n"
    "    incq %r10\n"
    "    jmp 2b\n"
    "3:\n"

    "    movq %rsi, %rcx\n"
    "    cmpq $1, %rbx\n"
    "    jl 9f\n"
    "    movq (%rdi), %rdx\n"
    "    movq (%rdi), %xmm1\n"
    "    cmpq $2, %rbx\n"
    "    jl 9f\n"
    "    movq 8(%rdi), %r8\n"
    "    movq 8(%rdi), %xmm2\n"
    "    cmpq $3, %rbx\n"
    "    jl 9f\n"
    "    movq 16(%rdi), %r9\n"
    "    movq 16(%rdi), %xmm3\n"
    "9:  call *%rax\n"

    "    leaq -32(%rbp), %rsp\n"
    "    popq %r10\n"
    "    movq %xmm0, (%r10)\n"
    "    popq %rbx\n"
    "    popq %rdi\n"
    "    popq %rsi\n"
    "    popq %rbp\n"
    "    ret\n"
);
#endif

LumenVal lumen_com_vcall(LumenVal obj_v, LumenVal slot_v, LumenVal args_v, LumenVal retkind_v) {
    void *obj = (void *)(intptr_t)lumen_ffi_argint(obj_v);
    int64_t slot = lumen_ffi_argint(slot_v);
    int64_t retkind = lumen_ffi_argint(retkind_v);
    if (!obj) lumen_die("vcall: null object");
    if (slot < 0) lumen_die("vcall: negative slot");
    /* The slot indexes a COM vtable we did not allocate, so we cannot know its
       true length. Cap to a generous bound (vtables almost never exceed a few
       hundred slots) to keep a hostile/huge slot from reading arbitrary memory. */
    if (slot > 4096) lumen_die("vcall: slot out of range");

    const int64_t *args = NULL;
    int64_t nargs = 0;
    if (lumen_is_ptr(args_v)) {
        LumenObj *o = unbox_ptr(args_v);
        if (o->kind == OBJ_CBUF) {
            LumenCBuf *b = (LumenCBuf *)o;
            if (b->len % 8 != 0) lumen_die("vcall: argument buffer length not a multiple of 8");
            args = (const int64_t *)b->data;
            nargs = (int64_t)(b->len / 8);
        }
    }
    // A COM object's first word points to its vtable; the method lives at [slot].
    void *vtbl = *(void **)obj;
    void *fnptr = ((void **)vtbl)[slot];

    int64_t out_xmm = 0;
    int64_t rax = lumen_com_trampoline(fnptr, obj, nargs, args, &out_xmm);
    if (retkind == 1) {
        double d;
        memcpy(&d, &out_xmm, 8);
        return lumen_from_double(d);
    }
    return lumen_from_int(rax);
}

LumenVal lumen_list_pop(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    if (l->len == 0) { lumen_die("pop from empty list"); }
    return l->items[--l->len];
}
void lumen_list_insert(LumenVal lst, int64_t idx, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    if (idx < 0 || (size_t)idx > l->len) { lumen_die("insert index out of range"); }
    if (l->len == l->cap) {
        if (l->cap > SIZE_MAX / 2) lumen_die("list too large");
        size_t ncap = l->cap * 2;
        if (l->rc == ARENA_RC) {
            LumenVal *ni = arena_alloc(lumen_size_mul(ncap, sizeof(LumenVal), "list too large"));
            memcpy(ni, l->items, l->len * sizeof(LumenVal));
            l->items = ni;
        } else {
            l->items = xrealloc(l->items, lumen_size_mul(ncap, sizeof(LumenVal), "list too large"));
        }
        l->cap = ncap;
    }
    for (size_t i = l->len; i > (size_t)idx; i--) l->items[i] = l->items[i-1];
    l->items[idx] = v;
    l->len++;
}
LumenVal lumen_list_contains(LumenVal lst, LumenVal v);

LumenVal lumen_sum(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    int all_int = 1;
    for (size_t i = 0; i < l->len; i++) if (!is_int(l->items[i])) { all_int = 0; break; }
    if (all_int) {
        int64_t s = 0;
        for (size_t i = 0; i < l->len; i++) s = lumen_wrap48_add(s, lumen_to_int(l->items[i]));
        return lumen_from_int(s);
    }
    double s = 0;
    for (size_t i = 0; i < l->len; i++) s += as_num(l->items[i]);
    return lumen_from_double(s);
}
LumenVal lumen_min(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    if (l->len == 0) { lumen_die("min of empty list"); }
    LumenVal best = l->items[0];
    for (size_t i = 1; i < l->len; i++)
        if (as_num(l->items[i]) < as_num(best)) best = l->items[i];
    return best;
}
LumenVal lumen_max(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    if (l->len == 0) { lumen_die("max of empty list"); }
    LumenVal best = l->items[0];
    for (size_t i = 1; i < l->len; i++)
        if (as_num(l->items[i]) > as_num(best)) best = l->items[i];
    return best;
}
LumenVal lumen_abs(LumenVal v) {
    if (is_int(v)) {
        int64_t n = lumen_to_int(v);
        return lumen_from_int(n < 0 ? lumen_wrap48_neg(n) : n);
    }
    return lumen_from_double(fabs(as_num(v)));
}

LumenVal lumen_round(LumenVal v) {
    if (is_int(v)) return v;
    // round() returns an int. Saturate inf/-inf to i64_MAX/MIN, NaN to 0;
    // matches interp. No abort (was "round result out of range").
    return lumen_from_int(lumen_double_to_i64_sat(round(as_num(v))));
}

void lumen_assert(LumenVal cond) {
    if (!lumen_truthy(cond)) { lumen_die("assertion failed"); }
}

LumenVal lumen_type(LumenVal v) {
    const char *t;
    if (is_double(v)) t = "f64";
    else if (is_int(v)) t = "i64";
    else if (lumen_is_bool(v)) t = "bool";
    else if (lumen_is_nil(v)) t = "nil";
    else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        t = o->kind == OBJ_STR ? "str" : o->kind == OBJ_LIST ? "list" : o->kind == OBJ_MAP ? "map" : o->kind == OBJ_FUNC ? "fn" : o->kind == OBJ_CBUF ? "cbuf" : "struct";
    } else t = "unknown";
    return lumen_str_new(t);
}

static LumenStr *as_str(LumenVal v) {
    if (lumen_is_ptr(v)) { LumenObj *o = unbox_ptr(v); if (o->kind == OBJ_STR) return (LumenStr*)o; }
    lumen_die("expected a string");
}

/* Raw bytes of a Lumen string value (LB-09): exact-length path for runtime
   helpers. FFI callers keep using lumen_cstr(), which stays NUL-terminated. */
static const char *str_bytes(LumenVal v, size_t *len_out) {
    LumenStr *s = as_str(v);
    *len_out = s->len;
    return s->data;
}

LumenVal lumen_str_upper(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) if (rs->data[i] >= 'a' && rs->data[i] <= 'z') rs->data[i] -= 32;
    return r;
}
LumenVal lumen_str_lower(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) if (rs->data[i] >= 'A' && rs->data[i] <= 'Z') rs->data[i] += 32;
    return r;
}

static int is_wsch(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r';
}
LumenVal lumen_str_trim(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (a < b && is_wsch(s->data[a])) a++;
    while (b > a && is_wsch(s->data[b-1])) b--;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

LumenVal lumen_str_starts_with(LumenVal v, LumenVal pre) {
    LumenStr *s = as_str(v); LumenStr *p = as_str(pre);
    if (p->len > s->len) return lumen_false();
    return lumen_bool(memcmp(s->data, p->data, p->len) == 0);
}

LumenVal lumen_str_ends_with(LumenVal v, LumenVal suf) {
    LumenStr *s = as_str(v); LumenStr *p = as_str(suf);
    if (p->len > s->len) return lumen_false();
    return lumen_bool(memcmp(s->data + (s->len - p->len), p->data, p->len) == 0);
}
int lumen_str_contains_b(LumenVal hay, LumenVal needle) {
    LumenStr *h = as_str(hay), *n = as_str(needle);
    if (n->len == 0) return 1;
    return sfind(h->data, h->len, 0, n->data, n->len) != (size_t)-1;
}
LumenVal lumen_str_contains(LumenVal hay, LumenVal needle) {
    return lumen_bool(lumen_str_contains_b(hay, needle));
}

LumenVal lumen_str_split(LumenVal v, LumenVal sepv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = as_str(sepv);
    LumenVal out = lumen_list_new(4);
    if (sep->len == 0) {
        lumen_list_push(out, lumen_str_new_len(s->data, s->len));
        return out;
    }
    size_t start = 0;
    for (;;) {
        size_t p = sfind(s->data, s->len, start, sep->data, sep->len);
        if (p == (size_t)-1) break;
        lumen_list_push(out, lumen_str_new_len(s->data + start, p - start));
        start = p + sep->len;
    }
    lumen_list_push(out, lumen_str_new_len(s->data + start, s->len - start));
    return out;
}

LumenVal lumen_str_find(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = as_str(subv);
    if (sub->len == 0) return lumen_from_int(0);
    size_t p = sfind(s->data, s->len, 0, sub->data, sub->len);
    if (p == (size_t)-1) return lumen_from_int(-1);
    return lumen_from_int((int64_t)p);
}

LumenVal lumen_str_lstrip(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (a < b && is_wsch(s->data[a])) a++;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

LumenVal lumen_str_rstrip(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (b > a && is_wsch(s->data[b-1])) b--;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

LumenVal lumen_str_replace(LumenVal v, LumenVal oldv, LumenVal newv) {
    LumenStr *s = as_str(v);
    LumenStr *o = as_str(oldv);
    LumenStr *n = as_str(newv);
    if (o->len == 0) return lumen_str_new_len(s->data, s->len);

    size_t count = 0;
    size_t pos = 0;
    for (;;) {
        size_t q = sfind(s->data, s->len, pos, o->data, o->len);
        if (q == (size_t)-1) break;
        count++;
        pos = q + o->len;
    }
    if (count == 0) return lumen_str_new_len(s->data, s->len);
    size_t total;
    if (n->len >= o->len) {
        size_t delta = n->len - o->len;
        size_t extra = lumen_size_mul(count, delta, "replacement too large");
        total = lumen_size_add(s->len, extra, "replacement too large");
    } else {
        size_t delta = o->len - n->len;
        size_t shrink = lumen_size_mul(count, delta, "replacement too large");
        if (shrink > s->len) lumen_die("replacement size underflow");
        total = s->len - shrink;
    }
    char *buf = xalloc(lumen_size_add(total, 1, "replacement too large"));
    size_t wpos = 0;
    size_t start = 0;
    for (;;) {
        size_t q = sfind(s->data, s->len, start, o->data, o->len);
        if (q == (size_t)-1) break;
        size_t seg = q - start;
        memcpy(buf + wpos, s->data + start, seg); wpos += seg;
        memcpy(buf + wpos, n->data, n->len); wpos += n->len;
        start = q + o->len;
    }

    size_t rest = s->len - start;
    memcpy(buf + wpos, s->data + start, rest); wpos += rest;
    LumenVal r = lumen_str_new_len(buf, wpos);
    xfree(buf);
    return r;
}

LumenVal lumen_str_repeat(LumenVal v, LumenVal nv) {
    LumenStr *s = as_str(v);
    int64_t n = lumen_to_int(nv);
    if (n < 0) n = 0;
    size_t count = (size_t)n;
    size_t total = lumen_size_mul(s->len, count, "repeated string too large");
    char *buf = xalloc(lumen_size_add(total, 1, "repeated string too large"));
    if (s->len) for (size_t i = 0; i < count; i++) memcpy(buf + i * s->len, s->data, s->len);
    LumenVal r = lumen_str_new_len(buf, total);
    xfree(buf);
    return r;
}

LumenVal lumen_str_title(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    int at_word_start = 1;
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        int is_ws = is_wsch((char)b);
        if (at_word_start) {
            if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32);
        } else {
            if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32);
        }
        at_word_start = is_ws;
    }
    return r;
}

// Uppercase the first char, lowercase the rest (Python str.capitalize).
LumenVal lumen_str_capitalize(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        if (i == 0) { if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32); }
        else { if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32); }
    }
    return r;
}

// Swap the case of every ASCII letter.
LumenVal lumen_str_swapcase(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32);
        else if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32);
    }
    return r;
}

// Count non-overlapping occurrences of sub (Python str.count). Empty sub -> 0.
LumenVal lumen_str_count(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = as_str(subv);
    if (sub->len == 0) return lumen_from_int(0);
    int64_t n = 0;
    size_t pos = 0;
    for (;;) {
        size_t p = sfind(s->data, s->len, pos, sub->data, sub->len);
        if (p == (size_t)-1) break;
        n++;
        pos = p + sub->len;
    }
    return lumen_from_int(n);
}

// Last index of sub, or -1 (Python str.rfind). Empty sub -> length.
LumenVal lumen_str_rfind(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = as_str(subv);
    if (sub->len == 0) return lumen_from_int((int64_t)s->len);
    if (sub->len > s->len) return lumen_from_int(-1);
    for (size_t i = s->len - sub->len;; i--) {
        if (memcmp(s->data + i, sub->data, sub->len) == 0) return lumen_from_int((int64_t)i);
        if (i == 0) break;
    }
    return lumen_from_int(-1);
}

// Pad with c on the given side(s) to reach width. side: 0=left(rjust), 1=right
// (ljust), 2=center. Shared backend for ljust/rjust/center/zfill.
static LumenVal str_pad(LumenStr *s, int64_t width, char c, int side) {
    if (width < 0) width = 0;
    size_t w = (size_t)width;
    if (w <= s->len) return lumen_str_new_len(s->data, s->len);
    size_t pad = w - s->len;
    char *buf = xalloc(w + 1);
    size_t left = side == 2 ? pad / 2 : (side == 0 ? pad : 0);
    size_t right = pad - left;
    memset(buf, c, left);
    memcpy(buf + left, s->data, s->len);
    memset(buf + left + s->len, c, right);
    LumenVal r = lumen_str_new_len(buf, w);
    xfree(buf);
    return r;
}
LumenVal lumen_str_ljust(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), lumen_to_int(wv), ' ', 1);
}
LumenVal lumen_str_rjust(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), lumen_to_int(wv), ' ', 0);
}
LumenVal lumen_str_center(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), lumen_to_int(wv), ' ', 2);
}
LumenVal lumen_str_zfill(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), lumen_to_int(wv), '0', 0);
}

LumenVal lumen_str_join(LumenVal sepv, LumenVal lst) {
    LumenStr *sep = as_str(sepv);
    LumenList *l = unbox_ptr(lst);
    size_t total = 0;
    for (size_t i = 0; i < l->len; i++) {
        LumenStr *e = as_str(l->items[i]);
        total = lumen_size_add(total, e->len, "joined string too large");
        /* sep goes between elements, not after the last; the old loop added
           sep->len on every element and over-allocated by one separator. */
        if (i + 1 < l->len) total = lumen_size_add(total, sep->len, "joined string too large");
    }
    char *buf = xalloc(lumen_size_add(total, 1, "joined string too large"));
    buf[0] = 0;
    size_t pos = 0;
    for (size_t i = 0; i < l->len; i++) {
        if (i) { memcpy(buf + pos, sep->data, sep->len); pos += sep->len; }
        LumenStr *e = as_str(l->items[i]);
        memcpy(buf + pos, e->data, e->len); pos += e->len;
    }
    buf[pos] = 0;
    LumenVal r = lumen_str_new_len(buf, pos);
    xfree(buf);
    return r;
}

LumenVal lumen_list_contains(LumenVal lst, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) return lumen_true();
    return lumen_false();
}

LumenVal lumen_list_index(LumenVal lst, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) return lumen_from_int((int64_t)i);
    return lumen_from_int(-1);
}

LumenVal lumen_list_count(LumenVal lst, LumenVal v) {
    // count() is overloaded: substring count on a string, element count on a list.
    // The compiled backends can't see the receiver type, so we dispatch here.
    if (lumen_is_ptr(lst) && ((LumenObj *)unbox_ptr(lst))->kind == OBJ_STR) {
        return lumen_str_count(lst, v);
    }
    LumenList *l = unbox_ptr(lst);
    int64_t n = 0;
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) n++;
    return lumen_from_int(n);
}

static int obj_kind(LumenVal v) {
    if (lumen_is_ptr(v)) return ((LumenObj *)unbox_ptr(v))->kind;
    return -1;
}

LumenVal lumen_map_has(LumenVal mv, LumenVal key);
LumenVal lumen_contains(LumenVal recv, LumenVal needle) {
    if (obj_kind(recv) == OBJ_LIST) return lumen_list_contains(recv, needle);
    if (obj_kind(recv) == OBJ_MAP) return lumen_map_has(recv, needle);
    return lumen_str_contains(recv, needle);
}

LumenVal lumen_in(LumenVal x, LumenVal container) {
    return lumen_contains(container, x);
}
LumenVal lumen_not_in(LumenVal x, LumenVal container) {
    return lumen_bool(!lumen_truthy(lumen_contains(container, x)));
}

LumenVal lumen_join(LumenVal recv, LumenVal arg) {
    if (obj_kind(recv) == OBJ_STR && obj_kind(arg) == OBJ_LIST)
        return lumen_str_join(recv, arg);
    if (obj_kind(recv) == OBJ_LIST && obj_kind(arg) == OBJ_STR)
        return lumen_str_join(arg, recv);
    lumen_die("join expects a string and a list");
}

LumenVal lumen_map_new(void) {
    LumenMap *m = xalloc(sizeof(LumenMap));
    gc_register(m);
    m->kind = OBJ_MAP;
    m->rc = 1;
    m->len = 0;
    m->cap = 4;
    m->entries = xalloc(m->cap * sizeof(LumenMapEntry));
    m->idx_cap = 8;
    m->buckets = xalloc(m->idx_cap * sizeof(LumenMapBucket));
    return box_ptr(m);
}
// Arena variant: all buffers bump-allocated, not GC-tracked, freed by frame reset.
LumenVal lumen_map_new_arena(void) {
    if (!arena_enabled) return lumen_map_new();
    LumenMap *m = arena_alloc(sizeof(LumenMap));
    arena_track(m);
    m->kind = OBJ_MAP;
    m->rc = ARENA_RC;
    m->len = 0;
    m->cap = 4;
    m->entries = arena_alloc(m->cap * sizeof(LumenMapEntry));
    m->idx_cap = 8;
    m->buckets = arena_alloc(m->idx_cap * sizeof(LumenMapBucket));
    return box_ptr(m);
}

static LumenMap *as_map(LumenVal v) {
    if (obj_kind(v) == OBJ_MAP) return (LumenMap *)unbox_ptr(v);
    lumen_die("expected a map");
}

/* O2: 32-bit hash fragment stored alongside the slot inside LumenMapBucket. */
static inline uint32_t hash_frag(size_t h) {
    uint64_t x = (uint64_t)h;
    return (uint32_t)(x ^ (x >> 32));
}

static void idx_put(LumenMap *m, size_t slot) {
    size_t mask = m->idx_cap - 1;
    size_t h = val_hash(m->entries[slot].key);
    size_t i = h & mask;
    while (m->buckets[i].slot) i = (i + 1) & mask;
    m->buckets[i].slot = (uint32_t)(slot + 1);
    m->buckets[i].frag = hash_frag(h);
}

static void idx_rebuild(LumenMap *m, size_t want) {
    if (want > SIZE_MAX / 2) lumen_die("map index too large");
    size_t need = want * 2;
    while (m->idx_cap < need) {
        if (m->idx_cap > SIZE_MAX / 2) lumen_die("map index too large");
        m->idx_cap *= 2;
    }
    size_t bbytes = lumen_size_mul(m->idx_cap, sizeof(LumenMapBucket), "map index too large");
    if (m->rc == ARENA_RC) {
        m->buckets = arena_alloc(bbytes);
    } else {
        m->buckets = xrealloc(m->buckets, bbytes);
    }
    memset(m->buckets, 0, bbytes);
    for (size_t s = 0; s < m->len; s++) idx_put(m, s);
}

/* O2: tiny maps skip the index entirely; a short linear scan over entries[] is
 * cheaper than hashing and probing. The index is still maintained on insert
 * so crossing the threshold needs no rebuild. */
#define MAP_LINEAR_MAX 8

static ptrdiff_t map_find(LumenMap *m, LumenVal key) {
    if (m->len == 0) return -1;
    LumenMapEntry *entries = m->entries;
    int int_key = is_int(key);
    if (m->len <= MAP_LINEAR_MAX) {
        for (size_t s = 0; s < m->len; s++) {
            LumenVal k = entries[s].key;
            if ((int_key && k == key) || (!(int_key && is_int(k)) && vals_eq(k, key)))
                return (ptrdiff_t)s;
        }
        return -1;
    }
    LumenMapBucket *buckets = m->buckets;
    size_t mask = m->idx_cap - 1;
    size_t h = val_hash(key);
    uint32_t frag = hash_frag(h);
    size_t i = h & mask;
    while (buckets[i].slot) {
        if (buckets[i].frag == frag) {
            size_t slot = (size_t)buckets[i].slot - 1;
            LumenVal k = entries[slot].key;
            if ((int_key && k == key) || (!(int_key && is_int(k)) && vals_eq(k, key)))
                return (ptrdiff_t)slot;
        }
        i = (i + 1) & mask;
    }
    return -1;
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
        memcpy(ne, m->entries, lumen_size_mul(m->len, sizeof(LumenMapEntry), "map too large"));
        m->entries = ne;
    } else {
        m->entries = xrealloc(m->entries, bytes);
    }
    m->cap = ncap;
}

void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val) {
    LumenMap *m = as_map(mv);
    LumenMapEntry *entries = m->entries;
    int int_key = is_int(key);
    if (m->len <= MAP_LINEAR_MAX) {
        for (size_t s = 0; s < m->len; s++) {
            LumenVal k = entries[s].key;
            if ((int_key && k == key) || (!(int_key && is_int(k)) && vals_eq(k, key))) {
                entries[s].val = val;
                return;
            }
        }
        if (m->len >= (size_t)(UINT32_MAX - 1)) lumen_die("map too large");
        if (m->len == m->cap) {
            map_grow_entries(m);
            entries = m->entries;
        }
        size_t slot = m->len;
        entries[slot].key = key;
        entries[slot].val = val;
        m->len++;
        if (m->idx_cap > SIZE_MAX / 7 || m->len > SIZE_MAX / 10) lumen_die("map too large");
        if ((m->len) * 10 >= m->idx_cap * 7) {
            idx_rebuild(m, m->len);
        } else {
            idx_put(m, slot);
        }
        return;
    }

    LumenMapBucket *buckets = m->buckets;
    size_t mask = m->idx_cap - 1;
    size_t h = val_hash(key);
    uint32_t frag = hash_frag(h);
    size_t i = h & mask;
    while (buckets[i].slot) {
        if (buckets[i].frag == frag) {
            size_t slot = (size_t)buckets[i].slot - 1;
            LumenVal k = entries[slot].key;
            if ((int_key && k == key) || (!(int_key && is_int(k)) && vals_eq(k, key))) {
                entries[slot].val = val;
                return;
            }
        }
        i = (i + 1) & mask;
    }

    if (m->len >= (size_t)(UINT32_MAX - 1)) lumen_die("map too large");
    if (m->len == m->cap) {
        map_grow_entries(m);
        entries = m->entries;
    }
    size_t slot = m->len;
    entries[slot].key = key;
    entries[slot].val = val;
    m->len++;

    if (m->idx_cap > SIZE_MAX / 7 || m->len > SIZE_MAX / 10) lumen_die("map too large");
    if ((m->len) * 10 >= m->idx_cap * 7) {
        idx_rebuild(m, m->len);
    } else {
        buckets[i].slot = (uint32_t)(slot + 1);
        buckets[i].frag = frag;
    }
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
    if (found < 0) lumen_die("key not found");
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
    for (size_t i = 0; i < m->len; i++) lumen_list_push(out, m->entries[i].key);
    return out;
}
LumenVal lumen_map_values(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    for (size_t i = 0; i < m->len; i++) lumen_list_push(out, m->entries[i].val);
    return out;
}
// items() -> list of [key, value] pairs, in insertion order. Pairs with
// destructuring so `for k, v in m.items()` works.
LumenVal lumen_map_items(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    for (size_t i = 0; i < m->len; i++) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, m->entries[i].key);
        lumen_list_push(pair, m->entries[i].val);
        lumen_list_push(out, pair);
    }
    return out;
}

LumenVal lumen_map_remove(LumenVal mv, LumenVal key) {
    LumenMap *m = as_map(mv);
    ptrdiff_t found = map_find(m, key);
    if (found < 0) return lumen_nil();
    size_t i = (size_t)found;
    LumenVal v = m->entries[i].val;
    for (size_t j = i; j + 1 < m->len; j++) {
        m->entries[j] = m->entries[j + 1];
    }
    m->len--;

    idx_rebuild(m, m->len);
    return v;
}

LumenVal lumen_index_get(LumenVal obj, LumenVal key) {
    int k = obj_kind(obj);
    if (k == OBJ_MAP) return lumen_map_index_get(obj, key);
    if (k == OBJ_LIST) return lumen_list_get(obj, lumen_require_int(key, "list index must be int"));
    if (k == OBJ_STR) {
        LumenStr *s = (LumenStr *)unbox_ptr(obj);
        int64_t i = lumen_require_int(key, "string index must be int");
        if (i < 0 || (size_t)i >= s->len) { lumen_die("index out of range"); }
        char c = s->data[i];
        return lumen_str_new_len(&c, 1);
    }
    lumen_die("cannot index this value");
}
void lumen_index_set(LumenVal obj, LumenVal key, LumenVal val) {
    int k = obj_kind(obj);
    if (k == OBJ_MAP) { lumen_map_set(obj, key, val); return; }
    if (k == OBJ_LIST) {
        lumen_list_set(obj, lumen_require_int(key, "list index must be int"), val);
        return;
    }
    lumen_die("cannot index-assign this value");
}

#ifndef LUMEN_MAX_RANGE
#define LUMEN_MAX_RANGE 16777216LL
#endif

/* Value-position `range()` materializes a list, so reject absurd sizes before
 * allocating anything (LB-26). `for i in 0..n` / `for i in range(n)` do not
 * call this: they lower to counter loops. The unsigned subtract is defined even
 * when `hi - lo` would overflow int64. */
void lumen_range_check(int64_t lo, int64_t hi) {
    if (hi <= lo) return;
    uint64_t len = (uint64_t)hi - (uint64_t)lo;
    if (len > (uint64_t)LUMEN_MAX_RANGE) {
        char msg[160];
        snprintf(msg, sizeof msg,
                 "range too large (%" PRIu64 " elements; limit %lld); use `for i in 0..n` for lazy iteration",
                 len, (long long)LUMEN_MAX_RANGE);
        lumen_die(msg);
    }
}

LumenVal lumen_iter_prep(LumenVal obj) {
    if (obj_kind(obj) == OBJ_MAP) return lumen_map_keys(obj);
    if (obj_kind(obj) == OBJ_STR) {
        LumenStr *s = (LumenStr *)unbox_ptr(obj);
        LumenVal out = lumen_list_new((int64_t)s->len);
        char buf[2];
        buf[1] = '\0';
        for (size_t i = 0; i < s->len; i++) {
            buf[0] = s->data[i];
            lumen_list_push(out, lumen_str_new_len(buf, 1));
        }
        return out;
    }
    if (obj_kind(obj) == OBJ_LIST) {

        LumenList *l = (LumenList *)unbox_ptr(obj);
        LumenVal out = lumen_list_new((int64_t)l->len);
        for (size_t i = 0; i < l->len; i++) lumen_list_push(out, l->items[i]);
        return out;
    }
    return obj;
}

static void slice_bounds(int64_t lo, int64_t hi, int64_t len, int64_t *pa, int64_t *pz) {
    int64_t a = lo < 0 ? lo + len : lo;
    int64_t z = hi < 0 ? hi + len : hi;
    if (a < 0) a = 0;
    if (a > len) a = len;
    if (z < 0) z = 0;
    if (z > len) z = len;
    if (a >= z) z = a;
    *pa = a;
    *pz = z;
}

LumenVal lumen_slice(LumenVal obj, LumenVal lov, LumenVal hiv) {
    int kind = obj_kind(obj);
    int64_t len = 0;
    if (kind == OBJ_LIST) len = (int64_t)((LumenList *)unbox_ptr(obj))->len;
    else if (kind == OBJ_STR) len = (int64_t)((LumenStr *)unbox_ptr(obj))->len;
    else { lumen_die("can only slice a list or string"); return lumen_nil(); }

    int64_t lo = lumen_is_nil(lov) ? 0 : lumen_require_int(lov, "slice bounds must be integers");
    int64_t hi = lumen_is_nil(hiv) ? len : lumen_require_int(hiv, "slice bounds must be integers");
    int64_t a, z;
    slice_bounds(lo, hi, len, &a, &z);

    if (kind == OBJ_LIST) {
        LumenList *l = (LumenList *)unbox_ptr(obj);
        LumenVal out = lumen_list_new(z - a);
        for (int64_t i = a; i < z; i++) lumen_list_push(out, l->items[i]);
        return out;
    }
    LumenStr *s = (LumenStr *)unbox_ptr(obj);
    int64_t n = z - a;
    char *buf = xalloc(lumen_size_add((size_t)n, 1, "slice too large"));
    for (int64_t i = 0; i < n; i++) buf[i] = s->data[a + i];
    LumenVal out = lumen_str_new_len(buf, (size_t)n);
    xfree(buf);
    return out;
}
void lumen_list_reverse(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    for (size_t i = 0, j = l->len ? l->len - 1 : 0; i < j; i++, j--) {
        LumenVal t = l->items[i];
        l->items[i] = l->items[j];
        l->items[j] = t;
    }
}

// Forward declarations for the sort helpers (defined below lumen_list_sort).
static void isort_range(LumenList *l, size_t lo, size_t hi);
static void qsort_range(LumenList *l, ptrdiff_t lo, ptrdiff_t hi);

// Threshold below which insertion sort is faster than quick sort recursion.
#define SORT_ISORT_THRESHOLD 16

void lumen_list_sort(LumenVal lst) {
    LumenList *l = unbox_ptr(lst);
    // Quick sort with median-of-three pivot and insertion sort for small
    // partitions. Replaces the original O(n²) insertion sort that took
    // ~3.4s on 50k reverse-sorted elements; this is O(n log n) average.
    if (l->len < 2) return;
    qsort_range(l, 0, (ptrdiff_t)l->len - 1);
}

static void isort_range(LumenList *l, size_t lo, size_t hi) {
    for (size_t i = lo + 1; i <= hi; i++) {
        LumenVal key = l->items[i];
        size_t j = i;
        while (j > lo && num_cmp(l->items[j - 1], key) > 0) {
            l->items[j] = l->items[j - 1];
            j--;
        }
        l->items[j] = key;
    }
}

static void qsort_range(LumenList *l, ptrdiff_t lo, ptrdiff_t hi) {
    while (lo < hi) {
        // Insertion sort for small partitions — avoids quicksort's
        // recursion overhead on tiny ranges.
        if (hi - lo < SORT_ISORT_THRESHOLD) {
            isort_range(l, (size_t)lo, (size_t)hi);
            return;
        }
        // Median-of-three pivot selection: sort lo/mid/hi, then use mid as
        // the pivot (moved to hi-1 for the Hoare-style partition loop).
        size_t mid = lo + (hi - lo) / 2;
        if (num_cmp(l->items[lo], l->items[mid]) > 0) {
            LumenVal t = l->items[lo]; l->items[lo] = l->items[mid]; l->items[mid] = t;
        }
        if (num_cmp(l->items[lo], l->items[hi]) > 0) {
            LumenVal t = l->items[lo]; l->items[lo] = l->items[hi]; l->items[hi] = t;
        }
        if (num_cmp(l->items[mid], l->items[hi]) > 0) {
            LumenVal t = l->items[mid]; l->items[mid] = l->items[hi]; l->items[hi] = t;
        }
        LumenVal pivot = l->items[mid];
        LumenVal tmp = l->items[mid]; l->items[mid] = l->items[hi - 1]; l->items[hi - 1] = tmp;
        // Hoare partition: scan from both ends toward the middle.
        ptrdiff_t i = lo, j = hi - 1;
        while (1) {
            do { i++; } while (num_cmp(l->items[i], pivot) < 0);
            do { j--; } while (num_cmp(l->items[j], pivot) > 0);
            if (i >= j) break;
            LumenVal t = l->items[i]; l->items[i] = l->items[j]; l->items[j] = t;
        }
        // Restore pivot to position i.
        tmp = l->items[i]; l->items[i] = l->items[hi - 1]; l->items[hi - 1] = tmp;
        // Recurse on the smaller side, loop on the larger — bounds stack
        // depth to O(log n) on the worst case instead of O(n).
        if (i - lo < hi - i) {
            qsort_range(l, lo, i - 1);
            lo = i + 1;
        } else {
            qsort_range(l, i + 1, hi);
            hi = i - 1;
        }
    }
}

LumenVal lumen_func_new(void *code, int64_t arity) {
    LumenFunc *fn = xalloc(sizeof(LumenFunc));
    gc_register(fn);
    fn->kind = OBJ_FUNC;
    fn->rc = 1;
    fn->code = code;
    fn->arity = lumen_i64_to_int(arity, "function arity out of range");
    fn->ncap = 0;
    fn->caps = NULL;
    return box_ptr(fn);
}

LumenVal lumen_closure_new(void *code, int64_t arity, int64_t ncap) {
    LumenFunc *fn = xalloc(sizeof(LumenFunc));
    gc_register(fn);
    fn->kind = OBJ_FUNC;
    fn->rc = 1;
    fn->code = code;
    fn->arity = lumen_i64_to_int(arity, "function arity out of range");
    fn->ncap = lumen_i64_to_int(ncap, "closure capture count out of range");
    fn->caps = ncap > 0 ? xalloc(lumen_size_mul((size_t)ncap, sizeof(LumenVal), "closure too large")) : NULL;
    return box_ptr(fn);
}

void lumen_closure_set_cap(LumenVal clo, int64_t i, LumenVal v) {
    LumenFunc *fn = unbox_ptr(clo);
    /* A codegen bug or a hostile caller could pass an out-of-range index;
       bounds-check before the write to avoid a stack/heap OOB. */
    if (i < 0 || i >= fn->ncap) lumen_die("closure capture index out of range");
    fn->caps[i] = v;
}

typedef LumenVal (*Fn0)(void);
typedef LumenVal (*Fn1)(LumenVal);
typedef LumenVal (*Fn2)(LumenVal, LumenVal);
typedef LumenVal (*Fn3)(LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn4)(LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn5)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn6)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn7)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn8)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);

static LumenFunc *as_func(LumenVal f) {
    if (obj_kind(f) != OBJ_FUNC) { lumen_die("call of non-function value"); }
    return (LumenFunc *)unbox_ptr(f);
}

static LumenVal call_dispatch(void *code, int n, LumenVal *a) {
    switch (n) {
        case 0: return ((Fn0)code)();
        case 1: return ((Fn1)code)(a[0]);
        case 2: return ((Fn2)code)(a[0], a[1]);
        case 3: return ((Fn3)code)(a[0], a[1], a[2]);
        case 4: return ((Fn4)code)(a[0], a[1], a[2], a[3]);
        case 5: return ((Fn5)code)(a[0], a[1], a[2], a[3], a[4]);
        case 6: return ((Fn6)code)(a[0], a[1], a[2], a[3], a[4], a[5]);
        case 7: return ((Fn7)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6]);
        case 8: return ((Fn8)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]);
        default: lumen_die("closure call with too many total arguments (max 8)");
    }
    return lumen_nil();
}

static LumenVal call_closure(LumenVal f, LumenVal *args, int argc) {
    LumenFunc *fn = as_func(f);
    // `arity` stores user-call arguments; captures are prepended only for the
    // generated machine entry point and are not part of the source arity.
    if (argc < 0 || fn->ncap < 0 || fn->arity < 0 || argc != fn->arity) {
        lumen_die("closure call arity mismatch");
    }
    /* Compare in 64-bit first so a huge (ncap+argc) cannot be folded by an
       optimizer operating on a signed-int UB overflow before the bound fires. */
    if ((int64_t)fn->ncap + (int64_t)argc > 8) lumen_die("closure call with too many total arguments (max 8)");
    int total = fn->ncap + argc;
    LumenVal buf[8];
    for (int i = 0; i < fn->ncap; i++) buf[i] = fn->caps[i];
    for (int i = 0; i < argc; i++) buf[fn->ncap + i] = args[i];
    return call_dispatch(fn->code, total, buf);
}

LumenVal lumen_call0(LumenVal f) { return call_closure(f, NULL, 0); }
LumenVal lumen_call1(LumenVal f, LumenVal a) { LumenVal v[1] = {a}; return call_closure(f, v, 1); }
LumenVal lumen_call2(LumenVal f, LumenVal a, LumenVal b) { LumenVal v[2] = {a, b}; return call_closure(f, v, 2); }
LumenVal lumen_call3(LumenVal f, LumenVal a, LumenVal b, LumenVal c) { LumenVal v[3] = {a, b, c}; return call_closure(f, v, 3); }
LumenVal lumen_call4(LumenVal f, LumenVal a, LumenVal b, LumenVal c, LumenVal d) {
    LumenVal v[4] = {a, b, c, d};
    return call_closure(f, v, 4);
}

// list.map(f) / list.filter(f) as real runtime methods (P3-03). The receiver is
// snapshotted into a GC-visible list so a callback that mutates the original
// list cannot change the sequence and cannot free elements mid-iteration.
LumenVal lumen_list_map(LumenVal lv, LumenVal f) {
    if (!lumen_is_ptr(lv) || ((LumenObj *)unbox_ptr(lv))->kind != OBJ_LIST)
        lumen_die("map() on non-list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    for (size_t i = 0; i < l->len; i++) lumen_list_push(snap, l->items[i]);
    LumenList *s = (LumenList *)unbox_ptr(snap);
    LumenVal out = lumen_list_new((int64_t)s->len);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal r = lumen_call1(f, s->items[i]);
        lumen_list_push(out, r);
    }
    return out;
}

LumenVal lumen_list_filter(LumenVal lv, LumenVal f) {
    if (!lumen_is_ptr(lv) || ((LumenObj *)unbox_ptr(lv))->kind != OBJ_LIST)
        lumen_die("filter() on non-list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    for (size_t i = 0; i < l->len; i++) lumen_list_push(snap, l->items[i]);
    LumenList *s = (LumenList *)unbox_ptr(snap);
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal keep = lumen_call1(f, s->items[i]);
        if (lumen_truthy(keep)) lumen_list_push(out, s->items[i]);
    }
    return out;
}

/* ── runtime method dispatch for unproven receivers (P3-02 Stage B) ──────────
 * The compiler emits one LumenDynTable per call site where the receiver's kind
 * cannot be proven: the candidate struct names, their source arities, and the
 * generated method entry points. A struct receiver dispatches by its runtime
 * type name; any other value uses the builtin fallback. This is exactly the
 * interpreter's rule and keeps the static fast path untouched.
 */
typedef LumenVal (*LumenDynFn)(void);

typedef struct {
    int n;
    const char *method;
    const char *const *names;
    const int *arities;
    /* Args to pass per candidate: exact arity, padded arity, or -1 when the
       call supplies too many args and selecting this candidate must fail. */
    const int *user_argcs;
    LumenDynFn *fns;
} LumenDynTable;

static int dyn_find(LumenVal recv, const LumenDynTable *t, int argc) {
    if (!lumen_is_ptr(recv)) return -1;
    LumenObj *o = unbox_ptr(recv);
    if (o->kind != OBJ_STRUCT) return -1;
    LumenStruct *s = (LumenStruct *)o;
    for (int i = 0; i < t->n; i++) {
        if (strcmp(s->name, t->names[i]) == 0) {
            if (t->arities[i] != argc) {
                char b[256];
                snprintf(b, sizeof b, "method '%s' expects %d argument(s), got %d",
                         t->method, t->arities[i] + 1, argc + 1);
                lumen_die(b);
            }
            return i;
        }
    }
    char b[256];
    snprintf(b, sizeof b, "struct '%s' has no method '%s'", s->name, t->method);
    lumen_die(b);
    return -1;
}

/* Value-returning wrappers for builtins whose runtime entry point is void or
   returns a raw int. Everything else is already LumenVal(recv, args...). */
LumenVal lumen_builtin_len(LumenVal v) { return lumen_from_int(lumen_len(v)); }
LumenVal lumen_builtin_push0(LumenVal v) { (void)v; return lumen_nil(); }
LumenVal lumen_builtin_push1(LumenVal v, LumenVal a) { lumen_list_push(v, a); return lumen_nil(); }
LumenVal lumen_builtin_push2(LumenVal v, LumenVal a, LumenVal b) {
    lumen_list_push(v, a); lumen_list_push(v, b); return lumen_nil();
}
LumenVal lumen_builtin_push3(LumenVal v, LumenVal a, LumenVal b, LumenVal c) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c); return lumen_nil();
}
LumenVal lumen_builtin_push4(LumenVal v, LumenVal a, LumenVal b, LumenVal c, LumenVal d) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c);
    lumen_list_push(v, d); return lumen_nil();
}
LumenVal lumen_builtin_push5(LumenVal v, LumenVal a, LumenVal b, LumenVal c, LumenVal d,
                             LumenVal e) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c);
    lumen_list_push(v, d); lumen_list_push(v, e); return lumen_nil();
}
LumenVal lumen_builtin_push6(LumenVal v, LumenVal a, LumenVal b, LumenVal c, LumenVal d,
                             LumenVal e, LumenVal f) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c);
    lumen_list_push(v, d); lumen_list_push(v, e); lumen_list_push(v, f);
    return lumen_nil();
}
LumenVal lumen_builtin_push7(LumenVal v, LumenVal a, LumenVal b, LumenVal c, LumenVal d,
                             LumenVal e, LumenVal f, LumenVal g) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c);
    lumen_list_push(v, d); lumen_list_push(v, e); lumen_list_push(v, f);
    lumen_list_push(v, g); return lumen_nil();
}
LumenVal lumen_builtin_push8(LumenVal v, LumenVal a, LumenVal b, LumenVal c, LumenVal d,
                             LumenVal e, LumenVal f, LumenVal g, LumenVal h) {
    lumen_list_push(v, a); lumen_list_push(v, b); lumen_list_push(v, c);
    lumen_list_push(v, d); lumen_list_push(v, e); lumen_list_push(v, f);
    lumen_list_push(v, g); lumen_list_push(v, h); return lumen_nil();
}
LumenVal lumen_builtin_reverse(LumenVal v) { lumen_list_reverse(v); return lumen_nil(); }
LumenVal lumen_builtin_sort(LumenVal v) { lumen_list_sort(v); return lumen_nil(); }
LumenVal lumen_builtin_insert(LumenVal v, LumenVal idx, LumenVal x) {
    lumen_list_insert(v, lumen_to_int(idx), x); return lumen_nil();
}

LumenVal lumen_dyn0(LumenVal recv, const LumenDynTable *t, LumenVal (*fallback)(LumenVal)) {
    int i = dyn_find(recv, t, 0);
    if (i >= 0) return ((LumenVal (*)(LumenVal))t->fns[i])(recv);
    if (fallback) return fallback(recv);
    lumen_die("no method on value");
    return lumen_nil();
}

LumenVal lumen_dyn1(LumenVal recv, const LumenDynTable *t,
                    LumenVal (*fallback)(LumenVal, LumenVal), LumenVal a0) {
    int i = dyn_find(recv, t, 1);
    if (i >= 0) return ((LumenVal (*)(LumenVal, LumenVal))t->fns[i])(recv, a0);
    if (fallback) return fallback(recv, a0);
    lumen_die("no method on value");
    return lumen_nil();
}

LumenVal lumen_dyn2(LumenVal recv, const LumenDynTable *t,
                    LumenVal (*fallback)(LumenVal, LumenVal, LumenVal),
                    LumenVal a0, LumenVal a1) {
    int i = dyn_find(recv, t, 2);
    if (i >= 0) return ((LumenVal (*)(LumenVal, LumenVal, LumenVal))t->fns[i])(recv, a0, a1);
    if (fallback) return fallback(recv, a0, a1);
    lumen_die("no method on value");
    return lumen_nil();
}

LumenVal lumen_dyn3(LumenVal recv, const LumenDynTable *t,
                    LumenVal (*fallback)(LumenVal, LumenVal, LumenVal, LumenVal),
                    LumenVal a0, LumenVal a1, LumenVal a2) {
    int i = dyn_find(recv, t, 3);
    if (i >= 0) return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal))t->fns[i])(recv, a0, a1, a2);
    if (fallback) return fallback(recv, a0, a1, a2);
    lumen_die("no method on value");
    return lumen_nil();
}

/* Name-only lookup: the vector helper checks the per-candidate argument count
   itself because default padding makes it differ from the call's arg count. */
static int dyn_find_name(LumenVal recv, const LumenDynTable *t) {
    if (!lumen_is_ptr(recv)) return -1;
    LumenObj *o = unbox_ptr(recv);
    if (o->kind != OBJ_STRUCT) return -1;
    LumenStruct *s = (LumenStruct *)o;
    for (int i = 0; i < t->n; i++) {
        if (strcmp(s->name, t->names[i]) == 0) return i;
    }
    char b[256];
    snprintf(b, sizeof b, "struct '%s' has no method '%s'", s->name, t->method);
    lumen_die(b);
    return -1;
}

/* Call an unknown-arity function with argc LumenVal arguments. The limit
   matches the compiler's DYN_MAX_ARGS. */
static LumenVal dyn_call(void *fn, LumenVal recv, int argc, const LumenVal *argv) {
    switch (argc) {
        case 0: return ((LumenVal (*)(LumenVal))fn)(recv);
        case 1: return ((LumenVal (*)(LumenVal, LumenVal))fn)(recv, argv[0]);
        case 2: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal))fn)(recv, argv[0], argv[1]);
        case 3: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2]);
        case 4: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3]);
        case 5: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4]);
        case 6: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5]);
        case 7: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5], argv[6]);
        case 8: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5], argv[6], argv[7]);
        default:
            lumen_die("dynamic method: unsupported argument count");
    }
    return lumen_nil();
}

/* Vector form: handles arities above 3 and methods whose defaults the compiler
   padded at the call site. `user_args[i]` holds `arities[i]` values for
   candidate i; `bi_args` holds the call's original args for the builtin. */
LumenVal lumen_dynv(LumenVal recv, const LumenDynTable *t, void *fallback,
                    int bi_argc, const LumenVal *bi_args,
                    const LumenVal *const *user_args) {
    int i = dyn_find_name(recv, t);
    if (i >= 0) {
        int argc = t->user_argcs[i];
        if (argc < 0) {
            char b[256];
            snprintf(b, sizeof b, "method '%s' expects %d argument(s), got %d",
                     t->method, t->arities[i] + 1, bi_argc + 1);
            lumen_die(b);
        }
        return dyn_call((void *)t->fns[i], recv, argc, user_args[i]);
    }
    if (fallback) return dyn_call(fallback, recv, bi_argc, bi_args);
    lumen_die("no method on value");
    return lumen_nil();
}

static int64_t cb_dispatch(int idx, int64_t a0, int64_t a1, int64_t a2, int64_t a3) {
    if (idx < 0 || idx >= LUMEN_CB_POOL || !lumen_cb_used[idx]) return 0;
    LumenVal f = lumen_cb_fns[idx];
    LumenFunc *fn = as_func(f);
    int n = fn->arity;
    if (n > 4) n = 4;
    LumenVal av[4] = {
        lumen_from_int(a0), lumen_from_int(a1),
        lumen_from_int(a2), lumen_from_int(a3),
    };

    LumenVal r = call_closure(f, av, n);
    return lumen_ffi_argint(r);
}

#define LUMEN_CB_THUNK(N) \
    static int64_t lumen_cb_thunk_##N(int64_t a0, int64_t a1, int64_t a2, int64_t a3) { \
        return cb_dispatch(N, a0, a1, a2, a3); \
    }
LUMEN_CB_THUNK(0)  LUMEN_CB_THUNK(1)  LUMEN_CB_THUNK(2)  LUMEN_CB_THUNK(3)
LUMEN_CB_THUNK(4)  LUMEN_CB_THUNK(5)  LUMEN_CB_THUNK(6)  LUMEN_CB_THUNK(7)
LUMEN_CB_THUNK(8)  LUMEN_CB_THUNK(9)  LUMEN_CB_THUNK(10) LUMEN_CB_THUNK(11)
LUMEN_CB_THUNK(12) LUMEN_CB_THUNK(13) LUMEN_CB_THUNK(14) LUMEN_CB_THUNK(15)

static void *const lumen_cb_thunks[LUMEN_CB_POOL] = {
    (void *)lumen_cb_thunk_0,  (void *)lumen_cb_thunk_1,  (void *)lumen_cb_thunk_2,  (void *)lumen_cb_thunk_3,
    (void *)lumen_cb_thunk_4,  (void *)lumen_cb_thunk_5,  (void *)lumen_cb_thunk_6,  (void *)lumen_cb_thunk_7,
    (void *)lumen_cb_thunk_8,  (void *)lumen_cb_thunk_9,  (void *)lumen_cb_thunk_10, (void *)lumen_cb_thunk_11,
    (void *)lumen_cb_thunk_12, (void *)lumen_cb_thunk_13, (void *)lumen_cb_thunk_14, (void *)lumen_cb_thunk_15,
};

LumenVal lumen_cb_register(LumenVal fn) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback: argument must be a function");
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity < 0 || func->arity > 4)
        lumen_die("callback: functions must accept at most 4 arguments");
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (!lumen_cb_used[i]) {
            lumen_cb_used[i] = 1;
            lumen_cb_fns[i] = fn;
            return lumen_from_int((int64_t)(intptr_t)lumen_cb_thunks[i]);
        }
    }
    lumen_die("callback: too many live callbacks (max 16)");
}

LumenVal lumen_ord(LumenVal v) {
    LumenStr *s = as_str(v);
    return lumen_from_int(s->len ? (unsigned char)s->data[0] : 0);
}

LumenVal lumen_chr(LumenVal v) {
    char buf[2] = { (char)(unsigned char)lumen_to_int(v), 0 };
    return lumen_str_new_len(buf, 1);
}
LumenVal lumen_is_digit(LumenVal v) {
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool(c >= '0' && c <= '9');
}
LumenVal lumen_is_alpha(LumenVal v) {
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'));
}
LumenVal lumen_is_space(LumenVal v) {
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool(c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v');
}

LumenVal lumen_input(LumenVal prompt) {
    if (lumen_is_ptr(prompt) && obj_kind(prompt) == OBJ_STR) {
        fputs(((LumenStr *)unbox_ptr(prompt))->data, stdout);
        fflush(stdout);
    }
    size_t cap = 128, len = 0;
    char *buf = xalloc(cap);
    int ch;
    while ((ch = fgetc(stdin)) != EOF && ch != '\n') {
        if (ch == '\r') continue;
        if (len + 1 >= cap) {
            cap = lumen_size_capacity(cap, lumen_size_add(len, 2, "input too large"));
            buf = xrealloc(buf, cap);
        }
        buf[len++] = (char)ch;
    }
    if (ch == EOF && len == 0) {
        xfree(buf);
        return lumen_nil();
    }
    buf[len] = 0;
    LumenVal r = lumen_str_new(buf);
    xfree(buf);
    return r;
}

// --- mem module: raw memory allocation, typed reads/writes, volatile MMIO, fence ---
static inline uintptr_t lumen_mem_addr(LumenVal v, const char *who) {
    if (!is_int(v)) lumen_die(who);
    return (uintptr_t)(v & PAYLOAD_MASK);
}
static inline void *lumen_mem_ptr(LumenVal v, const char *who) {
    uintptr_t a = lumen_mem_addr(v, who);
    if (a == 0) lumen_die("mem: null pointer dereference");
    return (void *)a;
}

LumenVal lumen_mem_alloc(LumenVal szv) {
    int64_t sz = lumen_require_int(szv, "mem.alloc: size must be int");
    if (sz <= 0) return lumen_from_int(0);
    void *p = malloc((size_t)sz);
    if (!p) lumen_die("mem.alloc: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)p);
}
LumenVal lumen_mem_realloc(LumenVal pv, LumenVal szv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.realloc: ptr must be int");
    int64_t sz = lumen_require_int(szv, "mem.realloc: size must be int");
    if (sz <= 0) {
        free(p);
        return lumen_from_int(0);
    }
    void *q = realloc(p, (size_t)sz);
    if (!q) lumen_die("mem.realloc: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)q);
}
LumenVal lumen_mem_free(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.free: ptr must be int");
    free(p);
    return lumen_nil();
}
LumenVal lumen_mem_copy(LumenVal dstv, LumenVal srcv, LumenVal nv) {
    int64_t n = lumen_require_int(nv, "mem.copy: size must be int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.copy: dst must be int");
    uintptr_t src = lumen_mem_addr(srcv, "mem.copy: src must be int");
    if (n > 0) memmove((void *)dst, (const void *)src, (size_t)n);
    return lumen_nil();
}
LumenVal lumen_mem_set(LumenVal dstv, LumenVal bv, LumenVal nv) {
    int64_t b = lumen_require_int(bv, "mem.set: byte must be int");
    int64_t n = lumen_require_int(nv, "mem.set: size must be int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.set: dst must be int");
    if (n > 0) memset((void *)dst, (int)(unsigned char)b, (size_t)n);
    return lumen_nil();
}
LumenVal lumen_mem_cmp(LumenVal av, LumenVal bv, LumenVal nv) {
    int64_t n = lumen_require_int(nv, "mem.cmp: size must be int");
    uintptr_t a = lumen_mem_addr(av, "mem.cmp: ptr a must be int");
    uintptr_t b = lumen_mem_addr(bv, "mem.cmp: ptr b must be int");
    if (n <= 0) return lumen_from_int(0);
    int r = memcmp((const void *)a, (const void *)b, (size_t)n);
    return lumen_from_int(r < 0 ? -1 : (r > 0 ? 1 : 0));
}
LumenVal lumen_mem_null(void) {
    return lumen_from_int(0);
}
LumenVal lumen_mem_fence(void) {
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    return lumen_nil();
}

#define LUMEN_MEM_READ_INT(suffix, ctype) \
LumenVal lumen_mem_read_##suffix(LumenVal a) { \
    ctype v; memcpy(&v, lumen_mem_ptr(a, "mem.read_" #suffix), sizeof(v)); \
    return lumen_from_int((int64_t)v); \
}
#define LUMEN_MEM_WRITE_INT(suffix, ctype) \
LumenVal lumen_mem_write_##suffix(LumenVal a, LumenVal v) { \
    ctype x = (ctype)lumen_require_int(v, "mem.write_" #suffix ": value must be int"); \
    memcpy(lumen_mem_ptr(a, "mem.write_" #suffix), &x, sizeof(x)); \
    return lumen_nil(); \
}
#define LUMEN_MEM_VREAD_INT(suffix, ctype) \
LumenVal lumen_mem_vread_##suffix(LumenVal a) { \
    ctype v = *(volatile ctype *)lumen_mem_ptr(a, "mem.vread_" #suffix); \
    return lumen_from_int((int64_t)v); \
}
#define LUMEN_MEM_VWRITE_INT(suffix, ctype) \
LumenVal lumen_mem_vwrite_##suffix(LumenVal a, LumenVal v) { \
    ctype x = (ctype)lumen_require_int(v, "mem.vwrite_" #suffix ": value must be int"); \
    *(volatile ctype *)lumen_mem_ptr(a, "mem.vwrite_" #suffix) = x; \
    return lumen_nil(); \
}

LUMEN_MEM_READ_INT(i8, int8_t)
LUMEN_MEM_READ_INT(u8, uint8_t)
LUMEN_MEM_READ_INT(i16, int16_t)
LUMEN_MEM_READ_INT(u16, uint16_t)
LUMEN_MEM_READ_INT(i32, int32_t)
LUMEN_MEM_READ_INT(u32, uint32_t)
LUMEN_MEM_READ_INT(i64, int64_t)
LumenVal lumen_mem_read_u64(LumenVal a) {
    uint64_t v; memcpy(&v, lumen_mem_ptr(a, "mem.read_u64"), sizeof(v));
    return lumen_from_int((int64_t)v);
}

LUMEN_MEM_WRITE_INT(i8, int8_t)
LUMEN_MEM_WRITE_INT(u8, uint8_t)
LUMEN_MEM_WRITE_INT(i16, int16_t)
LUMEN_MEM_WRITE_INT(u16, uint16_t)
LUMEN_MEM_WRITE_INT(i32, int32_t)
LUMEN_MEM_WRITE_INT(u32, uint32_t)
LUMEN_MEM_WRITE_INT(i64, int64_t)
LumenVal lumen_mem_write_u64(LumenVal a, LumenVal v) {
    uint64_t x = (uint64_t)lumen_require_int(v, "mem.write_u64: value must be int");
    memcpy(lumen_mem_ptr(a, "mem.write_u64"), &x, sizeof(x));
    return lumen_nil();
}

LumenVal lumen_mem_read_f32(LumenVal a) {
    float f; memcpy(&f, lumen_mem_ptr(a, "mem.read_f32"), sizeof(f));
    return lumen_from_double((double)f);
}
LumenVal lumen_mem_read_f64(LumenVal a) {
    double d; memcpy(&d, lumen_mem_ptr(a, "mem.read_f64"), sizeof(d));
    return lumen_from_double(d);
}
LumenVal lumen_mem_read_ptr(LumenVal a) {
    uintptr_t p = 0; memcpy(&p, lumen_mem_ptr(a, "mem.read_ptr"), sizeof(p));
    return lumen_from_int((int64_t)(p & PAYLOAD_MASK));
}
LumenVal lumen_mem_write_f32(LumenVal a, LumenVal v) {
    float f = (float)lumen_export_f64(v);
    memcpy(lumen_mem_ptr(a, "mem.write_f32"), &f, sizeof(f));
    return lumen_nil();
}
LumenVal lumen_mem_write_f64(LumenVal a, LumenVal v) {
    double d = lumen_export_f64(v);
    memcpy(lumen_mem_ptr(a, "mem.write_f64"), &d, sizeof(d));
    return lumen_nil();
}
LumenVal lumen_mem_write_ptr(LumenVal a, LumenVal v) {
    uintptr_t p = lumen_mem_addr(v, "mem.write_ptr: value must be int");
    memcpy(lumen_mem_ptr(a, "mem.write_ptr"), &p, sizeof(p));
    return lumen_nil();
}

LUMEN_MEM_VREAD_INT(u8, uint8_t)
LUMEN_MEM_VREAD_INT(u16, uint16_t)
LUMEN_MEM_VREAD_INT(u32, uint32_t)
LumenVal lumen_mem_vread_u64(LumenVal a) {
    uint64_t v = *(volatile uint64_t *)lumen_mem_ptr(a, "mem.vread_u64");
    return lumen_from_int((int64_t)v);
}
LUMEN_MEM_VREAD_INT(i32, int32_t)
LUMEN_MEM_VREAD_INT(i64, int64_t)

LUMEN_MEM_VWRITE_INT(u8, uint8_t)
LUMEN_MEM_VWRITE_INT(u16, uint16_t)
LUMEN_MEM_VWRITE_INT(u32, uint32_t)
LumenVal lumen_mem_vwrite_u64(LumenVal a, LumenVal v) {
    uint64_t x = (uint64_t)lumen_require_int(v, "mem.vwrite_u64: value must be int");
    *(volatile uint64_t *)lumen_mem_ptr(a, "mem.vwrite_u64") = x;
    return lumen_nil();
}
LUMEN_MEM_VWRITE_INT(i32, int32_t)
LUMEN_MEM_VWRITE_INT(i64, int64_t)
