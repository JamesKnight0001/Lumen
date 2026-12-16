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
#include <signal.h>
#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#endif

#ifdef _WIN32
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <process.h>
#include <malloc.h>
#include <fcntl.h>
#include <io.h>
#define popen _popen
#define pclose _pclose
#else
#include <sys/wait.h>
#include <sys/mman.h>
#include <pthread.h>
#include <sched.h>
#include <poll.h>
#include <dlfcn.h>
#include <sys/file.h>
#endif

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__cplusplus)
#define LUMEN_TLS _Thread_local
#elif defined(__GNUC__) || defined(__clang__)
#define LUMEN_TLS __thread
#else
#define LUMEN_TLS
#endif

#ifdef _WIN32
typedef SRWLOCK LumenLock;
typedef CONDITION_VARIABLE LumenCond;
#define LUMEN_LOCK_INIT SRWLOCK_INIT
#define LUMEN_COND_INIT CONDITION_VARIABLE_INIT
static inline void lumen_lock_init(LumenLock *l) { InitializeSRWLock(l); }
static inline void lumen_lock_acq(LumenLock *l) { AcquireSRWLockExclusive(l); }
static inline void lumen_lock_rel(LumenLock *l) { ReleaseSRWLockExclusive(l); }
static inline void lumen_cond_init(LumenCond *c) { InitializeConditionVariable(c); }
static inline void lumen_cond_wait(LumenCond *c, LumenLock *l) { SleepConditionVariableSRW(c, l, INFINITE, 0); }
static inline void lumen_cond_broadcast(LumenCond *c) { WakeAllConditionVariable(c); }
static inline void lumen_cond_signal(LumenCond *c) { WakeConditionVariable(c); }
#else
typedef pthread_mutex_t LumenLock;
typedef pthread_cond_t LumenCond;
#define LUMEN_LOCK_INIT PTHREAD_MUTEX_INITIALIZER
#define LUMEN_COND_INIT PTHREAD_COND_INITIALIZER
static inline void lumen_lock_init(LumenLock *l) { pthread_mutex_init(l, NULL); }
static inline void lumen_lock_acq(LumenLock *l) { pthread_mutex_lock(l); }
static inline void lumen_lock_rel(LumenLock *l) { pthread_mutex_unlock(l); }
static inline void lumen_cond_init(LumenCond *c) { pthread_cond_init(c, NULL); }
static inline void lumen_cond_wait(LumenCond *c, LumenLock *l) { pthread_cond_wait(c, l); }
static inline void lumen_cond_broadcast(LumenCond *c) { pthread_cond_broadcast(c); }
static inline void lumen_cond_signal(LumenCond *c) { pthread_cond_signal(c); }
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
#define OBJ_INT64  7

typedef struct {
    int kind;
    int rc;
    int gc_mark;
} LumenObj;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    int64_t val;
} LumenInt64;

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
    int32_t op_table_id;
    const char *name;
    size_t nfields;
    const char **field_names;
    LumenVal *field_vals;
} LumenStruct;

typedef struct {
    uint32_t slot; // 0 = empty, otherwise one plus the entry's order slot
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
    size_t used; // order slots, including deletions
    size_t cap;
    LumenMapEntry *entries;

    LumenMapBucket *buckets;
    size_t idx_cap;
} LumenMap;

// Tag 4 is private to map storage. The nil tag and the canonical NaN
// both have distinct encodings, so either can occupy a live slot.
#define MAP_VACANT_KEY (QNAN | (UINT64_C(4) << TAG_SHIFT))

static inline const LumenMapEntry *map_next_entry(const LumenMap *m, size_t *cursor) {
    while (*cursor < m->used) {
        const LumenMapEntry *entry = &m->entries[(*cursor)++];
        if (entry->key != MAP_VACANT_KEY) return entry;
    }
    return NULL;
}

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
static void *xalloc(size_t n);
static void gc_register(void *o);
static LumenVal box_ptr(void *p) {
    return QNAN | SIGN | ((uint64_t)(uintptr_t)p & PAYLOAD_MASK);
}
static void *unbox_ptr(LumenVal v) {
    return (void *)(uintptr_t)(v & PAYLOAD_MASK);
}
static int tag_of(LumenVal v) { return (int)((v >> TAG_SHIFT) & 0x7); }
int lumen_is_ptr(LumenVal v)   { return is_boxed(v) && (v & SIGN); }

LumenVal lumen_from_int(int64_t n) {
    if (n >= -(INT64_C(1) << 47) && n < (INT64_C(1) << 47)) {
        return QNAN | ((uint64_t)TAG_INT << TAG_SHIFT) | ((uint64_t)n & PAYLOAD_MASK);
    }
    LumenInt64 *o = (LumenInt64 *)xalloc(sizeof(LumenInt64));
    gc_register(o);
    o->kind = OBJ_INT64;
    o->rc = 1;
    o->val = n;
    return box_ptr(o);
}

static inline int64_t lumen_wrap48_bits(uint64_t bits) {
    bits &= PAYLOAD_MASK;
    if (bits & INT_SIGN_BIT) return (int64_t)bits - (INT64_C(1) << 48);
    return (int64_t)bits;
}

static inline int64_t lumen_i64_add(int64_t a, int64_t b) {
    return (int64_t)((uint64_t)a + (uint64_t)b);
}

static inline int64_t lumen_i64_sub(int64_t a, int64_t b) {
    return (int64_t)((uint64_t)a - (uint64_t)b);
}

static inline int64_t lumen_i64_mul(int64_t a, int64_t b) {
    return (int64_t)((uint64_t)a * (uint64_t)b);
}

static inline int64_t lumen_i64_neg(int64_t a) {
    return (int64_t)(UINT64_C(0) - (uint64_t)a);
}

int64_t lumen_to_int(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_INT64) return ((LumenInt64 *)o)->val;
        return 0;
    }
    uint64_t p = v & PAYLOAD_MASK;
    return lumen_wrap48_bits(p);
}

LumenVal lumen_true(void)  { return QNAN | ((uint64_t)TAG_BOOL << TAG_SHIFT) | 1; }
LumenVal lumen_false(void) { return QNAN | ((uint64_t)TAG_BOOL << TAG_SHIFT) | 0; }
LumenVal lumen_bool(int b) { return b ? lumen_true() : lumen_false(); }
LumenVal lumen_nil(void)   { return QNAN | ((uint64_t)TAG_NIL << TAG_SHIFT); }

int is_int(LumenVal v) {
    if (!is_boxed(v)) return 0;
    if (!(v & SIGN)) return tag_of(v) == TAG_INT;
    LumenObj *o = (LumenObj *)unbox_ptr(v);
    return o && o->kind == OBJ_INT64;
}
int lumen_is_bool(LumenVal v)  { return is_boxed(v) && !(v & SIGN) && tag_of(v) == TAG_BOOL; }
int lumen_is_nil(LumenVal v)   { return is_boxed(v) && !(v & SIGN) && tag_of(v) == TAG_NIL; }

// volatile so the line update can't be reordered/elided across the custom
// setjmp/longjmp. noinline so LTO can't inline it into a caller (which would
// turn the call into a reorderable store and scramble the reported fault line).
// Keep lumen_current_line non-TLS so asm/llvm direct symbol stores stay ABI-compatible,
// while worker threads also update lumen_tls_line via lumen_set_line.
volatile uint32_t lumen_current_line = 0;
static LUMEN_TLS uint32_t lumen_tls_line = 0;
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_set_line(uint32_t n) {
    lumen_tls_line = n;
    lumen_current_line = n;
}

#include <stdint.h>
// Win64 callee-saved state that a longjmp must restore: rbx, rbp, r12-r15,
// rdi, rsi, the caller's rsp, and the return address (8 bytes each), then
// xmm6-15 (16 bytes each). lumen_die and other callees clobber rsi/rdi/xmm,
// and the resume path (a second "return" of returns_twice setjmp) may use any
// callee-saved register — so all of them must round-trip.
typedef struct {
    void *slot[11];   // 0:rbx 1:rbp 2:r12 3:r13 4:r14 5:r15 6:rdi 7:rsi 8:rsp 9:ret
    char xmm[10][16]; // xmm6..xmm15
} LumenJmp;
static LUMEN_TLS LumenJmp *lumen_try_stack = NULL;
static LUMEN_TLS int lumen_try_depth = 0;
static LUMEN_TLS int *lumen_try_arena = NULL; // arena frame depth at each try entry
static LUMEN_TLS int lumen_try_cap = 0;
static LUMEN_TLS int arena_depth = 0;                // current arena frame depth
static LUMEN_TLS char lumen_err_buf[512];
static LUMEN_TLS LumenVal async_spawn_q = 0;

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

#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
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
int lumen_setjmp(LumenJmp *buf) { (void)buf; return 0; }
void lumen_longjmp(LumenJmp *buf, int val) {
    (void)buf; (void)val;
    lumen_die("try/catch is not yet supported on this host ABI");
    abort();
}
#endif

#if defined(__GNUC__) || defined(__clang__)
#define LUMEN_NOINLINE __attribute__((noinline))
#else
#define LUMEN_NOINLINE
#endif

LUMEN_NOINLINE LumenJmp *lumen_try_push(void) {
    if (lumen_try_depth >= lumen_try_cap) {
        int ncap = lumen_try_cap ? lumen_try_cap * 2 : 32;
        LumenJmp *ns = realloc(lumen_try_stack, (size_t)ncap * sizeof(LumenJmp));
        if (!ns) {
            fprintf(stderr, "lumen: out of memory growing try stack\n");
            exit(1);
        }
        lumen_try_stack = ns;
        int *na = realloc(lumen_try_arena, (size_t)ncap * sizeof(int));
        if (!na) {
            fprintf(stderr, "lumen: out of memory growing try stack\n");
            exit(1);
        }
        lumen_try_arena = na;
        lumen_try_cap = ncap;
    }
    lumen_try_arena[lumen_try_depth] = arena_depth; // remember arena frame for unwind
    return &lumen_try_stack[lumen_try_depth++];
}

LUMEN_NOINLINE void lumen_try_pop(void) {
    if (lumen_try_depth > 0) lumen_try_depth--;
}

// On a caught exception the stack unwinds via longjmp, skipping the normal
// lumen_arena_reset at each intervening function's return. Roll the arena back
// to where the catching try began so those frames' objects are bulk-freed.
LUMEN_NOINLINE void lumen_try_unwind_arena(void) {
    extern void lumen_arena_reset(int64_t);
    if (lumen_try_arena && lumen_try_depth >= 0 && lumen_try_depth < lumen_try_cap) {
        lumen_arena_reset((int64_t)lumen_try_arena[lumen_try_depth]);
    }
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
__attribute__((noreturn, noinline))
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
    uint32_t line = lumen_tls_line ? lumen_tls_line : lumen_current_line;
    if (line)
        fprintf(stderr, "error: %s\n  --> line %u\n", msg, line);
    else
        fprintf(stderr, "error: %s\n", msg);
    lumen_print_stack_trace();
    exit(1);
}

LumenVal lumen_to_str(LumenVal v);

LumenVal lumen_raise(LumenVal msg) {
    LumenVal sv = lumen_to_str(msg);
    lumen_die(lumen_cstr(sv));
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

static int lumen_double_to_int(double d, const char *what) {
    return lumen_i64_to_int(lumen_double_to_i64(d, what), what);
}

static int64_t lumen_live_allocs = 0;
static int64_t lumen_total_allocs = 0;

int64_t lumen_allocs_since_gc = 0;
static LUMEN_TLS int64_t tls_allocs_since_gc = 0;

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
    __atomic_add_fetch(&lumen_live_allocs, 1, __ATOMIC_RELAXED);
    __atomic_add_fetch(&lumen_total_allocs, 1, __ATOMIC_RELAXED);
    __atomic_add_fetch(&lumen_allocs_since_gc, 1, __ATOMIC_RELAXED);
    tls_allocs_since_gc++;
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

// gc_set is an open-addressed pointer hash set mirroring gc_objects. It lets the
// conservative scanner answer "is this word a pointer we manage?" in O(1) so a
// random stack word that merely looks like a pointer is not treated as live.
static LUMEN_TLS void **gc_set = NULL;
static LUMEN_TLS size_t gc_set_cap = 0;
static LUMEN_TLS size_t gc_set_len = 0;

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
                size_t cursor = 0;
                const LumenMapEntry *entry;
                while ((entry = map_next_entry(m, &cursor))) {
                    gc_markval(entry->key);
                    gc_markval(entry->val);
                }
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
                size_t cursor = 0;
                const LumenMapEntry *entry;
                while ((entry = map_next_entry(m, &cursor))) {
                    gc_visit(entry->key);
                    gc_visit(entry->val);
                }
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

static void gc_run_finalizers(size_t start, size_t end);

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

    for (size_t i = 0; i < gc_count; i++) ((LumenObj *)gc_objects[i])->gc_mark = 0;
    gc_gray_len = 0;

    gc_scan(lo, hi);
    arena_roots(); // keep heap objects that only an arena object references
    gc_mark_callback_roots();
    gc_mark_handle_roots();
    gc_mark_thread_and_channel_roots();
    gc_mark_collection_roots();
    if (async_spawn_q) gc_markval(async_spawn_q);

    size_t sweep_start = major ? 0 : gc_old;
    size_t end = gc_count;
    gc_run_finalizers(sweep_start, end);
    size_t w = sweep_start;
    for (size_t i = sweep_start; i < end; i++) {
        LumenObj *o = (LumenObj *)gc_objects[i];
        if (o->gc_mark) gc_objects[w++] = o;
        else gc_free(o);
    }
    // Preserve any heap objects allocated while running __drop__ finalizers.
    for (size_t i = end; i < gc_count; i++) {
        gc_objects[w++] = gc_objects[i];
    }
    gc_count = w;
    gc_old = w;
    if (major) {
        gc_minor_runs = 0;
        gcset_rebuild();
    } else if (w != end) {
        // The mirror set only changes when the registry changed; skipping the
        // O(heap) rebuild when a minor freed nothing makes no-op minors cheap.
        gcset_rebuild();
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
    gc_is_main_thread = 1;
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

static void lumen_tls_thread_init(void *stack_anchor) {
    gc_is_main_thread = 0;
    gc_stack_bottom = stack_anchor;
    gc_threshold = 512;
    gc_pause_depth = 0;
    lumen_try_stack = NULL;
    lumen_try_arena = NULL;
    lumen_try_depth = 0;
    lumen_try_cap = 0;
    arena_depth = 0;
    tls_allocs_since_gc = 0;
    lumen_tls_line = 0;
    async_spawn_q = 0;
}

static void lumen_tls_thread_cleanup(void) {
    gc_adopt_donate_tls();
    xfree(gc_objects);
    gc_objects = NULL;
    gc_count = 0;
    gc_old = 0;
    gc_cap = 0;
    free(gc_set);
    gc_set = NULL;
    gc_set_cap = 0;
    gc_set_len = 0;
    xfree(gc_gray);
    gc_gray = NULL;
    gc_gray_len = 0;
    gc_gray_cap = 0;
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
    lumen_try_depth = 0;
    lumen_try_cap = 0;
    async_spawn_q = 0;
    gc_stack_bottom = NULL;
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
    return 0;
}

void lumen_thread_detach(void) {
    if (gc_stack_bottom) {
        lumen_tls_thread_cleanup();
    }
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
enum {
    LUMEN_OP_ADD = 0,
    LUMEN_OP_SUB = 1,
    LUMEN_OP_MUL = 2,
    LUMEN_OP_DIV = 3,
    LUMEN_OP_MOD = 4,
    LUMEN_OP_MATMUL = 5,
    LUMEN_OP_EQ = 6,
    LUMEN_OP_LT = 7,
    LUMEN_OP_NEG = 8,
    LUMEN_OP_LEN = 9,
    LUMEN_OP_STR = 10,
    LUMEN_OP_GETITEM = 11,
    LUMEN_OP_SETITEM = 12,
    LUMEN_OP_CALL = 13,
    LUMEN_OP_NE = 14,
    LUMEN_OP_LE = 15,
    LUMEN_OP_GT = 16,
    LUMEN_OP_GE = 17,
    LUMEN_OP_POW = 18,
    LUMEN_OP_FLOORDIV = 19,
    LUMEN_OP_BITAND = 20,
    LUMEN_OP_BITOR = 21,
    LUMEN_OP_BITXOR = 22,
    LUMEN_OP_SHL = 23,
    LUMEN_OP_SHR = 24,
    LUMEN_OP_BITNOT = 25,
    LUMEN_OP_CONTAINS = 26,
    LUMEN_OP_BOOL = 27,
    LUMEN_OP_REPR = 28,
    LUMEN_OP_HASH = 29,
    LUMEN_OP_DROP = 30,
    LUMEN_OP_ITER = 31,
    LUMEN_OP_NEXT = 32,
    LUMEN_OP_STEP = 33,
    LUMEN_OP_COUNT = 34
};

typedef struct {
    const char *name;
    void *ops[LUMEN_OP_COUNT];
    int call_arity;
} LumenOpTable;

static LumenOpTable *lumen_op_tables = NULL;
static int lumen_op_count = 0;
static int lumen_op_cap = 0;
static int lumen_has_ops = 0;

static LumenOpTable *lumen_find_op_table_by_name(const char *name) {
    if (!lumen_has_ops || !name) return NULL;
    for (int i = 0; i < lumen_op_count; i++) {
        if (lumen_op_tables[i].name == name || strcmp(lumen_op_tables[i].name, name) == 0)
            return &lumen_op_tables[i];
    }
    return NULL;
}

static LumenOpTable *lumen_find_op_table(LumenVal v) {
    if (!lumen_has_ops || !lumen_is_ptr(v)) return NULL;
    LumenObj *o = unbox_ptr(v);
    if (o->kind != OBJ_STRUCT) return NULL;
    LumenStruct *s = (LumenStruct *)o;
    if (s->op_table_id >= 0 && s->op_table_id < lumen_op_count) {
        return &lumen_op_tables[s->op_table_id];
    }
    if (s->op_table_id == -1) return NULL;
    LumenOpTable *t = lumen_find_op_table_by_name(s->name);
    if (t) {
        s->op_table_id = (int32_t)(t - lumen_op_tables);
        return t;
    }
    s->op_table_id = -1;
    return NULL;
}

static void *lumen_find_op(LumenVal v, int op_id) {
    LumenOpTable *t = lumen_find_op_table(v);
    if (!t || op_id < 0 || op_id >= LUMEN_OP_COUNT) return NULL;
    return t->ops[op_id];
}

static void gc_run_finalizers(size_t start, size_t end) {
    if (!lumen_has_ops) return;
    gc_pause_depth++;
    for (size_t i = start; i < end; i++) {
        LumenObj *o = (LumenObj *)gc_objects[i];
        if (!o->gc_mark && o->kind == OBJ_STRUCT) {
            LumenVal sv = box_ptr(o);
            void *drop_fn = lumen_find_op(sv, LUMEN_OP_DROP);
            if (drop_fn) {
                ((LumenVal (*)(LumenVal))drop_fn)(sv);
            }
        }
    }
    gc_pause_depth--;
}

void lumen_register_op(const char *struct_name, int32_t op_id, void *fn_ptr, int32_t arity) {
    if (!struct_name || op_id < 0 || op_id >= LUMEN_OP_COUNT || !fn_ptr) return;
    lumen_has_ops = 1;
    LumenOpTable *t = lumen_find_op_table_by_name(struct_name);
    if (!t) {
        if (lumen_op_count == lumen_op_cap) {
            lumen_op_cap = lumen_op_cap ? lumen_op_cap * 2 : 16;
            lumen_op_tables = xrealloc(lumen_op_tables, (size_t)lumen_op_cap * sizeof(LumenOpTable));
        }
        t = &lumen_op_tables[lumen_op_count++];
        memset(t, 0, sizeof(*t));
        t->name = struct_name;
        t->call_arity = -1;
    }
    t->ops[op_id] = fn_ptr;
    if (op_id == LUMEN_OP_CALL) t->call_arity = (int)arity - 1;
}

int64_t lumen_len(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_LIST) return (int64_t)((LumenList *)o)->len;
        if (o->kind == OBJ_STR)  return (int64_t)((LumenStr *)o)->len;
        if (o->kind == OBJ_MAP)  return (int64_t)((LumenMap *)o)->len;
        if (o->kind == OBJ_STRUCT) {
            void *fn = lumen_find_op(v, LUMEN_OP_LEN);
            if (fn) {
                LumenVal rv = ((LumenVal (*)(LumenVal))fn)(v);
                return lumen_require_int(rv, "__len__ must return int");
            }
        }
    }
    lumen_die("len() of non-collection");
}

LumenVal lumen_struct_new(const char *name, int64_t nfields, const char **field_names) {
    if (nfields < 0) lumen_die("struct field count must be >= 0");
    LumenStruct *s = xalloc(sizeof(LumenStruct));
    gc_register(s);
    s->kind = OBJ_STRUCT;
    s->rc = 1;
    s->op_table_id = -2;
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
    if (lumen_has_ops) {
        LumenOpTable *t = lumen_find_op_table_by_name(name);
        if (t && t->ops[LUMEN_OP_DROP]) return lumen_struct_new(name, nfields, field_names);
    }
    if (nfields < 0) lumen_die("struct field count must be >= 0");
    LumenStruct *s = arena_alloc(sizeof(LumenStruct));
    arena_track(s);
    s->kind = OBJ_STRUCT;
    s->rc = ARENA_RC;
    s->op_table_id = -2;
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
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_ADD);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (lumen_is_ptr(a) && lumen_is_ptr(b)) {
        LumenObj *o = unbox_ptr(a);
        if (o->kind == OBJ_STR) return lumen_str_concat(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_add(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) + as_num(b));
}
LumenVal lumen_sub(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SUB);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_sub(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) - as_num(b));
}
LumenVal lumen_mul(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MUL);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_mul(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num(a) * as_num(b));
}
LumenVal lumen_matmul(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MATMUL);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    lumen_die("operator '@' requires a struct implementing __matmul__");
    return lumen_nil();
}

LumenVal lumen_pow(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_POW);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) {
        int64_t base = lumen_to_int(a);
        int64_t exp = lumen_to_int(b);
        if (exp >= 0) {
            // Exponentiation by squaring with 64-bit wrapping multiply.
            int64_t acc = 1;
            int64_t b = base;
            int64_t e = exp;
            while (e > 0) {
                if (e & 1) acc = lumen_i64_mul(acc, b);
                e >>= 1;
                if (e) b = lumen_i64_mul(b, b);
            }
            return lumen_from_int(acc);
        }
        return lumen_from_double(pow((double)base, (double)exp));
    }
    return lumen_from_double(pow(as_num(a), as_num(b)));
}
LumenVal lumen_div(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_DIV);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("division by zero"); }
        if (av == INT64_MIN && d == -1) return lumen_from_int(INT64_MIN);
        return lumen_from_int(av / d);
    }
    return lumen_from_double(as_num(a) / as_num(b));
}
LumenVal lumen_floordiv(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_FLOORDIV);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("division by zero"); }
        if (av == INT64_MIN && d == -1) return lumen_from_int(INT64_MIN);
        int64_t q = av / d;
        int64_t r = av % d;
        if (r != 0 && ((av ^ d) < 0)) q -= 1;
        return lumen_from_int(q);
    }
    return lumen_from_double(floor(as_num(a) / as_num(b)));
}
LumenVal lumen_mod(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MOD);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("modulo by zero"); }
        if (av == INT64_MIN && d == -1) return lumen_from_int(0);
        return lumen_from_int(av % d);
    }
    double bb = as_num(b);
    return lumen_from_double(fmod(as_num(a), bb));
}
LumenVal lumen_neg(LumenVal a) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_NEG);
        if (fn) return ((LumenVal (*)(LumenVal))fn)(a);
    }
    if (is_int(a)) return lumen_from_int(lumen_i64_neg(lumen_to_int(a)));
    return lumen_from_double(-as_num(a));
}
LumenVal lumen_bitnot(LumenVal a) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITNOT);
        if (fn) return ((LumenVal (*)(LumenVal))fn)(a);
    }
    int64_t ia = lumen_require_int(a, "bitwise '~' expects int");
    return lumen_from_int(~ia);
}
LumenVal lumen_bitand(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITAND);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (!both_int(a, b)) lumen_die("bitwise '&' expects int");
    return lumen_from_int(lumen_to_int(a) & lumen_to_int(b));
}
LumenVal lumen_bitor(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITOR);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (!both_int(a, b)) lumen_die("bitwise '|' expects int");
    return lumen_from_int(lumen_to_int(a) | lumen_to_int(b));
}
LumenVal lumen_bitxor(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITXOR);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (!both_int(a, b)) lumen_die("bitwise '^' expects int");
    return lumen_from_int(lumen_to_int(a) ^ lumen_to_int(b));
}
LumenVal lumen_shl(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SHL);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (!both_int(a, b)) lumen_die("bitwise '<<' expects int");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 64) return lumen_from_int(0);
    return lumen_from_int((int64_t)((uint64_t)ia << (unsigned)ib));
}
LumenVal lumen_shr(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SHR);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (!both_int(a, b)) lumen_die("bitwise '>>' expects int");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 64) return lumen_from_int(ia < 0 ? -1 : 0);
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
    if (both_int(a, b)) {
        int64_t x = lumen_to_int(a), y = lumen_to_int(b);
        return x < y ? -1 : (x > y ? 1 : 0);
    }
    double x = as_num(a), y = as_num(b);
    return x < y ? -1 : (x > y ? 1 : 0);
}
int lumen_truthy(LumenVal v);

LumenVal lumen_lt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LT);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
    }
    return lumen_bool(num_cmp(a, b) < 0);
}
LumenVal lumen_le(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LE);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(b, a)));
    }
    return lumen_bool(num_cmp(a, b) <= 0);
}
LumenVal lumen_gt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GT);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(b, a)));
    }
    return lumen_bool(num_cmp(a, b) > 0);
}
LumenVal lumen_ge(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GE);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(a, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(a, b)));
    }
    return lumen_bool(num_cmp(a, b) >= 0);
}

int lumen_truthy(LumenVal v) {
    if (lumen_is_bool(v)) return (int)(v & 1);
    if (lumen_is_nil(v))  return 0;
    if (lumen_has_ops) {
        void *fn = lumen_find_op(v, LUMEN_OP_BOOL);
        if (fn) {
            LumenVal rv = ((LumenVal (*)(LumenVal))fn)(v);
            if (!lumen_is_bool(rv)) lumen_die("__bool__ must return bool");
            return (int)(rv & 1);
        }
    }
    lumen_die("condition must be a bool (strict truthiness)");
}

static int vals_eq(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_EQ);
        if (fn) return lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b));
    }
    /* Pointer-identity fast path (O2): the SAME heap object is always equal to
       itself (interned/repeated string keys hit this constantly). Pointers
       only - raw double bit-patterns must fall through so NaN stays unequal
       to itself, matching the interpreter. */
    if (lumen_is_ptr(a) && a == b) return 1;
    if (is_int(a) && is_int(b)) return lumen_to_int(a) == lumen_to_int(b);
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
LumenVal lumen_ne(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_NE);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
    }
    return lumen_bool(!vals_eq(a, b));
}

static inline size_t hash_word(uint64_t word) {
    return (size_t)(word * UINT64_C(0x9E3779B97F4A7C15));
}

static size_t nonint_hash(LumenVal v) {
    uint64_t h;
    // A whole-valued float hashes like an int with the same numeric value.
    if (is_double(v)) {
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
    } else if (lumen_has_ops && lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_STRUCT) {
        void *fn = lumen_find_op(v, LUMEN_OP_HASH);
        if (fn) {
            LumenVal hv = ((LumenVal (*)(LumenVal))fn)(v);
            h = (uint64_t)lumen_require_int(hv, "__hash__ must return int");
        } else {
            h = (uint64_t)v;
        }
    } else {

        h = (uint64_t)v;
    }

    return hash_word(h);
}

// Keep integer hashing small enough to inline in map probes.
static inline size_t val_hash(LumenVal v) {
    if (is_int(v)) return hash_word((uint64_t)lumen_to_int(v));
    return nonint_hash(v);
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
            void *repr_fn = !top ? lumen_find_op(v, LUMEN_OP_REPR) : NULL;
            void *str_fn = repr_fn ? repr_fn : lumen_find_op(v, LUMEN_OP_STR);
            if (str_fn) {
                LumenVal sv = ((LumenVal (*)(LumenVal))str_fn)(v);
                if (!lumen_is_ptr(sv) || ((LumenObj *)unbox_ptr(sv))->kind != OBJ_STR)
                    lumen_die(repr_fn ? "__repr__ must return str" : "__str__ must return str");
                LumenStr *ss = (LumenStr *)unbox_ptr(sv);
                fwrite(ss->data, 1, ss->len, stdout);
                return;
            }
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
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                print_inner(entry->key, depth + 1);
                printf(": ");
                print_inner(entry->val, depth + 1);
                if (--remaining) printf(", ");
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
    if (is_double(v) || v == LUMEN_CANON_NAN) {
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
            void *repr_fn = !top ? lumen_find_op(v, LUMEN_OP_REPR) : NULL;
            void *str_fn = repr_fn ? repr_fn : lumen_find_op(v, LUMEN_OP_STR);
            if (str_fn) {
                LumenVal sv = ((LumenVal (*)(LumenVal))str_fn)(v);
                if (!lumen_is_ptr(sv) || ((LumenObj *)unbox_ptr(sv))->kind != OBJ_STR)
                    lumen_die(repr_fn ? "__repr__ must return str" : "__str__ must return str");
                LumenStr *ss = (LumenStr *)unbox_ptr(sv);
                sb_puts_len(b, ss->data, ss->len);
                return;
            }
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
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                sfmt_val(b, entry->key, 0, depth + 1);
                sb_puts(b, ": ");
                sfmt_val(b, entry->val, 0, depth + 1);
                if (--remaining) sb_puts(b, ", ");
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

uint8_t lumen_export_bool(LumenVal v) {
    if (!lumen_is_bool(v)) lumen_die("export: function declared -> bool returned a non-bool");
    return (uint8_t)(v & 1);
}

LumenVal lumen_likely(LumenVal v) { return lumen_bool(lumen_truthy(v)); }
LumenVal lumen_unlikely(LumenVal v) { return lumen_bool(lumen_truthy(v)); }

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
    lumen_lock_acq(&lumen_handles_lock);
    size_t idx = lumen_handles_len;
    for (size_t i = 0; i < lumen_handles_len; i++) {
        if (!lumen_handles[i].used) { idx = i; break; }
    }
    if (idx == lumen_handles_len) {
        if (lumen_handles_len == lumen_handles_cap) {
            lumen_handles_cap = lumen_handles_cap ? lumen_handles_cap * 2 : 64;
            lumen_handles = xrealloc(lumen_handles, lumen_handles_cap * sizeof(LumenHandle));
            if (!lumen_handles) { lumen_lock_rel(&lumen_handles_lock); lumen_die("export: handle table out of memory"); }
        }
        lumen_handles_len++;
        lumen_handles[idx].gen = 0;
    }
    LumenHandle *h = &lumen_handles[idx];
    h->used = 1;
    h->val = v;
    int64_t tok = (int64_t)lumen_handle_token(idx, h->gen & LUMEN_HANDLE_GEN_MASK);
    lumen_lock_rel(&lumen_handles_lock);
    return tok;
}

LumenVal lumen_handle_get(LumenVal hv) {
    int64_t tok = lumen_require_int(hv, "handle_get: handle is not an integer token");
    lumen_lock_acq(&lumen_handles_lock);
    LumenHandle *h = lumen_handle_lookup((uint64_t)tok);
    if (!h) { lumen_lock_rel(&lumen_handles_lock); lumen_die("handle_get: invalid or released handle"); }
    LumenVal v = h->val;
    lumen_lock_rel(&lumen_handles_lock);
    return v;
}

int32_t lumen_handle_release(uint64_t token) {
    lumen_lock_acq(&lumen_handles_lock);
    LumenHandle *h = lumen_handle_lookup(token);
    if (!h) { lumen_lock_rel(&lumen_handles_lock); return -1; }
    h->used = 0;
    h->val = lumen_nil();
    h->gen = (h->gen + 1) & LUMEN_HANDLE_GEN_MASK;
    lumen_lock_rel(&lumen_handles_lock);
    return 0;
}

LumenVal lumen_handle_release_val(LumenVal hv) {
    int64_t tok = lumen_require_int(hv, "handle_release: handle is not an integer token");
    return lumen_from_int(lumen_handle_release((uint64_t)tok));
}

// Error text for fallible exports. Cleared on a successful guarded call; set by
// the wrapper's catch path. The pointer stays valid until the next export call.
static LUMEN_TLS char lumen_last_error_buf[512];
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

static int64_t lumen_num_to_i64(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    return lumen_double_to_i64(as_num(v), what);
}

LumenVal lumen_math_gcd(LumenVal a, LumenVal b){
    int64_t x = lumen_num_to_i64(a, "gcd number out of range");
    int64_t y = lumen_num_to_i64(b, "gcd number out of range");
    uint64_t ux = x < 0 ? UINT64_C(0) - (uint64_t)x : (uint64_t)x;
    uint64_t uy = y < 0 ? UINT64_C(0) - (uint64_t)y : (uint64_t)y;
    while (uy) { uint64_t t = ux % uy; ux = uy; uy = t; }
    return lumen_from_int((int64_t)ux);
}

LumenVal lumen_math_lcm(LumenVal a, LumenVal b){
    int64_t x = lumen_num_to_i64(a, "lcm number out of range");
    int64_t y = lumen_num_to_i64(b, "lcm number out of range");
    if (x == 0 || y == 0) return lumen_from_int(0);
    uint64_t ux = x < 0 ? UINT64_C(0) - (uint64_t)x : (uint64_t)x;
    uint64_t uy = y < 0 ? UINT64_C(0) - (uint64_t)y : (uint64_t)y;
    uint64_t g = ux, h = uy; while (h) { uint64_t t = g % h; g = h; h = t; }
    return lumen_from_int((int64_t)((ux / g) * uy));
}

LumenVal lumen_math_factorial(LumenVal n){
    int64_t k = lumen_num_to_i64(n, "factorial number out of range");
    if (k < 0) return lumen_from_int(0);
    int64_t r = 1; for (int64_t i = 2; i <= k; i++) r = lumen_i64_mul(r, i);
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
    static double t0 = -1.0;
    double now = gc_now_ms();
    if (t0 < 0.0) t0 = now;
    return lumen_from_int((int64_t)(now - t0));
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

static LUMEN_TLS uint64_t lumen_rng_state = 0x9E3779B97F4A7C15ull;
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
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                LumenVal ks = lumen_to_str(entry->key);
                LumenStr *kstr = unbox_ptr(ks);
                jb_putstr_len(b, kstr->data, kstr->len);
                jb_putc(b, ':');
                json_write(b, entry->val, depth + 1);
                if (--remaining) jb_putc(b, ',');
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
static LumenVal jp_value_d(JP *p, int depth);
static LumenVal jp_value(JP *p) { return jp_value_d(p, 0); }

static void jp_put_utf8(JBuf *b, unsigned cp) {
    if (cp < 0x80) {
        jb_putc(b, (char)cp);
    } else if (cp < 0x800) {
        jb_putc(b, (char)(0xC0 | (cp >> 6)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        jb_putc(b, (char)(0xE0 | (cp >> 12)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp <= 0x10FFFF) {
        jb_putc(b, (char)(0xF0 | (cp >> 18)));
        jb_putc(b, (char)(0x80 | ((cp >> 12) & 0x3F)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else {
        jb_putc(b, (char)0xEF);
        jb_putc(b, (char)0xBF);
        jb_putc(b, (char)0xBD);
    }
}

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
                        char hc = p->s[i];
                        if (!hc) { p->ok = 0; xfree(b.p); return lumen_nil(); }
                        hex[i] = hc;
                    }
                    p->s += 4;
                    unsigned cp = (unsigned)strtoul(hex, NULL, 16);
                    if (cp >= 0xD800 && cp <= 0xDBFF && p->s[0] == '\\' && p->s[1] == 'u') {
                        char lo_hex[5] = {0};
                        int lo_ok = 1;
                        for (int i = 0; i < 4; i++) {
                            char hc = p->s[2 + i];
                            if (!hc) { lo_ok = 0; break; }
                            lo_hex[i] = hc;
                        }
                        if (lo_ok) {
                            unsigned lo = (unsigned)strtoul(lo_hex, NULL, 16);
                            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                                p->s += 6;
                                cp = 0x10000u + ((cp - 0xD800u) << 10) + (lo - 0xDC00u);
                            }
                        }
                    }
                    jp_put_utf8(&b, cp);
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

static LumenVal jp_array(JP *p, int depth) {
    p->s++;
    LumenVal list = lumen_list_new(4);
    jp_ws(p);
    if (*p->s == ']') { p->s++; return list; }
    for (;;) {
        LumenVal el = jp_value_d(p, depth + 1);
        if (!p->ok) return lumen_nil();
        lumen_list_push(list, el);
        jp_ws(p);
        if (*p->s == ',') { p->s++; jp_ws(p); continue; }
        if (*p->s == ']') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return list;
}

static LumenVal jp_object(JP *p, int depth) {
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
        LumenVal val = jp_value_d(p, depth + 1);
        if (!p->ok) return lumen_nil();
        lumen_map_set(map, key, val);
        jp_ws(p);
        if (*p->s == ',') { p->s++; continue; }
        if (*p->s == '}') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return map;
}

static LumenVal jp_value_d(JP *p, int depth) {
    if (depth > 128) { p->ok = 0; return lumen_nil(); }
    jp_ws(p);
    char c = *p->s;
    if (c == '"') return jp_string(p);
    if (c == '{') return jp_object(p, depth);
    if (c == '[') return jp_array(p, depth);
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

#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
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
#else
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    (void)fnptr; (void)obj; (void)nargs; (void)args; (void)out_xmm;
    lumen_die("vcall: COM/vtable calls are only supported on Win64");
    return 0;
}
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
        for (size_t i = 0; i < l->len; i++) s = lumen_i64_add(s, lumen_to_int(l->items[i]));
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
        return lumen_from_int(n < 0 ? lumen_i64_neg(n) : n);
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

LumenVal lumen_fmt_spec(LumenVal val, LumenVal spec_v) {
    LumenStr *ss = (lumen_is_ptr(spec_v) && ((LumenObj *)unbox_ptr(spec_v))->kind == OBJ_STR)
        ? (LumenStr *)unbox_ptr(spec_v) : NULL;
    const char *sp = ss ? ss->data : "";
    size_t slen = ss ? ss->len : 0;
    char fill = ' ';
    char align = 0;
    size_t i = 0;
    if (slen >= 2 && (sp[1] == '<' || sp[1] == '>' || sp[1] == '^')) {
        fill = sp[0];
        align = sp[1];
        i = 2;
    } else if (slen >= 1 && (sp[0] == '<' || sp[0] == '>' || sp[0] == '^')) {
        align = sp[0];
        i = 1;
    }
    if (i < slen && sp[i] == '0' && align == 0) {
        fill = '0';
        align = '=';
        i++;
    }
    size_t width = 0;
    while (i < slen && sp[i] >= '0' && sp[i] <= '9') {
        width = width * 10 + (size_t)(sp[i] - '0');
        i++;
    }
    int has_prec = 0;
    int prec = 6;
    if (i < slen && sp[i] == '.') {
        has_prec = 1;
        i++;
        prec = 0;
        while (i < slen && sp[i] >= '0' && sp[i] <= '9') {
            prec = prec * 10 + (sp[i] - '0');
            i++;
        }
        if (prec > 32) prec = 32;
    }
    char kind = (i < slen) ? sp[i] : 0;
    int is_flt = ((val & QNAN) != QNAN) || val == LUMEN_CANON_NAN;
    int is_num_v = is_int(val) || is_flt;
    char core[512];
    const char *core_p = core;
    size_t core_len = 0;
    LumenVal tmp_str = lumen_nil();
    if (kind == 'd' || kind == 'x' || kind == 'X' || kind == 'o' || kind == 'b') {
        int64_t iv = is_int(val) ? lumen_to_int(val) : (int64_t)as_num(val);
        if (kind == 'd') {
            snprintf(core, sizeof(core), "%lld", (long long)iv);
        } else if (kind == 'x') {
            snprintf(core, sizeof(core), "%llx", (unsigned long long)iv);
        } else if (kind == 'X') {
            snprintf(core, sizeof(core), "%llX", (unsigned long long)iv);
        } else if (kind == 'o') {
            snprintf(core, sizeof(core), "%llo", (unsigned long long)iv);
        } else {
            uint64_t u = (uint64_t)iv;
            char bbuf[70];
            size_t bi = 0;
            if (u == 0) bbuf[bi++] = '0';
            else {
                while (u) { bbuf[bi++] = (u & 1) ? '1' : '0'; u >>= 1; }
            }
            size_t ci = 0;
            while (bi > 0) core[ci++] = bbuf[--bi];
            core[ci] = '\0';
        }
        core_len = strlen(core);
    } else if (kind == 'f' || kind == 'e' || kind == 'E' || (has_prec && is_num_v)) {
        double dv = is_int(val) ? (double)lumen_to_int(val) : as_num(val);
        if (kind == 'e') snprintf(core, sizeof(core), "%.*e", prec, dv);
        else if (kind == 'E') snprintf(core, sizeof(core), "%.*E", prec, dv);
        else snprintf(core, sizeof(core), "%.*f", prec, dv);
        core_len = strlen(core);
    } else {
        tmp_str = lumen_to_str(val);
        LumenStr *ts = (LumenStr *)unbox_ptr(tmp_str);
        core_p = ts->data;
        core_len = ts->len;
        if (has_prec && (size_t)prec < core_len) core_len = (size_t)prec;
    }
    if (width <= core_len) {
        return lumen_str_new_len(core_p, core_len);
    }
    size_t pad = width - core_len;
    size_t total = core_len + pad;
    char *out = (char *)malloc(total + 1);
    char eff_align = align ? align : ((kind || is_num_v) ? '>' : '<');
    if (eff_align == '<') {
        memcpy(out, core_p, core_len);
        memset(out + core_len, fill, pad);
    } else if (eff_align == '^') {
        size_t lpad = pad / 2;
        size_t rpad = pad - lpad;
        memset(out, fill, lpad);
        memcpy(out + lpad, core_p, core_len);
        memset(out + lpad + core_len, fill, rpad);
    } else if (eff_align == '=' && core_len > 0 && (core_p[0] == '-' || core_p[0] == '+')) {
        out[0] = core_p[0];
        memset(out + 1, fill, pad);
        memcpy(out + 1 + pad, core_p + 1, core_len - 1);
    } else {
        memset(out, fill, pad);
        memcpy(out + pad, core_p, core_len);
    }
    out[total] = '\0';
    LumenVal res = lumen_str_new_len(out, total);
    free(out);
    (void)tmp_str;
    return res;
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
    if (obj_kind(recv) == OBJ_STRUCT) {
        void *fn = lumen_find_op(recv, LUMEN_OP_CONTAINS);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(recv, needle)));
        lumen_die("'in' requires a list, map, string, or __contains__ struct");
    }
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
    m->used = 0;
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
    m->used = 0;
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

static size_t idx_empty(const LumenMap *m, size_t h) {
    size_t mask = m->idx_cap - 1;
    size_t i = h & mask;
    while (m->buckets[i].slot) i = (i + 1) & mask;
    return i;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline, cold))
#endif
static void idx_grow(LumenMap *m) {
    size_t cap = lumen_size_mul(m->idx_cap, 2, "map index too large");
    size_t bbytes = lumen_size_mul(cap, sizeof(LumenMapBucket), "map index too large");
    if (m->rc == ARENA_RC) {
        m->buckets = arena_alloc(bbytes);
    } else {
        m->buckets = xrealloc(m->buckets, bbytes);
    }
    m->idx_cap = cap;
    memset(m->buckets, 0, bbytes);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        size_t h = val_hash(entry->key);
        m->buckets[idx_empty(m, h)] = (LumenMapBucket){(uint32_t)cursor, hash_frag(h)};
    }
}

static inline int map_key_eq(LumenVal stored, LumenVal key, int int_key) {
    if (int_key && is_int(stored)) return lumen_to_int(stored) == lumen_to_int(key);
    return !(int_key && is_int(stored)) && vals_eq(stored, key);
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
    size_t i = h & mask;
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
        size_t slot = m->buckets[i].slot - 1;
        size_t home = val_hash(m->entries[slot].key) & mask;
        if (((hole - home) & mask) < ((i - home) & mask)) {
            m->buckets[hole] = m->buckets[i];
            hole = i;
        }
    }
    m->buckets[hole].slot = 0;
}

static void map_compact(LumenMap *m) {
    size_t write = 0, cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        if (write != cursor - 1) {
            // Match the old slot itself because NaN keys are unequal to themselves.
            size_t mask = m->idx_cap - 1;
            size_t i = val_hash(entry->key) & mask;
            while (m->buckets[i].slot != cursor) i = (i + 1) & mask;
            m->buckets[i].slot = (uint32_t)(write + 1);
            m->entries[write] = *entry;
        }
        write++;
    }
    m->used = write;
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
    } else {
        m->entries = xrealloc(m->entries, bytes);
    }
    m->cap = ncap;
}

void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val) {
    LumenMap *m = as_map(mv);
    size_t h = val_hash(key);
    size_t i;
    uint32_t slot = idx_probe(m, key, h, &i);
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
        i = idx_empty(m, h);
    }
    m->entries[m->used++] = (LumenMapEntry){key, val};
    m->buckets[i] = (LumenMapBucket){(uint32_t)m->used, hash_frag(h)};
    m->len = len;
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
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, entry->key);
    return out;
}
LumenVal lumen_map_values(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) lumen_list_push(out, entry->val);
    return out;
}
// items() -> list of [key, value] pairs, in insertion order. Pairs with
// destructuring so `for k, v in m.items()` works.
LumenVal lumen_map_items(LumenVal mv) {
    LumenMap *m = as_map(mv);
    LumenVal out = lumen_list_new((int64_t)m->len);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, entry->key);
        lumen_list_push(pair, entry->val);
        lumen_list_push(out, pair);
    }
    return out;
}

LumenVal lumen_map_remove(LumenVal mv, LumenVal key) {
    LumenMap *m = as_map(mv);
    size_t i;
    uint32_t slot = idx_probe(m, key, val_hash(key), &i);
    if (!slot) return lumen_nil();
    LumenMapEntry *entry = &m->entries[slot - 1];
    LumenVal v = entry->val;
    idx_erase(m, i);
    *entry = (LumenMapEntry){MAP_VACANT_KEY, lumen_nil()};
    m->len--;
    if (m->len <= m->used / 2) map_compact(m);
    return v;
}

LumenVal lumen_index_get(LumenVal obj, LumenVal key) {
    int k = obj_kind(obj);
    if (k == OBJ_STRUCT && lumen_has_ops) {
        void *fn = lumen_find_op(obj, LUMEN_OP_GETITEM);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(obj, key);
    }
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
    if (k == OBJ_STRUCT && lumen_has_ops) {
        void *fn = lumen_find_op(obj, LUMEN_OP_SETITEM);
        if (fn) {
            ((LumenVal (*)(LumenVal, LumenVal, LumenVal))fn)(obj, key, val);
            return;
        }
    }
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

LumenVal *lumen_list_items_ptr(LumenVal obj) {
    if (obj_kind(obj) != OBJ_LIST) return NULL;
    return ((LumenList *)unbox_ptr(obj))->items;
}

int64_t lumen_list_len_fast(LumenVal obj) {
    if (obj_kind(obj) != OBJ_LIST) return -1;
    return (int64_t)((LumenList *)unbox_ptr(obj))->len;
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
        if (l->len > 0) {
            LumenList *out_l = (LumenList *)unbox_ptr(out);
            memcpy(out_l->items, l->items, l->len * sizeof(LumenVal));
            out_l->len = l->len;
        }
        return out;
    }
    return obj;
}

LumenVal lumen_iter_start(LumenVal target) {
    if (lumen_has_ops && obj_kind(target) == OBJ_STRUCT) {
        void *iter_fn = lumen_find_op(target, LUMEN_OP_ITER);
        if (iter_fn) {
            target = ((LumenVal (*)(LumenVal))iter_fn)(target);
        }
        if (obj_kind(target) == OBJ_STRUCT) {
            if (lumen_find_op(target, LUMEN_OP_STEP) || lumen_find_op(target, LUMEN_OP_NEXT)) {
                return target;
            }
        }
    }
    return lumen_iter_prep(target);
}

int64_t lumen_iter_next(LumenVal it, int64_t *idx, LumenVal *out) {
    int k = obj_kind(it);
    if (k == OBJ_LIST) {
        LumenList *l = (LumenList *)unbox_ptr(it);
        if ((size_t)*idx >= l->len) return 0;
        *out = l->items[(*idx)++];
        return 1;
    }
    if (lumen_has_ops && k == OBJ_STRUCT) {
        void *step_fn = lumen_find_op(it, LUMEN_OP_STEP);
        if (step_fn) {
            LumenVal ok = ((LumenVal (*)(LumenVal))step_fn)(it);
            if (!lumen_truthy(ok)) return 0;
            *out = lumen_struct_get(it, "__val");
            return 1;
        }
        void *next_fn = lumen_find_op(it, LUMEN_OP_NEXT);
        if (next_fn) {
            LumenVal v = ((LumenVal (*)(LumenVal))next_fn)(it);
            if (lumen_is_nil(v)) return 0;
            *out = v;
            return 1;
        }
    }
    lumen_die("for-loop target is not iterable");
    return 0;
}

LumenVal lumen_async_push_spawn(LumenVal fut) {
    if (!async_spawn_q || obj_kind(async_spawn_q) != OBJ_LIST) {
        async_spawn_q = lumen_list_new(4);
    }
    lumen_list_push(async_spawn_q, fut);
    return lumen_nil();
}

LumenVal lumen_async_take_spawns(void) {
    if (!async_spawn_q || obj_kind(async_spawn_q) != OBJ_LIST) {
        return lumen_list_new(0);
    }
    LumenVal out = async_spawn_q;
    async_spawn_q = 0;
    return out;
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
typedef LumenVal (*Fn9)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn10)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn11)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn12)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn13)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn14)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn15)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);
typedef LumenVal (*Fn16)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal, LumenVal);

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
        case 9: return ((Fn9)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8]);
        case 10: return ((Fn10)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]);
        case 11: return ((Fn11)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10]);
        case 12: return ((Fn12)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11]);
        case 13: return ((Fn13)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12]);
        case 14: return ((Fn14)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13]);
        case 15: return ((Fn15)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14]);
        case 16: return ((Fn16)code)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15]);
        default: lumen_die("closure call with too many total arguments (max 16)");
    }
    return lumen_nil();
}

static LumenVal call_closure(LumenVal f, LumenVal *args, int argc) {
    if (lumen_has_ops && obj_kind(f) == OBJ_STRUCT) {
        LumenOpTable *t = lumen_find_op_table(f);
        if (t && t->ops[LUMEN_OP_CALL]) {
            if (argc < 0 || argc != t->call_arity) {
                lumen_die("callable struct arity mismatch");
            }
            if (argc > 15) lumen_die("callable struct with too many arguments (max 15)");
            LumenVal buf[16];
            buf[0] = f;
            for (int i = 0; i < argc; i++) buf[1 + i] = args[i];
            return call_dispatch(t->ops[LUMEN_OP_CALL], 1 + argc, buf);
        }
    }
    LumenFunc *fn = as_func(f);
    // `arity` stores user-call arguments; captures are prepended only for the
    // generated machine entry point and are not part of the source arity.
    if (argc < 0 || fn->ncap < 0 || fn->arity < 0 || argc != fn->arity) {
        lumen_die("closure call arity mismatch");
    }
    /* Compare in 64-bit first so a huge (ncap+argc) cannot be folded by an
       optimizer operating on a signed-int UB overflow before the bound fires. */
    if ((int64_t)fn->ncap + (int64_t)argc > 16) lumen_die("closure call with too many total arguments (max 16)");
    int total = fn->ncap + argc;
    LumenVal buf[16];
    for (int i = 0; i < fn->ncap; i++) buf[i] = fn->caps[i];
    for (int i = 0; i < argc; i++) buf[fn->ncap + i] = args[i];
    return call_dispatch(fn->code, total, buf);
}

LumenVal lumen_call_argv(LumenVal f, LumenVal *args, int64_t argc) {
    if (argc < 0 || argc > 16) lumen_die("closure call: argc out of range (max 16)");
    return call_closure(f, args, (int)argc);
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
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) {
        memcpy(s->items, l->items, l->len * sizeof(LumenVal));
        s->len = l->len;
    }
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
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) {
        memcpy(s->items, l->items, l->len * sizeof(LumenVal));
        s->len = l->len;
    }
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

static int64_t cb_dispatch(
    int idx,
    int64_t a0, int64_t a1, int64_t a2, int64_t a3,
    int64_t a4, int64_t a5, int64_t a6, int64_t a7
) {
    lumen_lock_acq(&lumen_cb_lock);
    if (idx < 0 || idx >= LUMEN_CB_POOL || !lumen_cb_used[idx]) {
        lumen_lock_rel(&lumen_cb_lock);
        return 0;
    }
    LumenVal f = lumen_cb_fns[idx];
    lumen_lock_rel(&lumen_cb_lock);

    LumenFunc *fn = as_func(f);
    int n = fn->arity;
    if (n > 8) n = 8;
    LumenVal av[8] = {
        lumen_from_int(a0), lumen_from_int(a1),
        lumen_from_int(a2), lumen_from_int(a3),
        lumen_from_int(a4), lumen_from_int(a5),
        lumen_from_int(a6), lumen_from_int(a7),
    };

    LumenVal r = call_closure(f, av, n);
    return lumen_ffi_argint(r);
}

#define LUMEN_CB_THUNK(H, L) \
    static int64_t lumen_cb_thunk_##H##_##L( \
        int64_t a0, int64_t a1, int64_t a2, int64_t a3, \
        int64_t a4, int64_t a5, int64_t a6, int64_t a7 \
    ) { \
        return cb_dispatch((0x##H * 16 + 0x##L), a0, a1, a2, a3, a4, a5, a6, a7); \
    }

#define LUMEN_CB_ROW(H) \
    LUMEN_CB_THUNK(H, 0) LUMEN_CB_THUNK(H, 1) LUMEN_CB_THUNK(H, 2) LUMEN_CB_THUNK(H, 3) \
    LUMEN_CB_THUNK(H, 4) LUMEN_CB_THUNK(H, 5) LUMEN_CB_THUNK(H, 6) LUMEN_CB_THUNK(H, 7) \
    LUMEN_CB_THUNK(H, 8) LUMEN_CB_THUNK(H, 9) LUMEN_CB_THUNK(H, a) LUMEN_CB_THUNK(H, b) \
    LUMEN_CB_THUNK(H, c) LUMEN_CB_THUNK(H, d) LUMEN_CB_THUNK(H, e) LUMEN_CB_THUNK(H, f)

LUMEN_CB_ROW(0) LUMEN_CB_ROW(1) LUMEN_CB_ROW(2) LUMEN_CB_ROW(3)
LUMEN_CB_ROW(4) LUMEN_CB_ROW(5) LUMEN_CB_ROW(6) LUMEN_CB_ROW(7)
LUMEN_CB_ROW(8) LUMEN_CB_ROW(9) LUMEN_CB_ROW(a) LUMEN_CB_ROW(b)
LUMEN_CB_ROW(c) LUMEN_CB_ROW(d) LUMEN_CB_ROW(e) LUMEN_CB_ROW(f)
#undef LUMEN_CB_ROW
#undef LUMEN_CB_THUNK

#define LUMEN_CB_PTR_ROW(H) \
    (void *)lumen_cb_thunk_##H##_0, (void *)lumen_cb_thunk_##H##_1, (void *)lumen_cb_thunk_##H##_2, (void *)lumen_cb_thunk_##H##_3, \
    (void *)lumen_cb_thunk_##H##_4, (void *)lumen_cb_thunk_##H##_5, (void *)lumen_cb_thunk_##H##_6, (void *)lumen_cb_thunk_##H##_7, \
    (void *)lumen_cb_thunk_##H##_8, (void *)lumen_cb_thunk_##H##_9, (void *)lumen_cb_thunk_##H##_a, (void *)lumen_cb_thunk_##H##_b, \
    (void *)lumen_cb_thunk_##H##_c, (void *)lumen_cb_thunk_##H##_d, (void *)lumen_cb_thunk_##H##_e, (void *)lumen_cb_thunk_##H##_f,

static void *const lumen_cb_thunks[LUMEN_CB_POOL] = {
    LUMEN_CB_PTR_ROW(0) LUMEN_CB_PTR_ROW(1) LUMEN_CB_PTR_ROW(2) LUMEN_CB_PTR_ROW(3)
    LUMEN_CB_PTR_ROW(4) LUMEN_CB_PTR_ROW(5) LUMEN_CB_PTR_ROW(6) LUMEN_CB_PTR_ROW(7)
    LUMEN_CB_PTR_ROW(8) LUMEN_CB_PTR_ROW(9) LUMEN_CB_PTR_ROW(a) LUMEN_CB_PTR_ROW(b)
    LUMEN_CB_PTR_ROW(c) LUMEN_CB_PTR_ROW(d) LUMEN_CB_PTR_ROW(e) LUMEN_CB_PTR_ROW(f)
};
#undef LUMEN_CB_PTR_ROW

LumenVal lumen_cb_register(LumenVal fn) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback: argument must be a function");
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity < 0 || func->arity > 8)
        lumen_die("callback: functions must accept at most 8 arguments");
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (!lumen_cb_used[i]) {
            lumen_cb_used[i] = 1;
            lumen_cb_fns[i] = fn;
            void *thunk = lumen_cb_thunks[i];
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_from_int((int64_t)(intptr_t)thunk);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    lumen_die("callback: too many live callbacks (max 256)");
    return lumen_nil();
}

LumenVal lumen_cffi_callback_free(LumenVal ptr_val) {
    int64_t iv = lumen_require_int(ptr_val, "cffi.callback_free: pointer must be int");
    void *target = (void *)(uintptr_t)iv;
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (lumen_cb_used[i] && lumen_cb_thunks[i] == target) {
            lumen_cb_used[i] = 0;
            lumen_cb_fns[i] = lumen_nil();
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_bool(1);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    return lumen_bool(0);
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
    return (uintptr_t)lumen_to_int(v);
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
    return lumen_from_int((int64_t)p);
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

LumenVal lumen_mem_alloc_aligned(LumenVal szv, LumenVal alv) {
    int64_t sz = lumen_require_int(szv, "mem.alloc_aligned: size must be int");
    int64_t al = lumen_require_int(alv, "mem.alloc_aligned: align must be int");
    if (sz <= 0) return lumen_from_int(0);
    if (al <= 0 || (al & (al - 1)) != 0) lumen_die("mem.alloc_aligned: align must be power of 2");
#ifdef _WIN32
    void *p = _aligned_malloc((size_t)sz, (size_t)al);
#else
    size_t a = (size_t)al < sizeof(void *) ? sizeof(void *) : (size_t)al;
    size_t s = ((size_t)sz + a - 1) & ~(a - 1);
    void *p = aligned_alloc(a, s);
#endif
    if (!p) lumen_die("mem.alloc_aligned: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)p);
}

LumenVal lumen_mem_free_aligned(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.free_aligned: ptr must be int");
#ifdef _WIN32
    _aligned_free(p);
#else
    free(p);
#endif
    return lumen_nil();
}

#ifdef _WIN32
static DWORD lumen_win_prot(int64_t prot) {
    switch (prot) {
        case 1: return PAGE_READONLY;
        case 2: return PAGE_READWRITE;
        case 4: return PAGE_EXECUTE_READ;
        case 6: return PAGE_EXECUTE_READWRITE;
        default: return PAGE_READWRITE;
    }
}
#endif

LumenVal lumen_mem_virtual_alloc(LumenVal szv, LumenVal protv) {
    int64_t sz = lumen_require_int(szv, "mem.virtual_alloc: size must be int");
    int64_t prot = lumen_require_int(protv, "mem.virtual_alloc: prot must be int");
    if (sz <= 0) return lumen_from_int(0);
#ifdef _WIN32
    void *p = VirtualAlloc(NULL, (SIZE_T)sz, MEM_COMMIT | MEM_RESERVE, lumen_win_prot(prot));
    if (!p) lumen_die("mem.virtual_alloc: VirtualAlloc failed");
#else
    int pflags = PROT_READ | ((prot & 2) ? PROT_WRITE : 0) | ((prot & 4) ? PROT_EXEC : 0);
    void *p = mmap(NULL, (size_t)sz, pflags, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) lumen_die("mem.virtual_alloc: mmap failed");
#endif
    return lumen_from_int((int64_t)(uintptr_t)p);
}

LumenVal lumen_mem_virtual_free(LumenVal pv, LumenVal szv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.virtual_free: ptr must be int");
    int64_t sz = lumen_require_int(szv, "mem.virtual_free: size must be int");
    if (!p) return lumen_nil();
#ifdef _WIN32
    (void)sz;
    VirtualFree(p, 0, MEM_RELEASE);
#else
    if (sz > 0) munmap(p, (size_t)sz);
#endif
    return lumen_nil();
}

LumenVal lumen_mem_protect(LumenVal pv, LumenVal szv, LumenVal protv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.protect: ptr must be int");
    int64_t sz = lumen_require_int(szv, "mem.protect: size must be int");
    int64_t prot = lumen_require_int(protv, "mem.protect: prot must be int");
    if (!p || sz <= 0) return lumen_bool(0);
#ifdef _WIN32
    DWORD oldp = 0;
    return lumen_bool(VirtualProtect(p, (SIZE_T)sz, lumen_win_prot(prot), &oldp) != 0);
#else
    int pflags = PROT_READ | ((prot & 2) ? PROT_WRITE : 0) | ((prot & 4) ? PROT_EXEC : 0);
    return lumen_bool(mprotect(p, (size_t)sz, pflags) == 0);
#endif
}

typedef struct {
    void *ptr;
    size_t size;
#ifdef _WIN32
    HANDLE hFile;
    HANDLE hMap;
#endif
} LumenMmapEntry;

static LumenLock lumen_mmap_lock = LUMEN_LOCK_INIT;
static LumenMmapEntry *lumen_mmap_entries = NULL;
static size_t lumen_mmap_len = 0;
static size_t lumen_mmap_cap = 0;

static void lumen_mmap_track(LumenMmapEntry entry) {
    lumen_lock_acq(&lumen_mmap_lock);
    if (lumen_mmap_len == lumen_mmap_cap) {
        size_t ncap = lumen_mmap_cap ? lumen_mmap_cap * 2 : 16;
        LumenMmapEntry *n = (LumenMmapEntry *)realloc(lumen_mmap_entries, ncap * sizeof(LumenMmapEntry));
        if (n) {
            lumen_mmap_entries = n;
            lumen_mmap_cap = ncap;
        }
    }
    if (lumen_mmap_len < lumen_mmap_cap) {
        lumen_mmap_entries[lumen_mmap_len++] = entry;
    }
    lumen_lock_rel(&lumen_mmap_lock);
}

LumenVal lumen_mem_mmap_ro(LumenVal pathv) {
    LumenStr *ps = as_str(pathv);
    const char *path = (ps && ps->data) ? ps->data : "";
    if (!path[0]) return lumen_from_int(0);
#ifdef _WIN32
    HANDLE hf = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return lumen_from_int(0);
    LARGE_INTEGER li;
    if (!GetFileSizeEx(hf, &li) || li.QuadPart <= 0) {
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    HANDLE hm = CreateFileMappingA(hf, NULL, PAGE_READONLY, 0, 0, NULL);
    if (!hm) {
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    void *view = MapViewOfFile(hm, FILE_MAP_READ, 0, 0, 0);
    if (!view) {
        CloseHandle(hm);
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    LumenMmapEntry e = { view, (size_t)li.QuadPart, hf, hm };
    lumen_mmap_track(e);
    return lumen_from_int((int64_t)(uintptr_t)view);
#else
    int fd = open(path, O_RDONLY);
    if (fd < 0) return lumen_from_int(0);
    struct stat st;
    if (fstat(fd, &st) != 0 || st.st_size <= 0) { close(fd); return lumen_from_int(0); }
    void *view = mmap(NULL, (size_t)st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    close(fd);
    if (view == MAP_FAILED) return lumen_from_int(0);
    LumenMmapEntry e = { view, (size_t)st.st_size };
    lumen_mmap_track(e);
    return lumen_from_int((int64_t)(uintptr_t)view);
#endif
}

LumenVal lumen_mem_mmap_rw(LumenVal pathv, LumenVal szv) {
    LumenStr *ps = as_str(pathv);
    const char *path = (ps && ps->data) ? ps->data : "";
    int64_t req = lumen_require_int(szv, "mem.mmap_rw: size must be int");
    if (!path[0] || req <= 0) return lumen_from_int(0);
#ifdef _WIN32
    HANDLE hf = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return lumen_from_int(0);
    LARGE_INTEGER li;
    li.QuadPart = req;
    if (!SetFilePointerEx(hf, li, NULL, FILE_BEGIN) || !SetEndOfFile(hf)) {
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    HANDLE hm = CreateFileMappingA(hf, NULL, PAGE_READWRITE, (DWORD)(req >> 32), (DWORD)(req & 0xFFFFFFFF), NULL);
    if (!hm) {
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    void *view = MapViewOfFile(hm, FILE_MAP_ALL_ACCESS, 0, 0, (SIZE_T)req);
    if (!view) {
        CloseHandle(hm);
        CloseHandle(hf);
        return lumen_from_int(0);
    }
    LumenMmapEntry e = { view, (size_t)req, hf, hm };
    lumen_mmap_track(e);
    return lumen_from_int((int64_t)(uintptr_t)view);
#else
    int fd = open(path, O_RDWR | O_CREAT, 0644);
    if (fd < 0) return lumen_from_int(0);
    if (ftruncate(fd, (off_t)req) != 0) { close(fd); return lumen_from_int(0); }
    void *view = mmap(NULL, (size_t)req, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (view == MAP_FAILED) return lumen_from_int(0);
    LumenMmapEntry e = { view, (size_t)req };
    lumen_mmap_track(e);
    return lumen_from_int((int64_t)(uintptr_t)view);
#endif
}

LumenVal lumen_mem_mmap_size(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.mmap_size: ptr must be int");
    size_t sz = 0;
    lumen_lock_acq(&lumen_mmap_lock);
    for (size_t i = 0; i < lumen_mmap_len; i++) {
        if (lumen_mmap_entries[i].ptr == p) {
            sz = lumen_mmap_entries[i].size;
            break;
        }
    }
    lumen_lock_rel(&lumen_mmap_lock);
    return lumen_from_int((int64_t)sz);
}

LumenVal lumen_mem_munmap(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.munmap: ptr must be int");
    if (!p) return lumen_nil();
    LumenMmapEntry found = {0};
    int hit = 0;
    lumen_lock_acq(&lumen_mmap_lock);
    for (size_t i = 0; i < lumen_mmap_len; i++) {
        if (lumen_mmap_entries[i].ptr == p) {
            found = lumen_mmap_entries[i];
            lumen_mmap_entries[i] = lumen_mmap_entries[--lumen_mmap_len];
            hit = 1;
            break;
        }
    }
    lumen_lock_rel(&lumen_mmap_lock);
    if (hit) {
#ifdef _WIN32
        UnmapViewOfFile(found.ptr);
        CloseHandle(found.hMap);
        CloseHandle(found.hFile);
#else
        munmap(found.ptr, found.size);
#endif
    }
    return lumen_nil();
}

typedef struct {
    uint8_t *base;
    size_t cap;
    size_t used;
} LumenBumpArena;

LumenVal lumen_bump_arena_new(LumenVal capv) {
    int64_t req = lumen_require_int(capv, "arena.new: capacity must be int");
    size_t cap = req > 0 ? (size_t)req : 64;
    LumenBumpArena *a = (LumenBumpArena *)malloc(sizeof(LumenBumpArena));
    if (!a) lumen_die("arena.new: out of memory");
    a->base = (uint8_t *)malloc(cap);
    if (!a->base) {
        free(a);
        lumen_die("arena.new: out of memory");
    }
    a->cap = cap;
    a->used = 0;
    return lumen_from_int((int64_t)(uintptr_t)a);
}

LumenVal lumen_bump_arena_alloc(LumenVal av, LumenVal szv) {
    uintptr_t ap = lumen_mem_addr(av, "arena.alloc: arena ptr must be int");
    int64_t sz = lumen_require_int(szv, "arena.alloc: size must be int");
    if (!ap || sz <= 0) return lumen_from_int(0);
    LumenBumpArena *a = (LumenBumpArena *)ap;
    size_t aligned = (a->used + 15) & ~(size_t)15;
    size_t need = (size_t)sz;
    if (aligned > a->cap || need > a->cap - aligned) return lumen_from_int(0);
    void *p = a->base + aligned;
    a->used = aligned + need;
    return lumen_from_int((int64_t)(uintptr_t)p);
}

LumenVal lumen_bump_arena_reset(LumenVal av) {
    uintptr_t ap = lumen_mem_addr(av, "arena.reset: arena ptr must be int");
    if (ap) ((LumenBumpArena *)ap)->used = 0;
    return lumen_nil();
}

LumenVal lumen_bump_arena_used(LumenVal av) {
    uintptr_t ap = lumen_mem_addr(av, "arena.used: arena ptr must be int");
    return lumen_from_int(ap ? (int64_t)((LumenBumpArena *)ap)->used : 0);
}

LumenVal lumen_bump_arena_free(LumenVal av) {
    uintptr_t ap = lumen_mem_addr(av, "arena.free: arena ptr must be int");
    if (ap) {
        LumenBumpArena *a = (LumenBumpArena *)ap;
        free(a->base);
        free(a);
    }
    return lumen_nil();
}

void *lumen_raw_mem_alloc_aligned(int64_t sz, int64_t al) {
    if (sz <= 0) return NULL;
    if (al <= 0 || (al & (al - 1)) != 0) return NULL;
#ifdef _WIN32
    return _aligned_malloc((size_t)sz, (size_t)al);
#else
    size_t a = (size_t)al < sizeof(void *) ? sizeof(void *) : (size_t)al;
    size_t s = ((size_t)sz + a - 1) & ~(a - 1);
    return aligned_alloc(a, s);
#endif
}
void lumen_raw_mem_free_aligned(void *p) {
    if (!p) return;
#ifdef _WIN32
    _aligned_free(p);
#else
    free(p);
#endif
}
void *lumen_raw_mem_realloc(void *p, int64_t sz) {
    if (sz <= 0) {
        free(p);
        return NULL;
    }
    return realloc(p, (size_t)sz);
}
int64_t lumen_raw_mem_cmp(const void *a, const void *b, int64_t n) {
    if (n <= 0) return 0;
    int r = memcmp(a, b, (size_t)n);
    return r < 0 ? -1 : (r > 0 ? 1 : 0);
}
void *lumen_raw_mem_virtual_alloc(int64_t sz, int64_t prot) {
    if (sz <= 0) return NULL;
#ifdef _WIN32
    return VirtualAlloc(NULL, (SIZE_T)sz, MEM_COMMIT | MEM_RESERVE, lumen_win_prot(prot));
#else
    int pflags = PROT_READ | ((prot & 2) ? PROT_WRITE : 0) | ((prot & 4) ? PROT_EXEC : 0);
    void *p = mmap(NULL, (size_t)sz, pflags, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    return (p == MAP_FAILED) ? NULL : p;
#endif
}
void lumen_raw_mem_virtual_free(void *p, int64_t sz) {
    if (!p) return;
#ifdef _WIN32
    (void)sz;
    VirtualFree(p, 0, MEM_RELEASE);
#else
    if (sz > 0) munmap(p, (size_t)sz);
#endif
}
int32_t lumen_raw_mem_protect(void *p, int64_t sz, int64_t prot) {
    if (!p || sz <= 0) return 0;
#ifdef _WIN32
    DWORD oldp = 0;
    return VirtualProtect(p, (SIZE_T)sz, lumen_win_prot(prot), &oldp) != 0 ? 1 : 0;
#else
    int pflags = PROT_READ | ((prot & 2) ? PROT_WRITE : 0) | ((prot & 4) ? PROT_EXEC : 0);
    return mprotect(p, (size_t)sz, pflags) == 0 ? 1 : 0;
#endif
}
void *lumen_raw_mem_mmap_ro(const char *path) {
    if (!path || !path[0]) return NULL;
#ifdef _WIN32
    HANDLE hf = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return NULL;
    LARGE_INTEGER li;
    if (!GetFileSizeEx(hf, &li) || li.QuadPart <= 0) {
        CloseHandle(hf);
        return NULL;
    }
    HANDLE hm = CreateFileMappingA(hf, NULL, PAGE_READONLY, 0, 0, NULL);
    if (!hm) {
        CloseHandle(hf);
        return NULL;
    }
    void *view = MapViewOfFile(hm, FILE_MAP_READ, 0, 0, 0);
    if (!view) {
        CloseHandle(hm);
        CloseHandle(hf);
        return NULL;
    }
    LumenMmapEntry e = { view, (size_t)li.QuadPart, hf, hm };
    lumen_mmap_track(e);
    return view;
#else
    int fd = open(path, O_RDONLY);
    if (fd < 0) return NULL;
    struct stat st;
    if (fstat(fd, &st) != 0 || st.st_size <= 0) { close(fd); return NULL; }
    void *view = mmap(NULL, (size_t)st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    close(fd);
    if (view == MAP_FAILED) return NULL;
    LumenMmapEntry e = { view, (size_t)st.st_size };
    lumen_mmap_track(e);
    return view;
#endif
}
void *lumen_raw_mem_mmap_rw(const char *path, int64_t req) {
    if (!path || !path[0] || req <= 0) return NULL;
#ifdef _WIN32
    HANDLE hf = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return NULL;
    LARGE_INTEGER li;
    li.QuadPart = req;
    if (!SetFilePointerEx(hf, li, NULL, FILE_BEGIN) || !SetEndOfFile(hf)) {
        CloseHandle(hf);
        return NULL;
    }
    HANDLE hm = CreateFileMappingA(hf, NULL, PAGE_READWRITE, (DWORD)(req >> 32), (DWORD)(req & 0xFFFFFFFF), NULL);
    if (!hm) {
        CloseHandle(hf);
        return NULL;
    }
    void *view = MapViewOfFile(hm, FILE_MAP_ALL_ACCESS, 0, 0, (SIZE_T)req);
    if (!view) {
        CloseHandle(hm);
        CloseHandle(hf);
        return NULL;
    }
    LumenMmapEntry e = { view, (size_t)req, hf, hm };
    lumen_mmap_track(e);
    return view;
#else
    int fd = open(path, O_RDWR | O_CREAT, 0644);
    if (fd < 0) return NULL;
    if (ftruncate(fd, (off_t)req) != 0) { close(fd); return NULL; }
    void *view = mmap(NULL, (size_t)req, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (view == MAP_FAILED) return NULL;
    LumenMmapEntry e = { view, (size_t)req };
    lumen_mmap_track(e);
    return view;
#endif
}
int64_t lumen_raw_mem_mmap_size(void *p) {
    size_t sz = 0;
    lumen_lock_acq(&lumen_mmap_lock);
    for (size_t i = 0; i < lumen_mmap_len; i++) {
        if (lumen_mmap_entries[i].ptr == p) {
            sz = lumen_mmap_entries[i].size;
            break;
        }
    }
    lumen_lock_rel(&lumen_mmap_lock);
    return (int64_t)sz;
}
void lumen_raw_mem_munmap(void *p) {
    if (!p) return;
    LumenMmapEntry found = {0};
    int hit = 0;
    lumen_lock_acq(&lumen_mmap_lock);
    for (size_t i = 0; i < lumen_mmap_len; i++) {
        if (lumen_mmap_entries[i].ptr == p) {
            found = lumen_mmap_entries[i];
            lumen_mmap_entries[i] = lumen_mmap_entries[--lumen_mmap_len];
            hit = 1;
            break;
        }
    }
    lumen_lock_rel(&lumen_mmap_lock);
    if (hit) {
#ifdef _WIN32
        UnmapViewOfFile(found.ptr);
        CloseHandle(found.hMap);
        CloseHandle(found.hFile);
#else
        munmap(found.ptr, found.size);
#endif
    }
}

void *lumen_raw_arena_new(int64_t req) {
    size_t cap = req > 0 ? (size_t)req : 64;
    LumenBumpArena *a = (LumenBumpArena *)malloc(sizeof(LumenBumpArena));
    if (!a) return NULL;
    a->base = (uint8_t *)malloc(cap);
    if (!a->base) {
        free(a);
        return NULL;
    }
    a->cap = cap;
    a->used = 0;
    return a;
}
void *lumen_raw_arena_alloc(void *ap, int64_t sz) {
    if (!ap || sz <= 0) return NULL;
    LumenBumpArena *a = (LumenBumpArena *)ap;
    size_t aligned = (a->used + 15) & ~(size_t)15;
    size_t need = (size_t)sz;
    if (aligned > a->cap || need > a->cap - aligned) return NULL;
    void *p = a->base + aligned;
    a->used = aligned + need;
    return p;
}
void lumen_raw_arena_reset(void *ap) {
    if (ap) ((LumenBumpArena *)ap)->used = 0;
}
int64_t lumen_raw_arena_used(void *ap) {
    return ap ? (int64_t)((LumenBumpArena *)ap)->used : 0;
}
void lumen_raw_arena_free(void *ap) {
    if (ap) {
        LumenBumpArena *a = (LumenBumpArena *)ap;
        free(a->base);
        free(a);
    }
}

void lumen_raw_thread_yield(void) {
#ifdef _WIN32
    SwitchToThread();
#else
    sched_yield();
#endif
}
void lumen_raw_thread_sleep_ms(int64_t ms) {
    if (ms > 0) {
#ifdef _WIN32
        Sleep((DWORD)ms);
#else
        usleep((useconds_t)(ms * 1000));
#endif
    }
}
int64_t lumen_raw_thread_current_id(void) {
#ifdef _WIN32
    return (int64_t)GetCurrentThreadId();
#else
    return (int64_t)(uintptr_t)pthread_self();
#endif
}

int32_t lumen_raw_atomic_cas_128(volatile void *ptr, uint64_t exp_lo, uint64_t exp_hi, uint64_t des_lo, uint64_t des_hi) {
#if defined(__x86_64__) || defined(_M_X64)
    uint8_t ok = 0;
    __asm__ __volatile__(
        "xchgq %%rbx, %[dlo]\n\t"
        "lock cmpxchg16b (%[p])\n\t"
        "xchgq %%rbx, %[dlo]\n\t"
        "sete %[ok]"
        : "+a"(exp_lo), "+d"(exp_hi), [dlo] "+r"(des_lo), [ok] "=q"(ok)
        : "c"(des_hi), [p] "D"(ptr)
        : "memory", "cc"
    );
    return (int32_t)ok;
#elif defined(__SIZEOF_INT128__)
    unsigned __int128 e = (((unsigned __int128)exp_hi) << 64) | (unsigned __int128)exp_lo;
    unsigned __int128 d = (((unsigned __int128)des_hi) << 64) | (unsigned __int128)des_lo;
    return __atomic_compare_exchange_n((volatile unsigned __int128 *)ptr, &e, d, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE) ? 1 : 0;
#else
    (void)ptr; (void)exp_lo; (void)exp_hi; (void)des_lo; (void)des_hi;
    return 0;
#endif
}
void lumen_raw_atomic_load_128(volatile void *ptr, uint64_t *out_lo, uint64_t *out_hi) {
#if defined(__x86_64__) || defined(_M_X64)
    uint64_t lo = 0, hi = 0;
    uint64_t dummy = 0;
    __asm__ __volatile__(
        "xchgq %%rbx, %[dlo]\n\t"
        "lock cmpxchg16b (%[p])\n\t"
        "xchgq %%rbx, %[dlo]"
        : "+a"(lo), "+d"(hi), [dlo] "+r"(dummy)
        : "c"(0ULL), [p] "D"(ptr)
        : "memory", "cc"
    );
    *out_lo = lo;
    *out_hi = hi;
#elif defined(__SIZEOF_INT128__)
    unsigned __int128 v = __atomic_load_n((volatile unsigned __int128 *)ptr, __ATOMIC_ACQUIRE);
    *out_lo = (uint64_t)v;
    *out_hi = (uint64_t)(v >> 64);
#else
    *out_lo = 0;
    *out_hi = 0;
#endif
}
void lumen_raw_atomic_store_128(volatile void *ptr, uint64_t v_lo, uint64_t v_hi) {
#if defined(__x86_64__) || defined(_M_X64)
    uint64_t cur_lo = *(volatile uint64_t *)ptr;
    uint64_t cur_hi = *((volatile uint64_t *)ptr + 1);
    while (!lumen_raw_atomic_cas_128(ptr, cur_lo, cur_hi, v_lo, v_hi)) {
        cur_lo = *(volatile uint64_t *)ptr;
        cur_hi = *((volatile uint64_t *)ptr + 1);
    }
#elif defined(__SIZEOF_INT128__)
    unsigned __int128 v = (((unsigned __int128)v_hi) << 64) | (unsigned __int128)v_lo;
    __atomic_store_n((volatile unsigned __int128 *)ptr, v, __ATOMIC_RELEASE);
#else
    (void)ptr; (void)v_lo; (void)v_hi;
#endif
}
void lumen_raw_atomic_rmw_128(volatile void *ptr, int32_t op, uint64_t arg_lo, uint64_t arg_hi, uint64_t *out_lo, uint64_t *out_hi) {
#if defined(__SIZEOF_INT128__)
    uint64_t cur_lo = 0, cur_hi = 0;
    lumen_raw_atomic_load_128(ptr, &cur_lo, &cur_hi);
    for (;;) {
        unsigned __int128 cur = (((unsigned __int128)cur_hi) << 64) | (unsigned __int128)cur_lo;
        unsigned __int128 arg = (((unsigned __int128)arg_hi) << 64) | (unsigned __int128)arg_lo;
        unsigned __int128 nxt = cur;
        switch (op) {
            case 0: nxt = arg; break;       /* xchg */
            case 1: nxt = cur + arg; break; /* add */
            case 2: nxt = cur - arg; break; /* sub */
            case 3: nxt = cur & arg; break; /* and */
            case 4: nxt = cur | arg; break; /* or */
            case 5: nxt = cur ^ arg; break; /* xor */
        }
        if (lumen_raw_atomic_cas_128(ptr, cur_lo, cur_hi, (uint64_t)nxt, (uint64_t)(nxt >> 64))) {
            *out_lo = cur_lo;
            *out_hi = cur_hi;
            return;
        }
        lumen_raw_atomic_load_128(ptr, &cur_lo, &cur_hi);
    }
#else
    (void)ptr; (void)op; (void)arg_lo; (void)arg_hi;
    *out_lo = 0;
    *out_hi = 0;
#endif
}

LumenVal lumen_mem_zero(LumenVal dstv, LumenVal nv) {
    int64_t n = lumen_require_int(nv, "mem.zero: size must be int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.zero: dst must be int");
    if (n > 0 && dst) memset((void *)dst, 0, (size_t)n);
    return lumen_nil();
}

LumenVal lumen_mem_ptr_add(LumenVal pv, LumenVal ov) {
    uintptr_t p = lumen_mem_addr(pv, "mem.ptr_add: ptr must be int");
    int64_t off = lumen_require_int(ov, "mem.ptr_add: offset must be int");
    return lumen_from_int((int64_t)((uintptr_t)((int64_t)p + off)));
}

LumenVal lumen_mem_ptr_sub(LumenVal av, LumenVal bv) {
    uintptr_t a = lumen_mem_addr(av, "mem.ptr_sub: ptr a must be int");
    uintptr_t b = lumen_mem_addr(bv, "mem.ptr_sub: ptr b must be int");
    return lumen_from_int((int64_t)a - (int64_t)b);
}

LumenVal lumen_gc_pause(void) { gc_pause_depth++; return lumen_nil(); }
LumenVal lumen_gc_resume(void) { if (gc_pause_depth > 0) gc_pause_depth--; return lumen_nil(); }
LumenVal lumen_gc_force(void) {
    int64_t saved = lumen_allocs_since_gc;
    lumen_allocs_since_gc = (int64_t)gc_threshold + 1;
    lumen_gc_collect();
    if (gc_pause_depth > 0) lumen_allocs_since_gc = saved;
    return lumen_nil();
}
/* Note: boxed i64 wrapper for lumen_live_count() when called from hosted Lumen */
LumenVal lumen_gc_live_val(void) { return lumen_from_int(lumen_live_count()); }

// ───────────────────────── Atomics (boxed runtime fallback) ───────────────
LumenVal lumen_atomic_fence(void) {
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    return lumen_nil();
}

LumenVal lumen_atomic_load_u32(LumenVal pv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.load_u32: ptr must be int");
    return lumen_from_int((int64_t)__atomic_load_n(p, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_store_u32(LumenVal pv, LumenVal vv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.store_u32: ptr must be int");
    uint32_t v = (uint32_t)lumen_require_int(vv, "atomic.store_u32: val must be int");
    __atomic_store_n(p, v, __ATOMIC_SEQ_CST);
    return lumen_nil();
}
LumenVal lumen_atomic_add_u32(LumenVal pv, LumenVal vv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.add_u32: ptr must be int");
    uint32_t v = (uint32_t)lumen_require_int(vv, "atomic.add_u32: val must be int");
    return lumen_from_int((int64_t)__atomic_fetch_add(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_sub_u32(LumenVal pv, LumenVal vv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.sub_u32: ptr must be int");
    uint32_t v = (uint32_t)lumen_require_int(vv, "atomic.sub_u32: val must be int");
    return lumen_from_int((int64_t)__atomic_fetch_sub(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_xchg_u32(LumenVal pv, LumenVal vv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.xchg_u32: ptr must be int");
    uint32_t v = (uint32_t)lumen_require_int(vv, "atomic.xchg_u32: val must be int");
    return lumen_from_int((int64_t)__atomic_exchange_n(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_cas_u32(LumenVal pv, LumenVal ev, LumenVal nv) {
    uint32_t *p = (uint32_t *)lumen_mem_addr(pv, "atomic.cas_u32: ptr must be int");
    uint32_t e = (uint32_t)lumen_require_int(ev, "atomic.cas_u32: expected must be int");
    uint32_t n = (uint32_t)lumen_require_int(nv, "atomic.cas_u32: new must be int");
    return lumen_bool(__atomic_compare_exchange_n(p, &e, n, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST));
}

LumenVal lumen_atomic_load_u64(LumenVal pv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.load_u64: ptr must be int");
    return lumen_from_int((int64_t)__atomic_load_n(p, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_store_u64(LumenVal pv, LumenVal vv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.store_u64: ptr must be int");
    uint64_t v = (uint64_t)lumen_require_int(vv, "atomic.store_u64: val must be int");
    __atomic_store_n(p, v, __ATOMIC_SEQ_CST);
    return lumen_nil();
}
LumenVal lumen_atomic_add_u64(LumenVal pv, LumenVal vv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.add_u64: ptr must be int");
    uint64_t v = (uint64_t)lumen_require_int(vv, "atomic.add_u64: val must be int");
    return lumen_from_int((int64_t)__atomic_fetch_add(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_sub_u64(LumenVal pv, LumenVal vv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.sub_u64: ptr must be int");
    uint64_t v = (uint64_t)lumen_require_int(vv, "atomic.sub_u64: val must be int");
    return lumen_from_int((int64_t)__atomic_fetch_sub(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_xchg_u64(LumenVal pv, LumenVal vv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.xchg_u64: ptr must be int");
    uint64_t v = (uint64_t)lumen_require_int(vv, "atomic.xchg_u64: val must be int");
    return lumen_from_int((int64_t)__atomic_exchange_n(p, v, __ATOMIC_SEQ_CST));
}
LumenVal lumen_atomic_cas_u64(LumenVal pv, LumenVal ev, LumenVal nv) {
    uint64_t *p = (uint64_t *)lumen_mem_addr(pv, "atomic.cas_u64: ptr must be int");
    uint64_t e = (uint64_t)lumen_require_int(ev, "atomic.cas_u64: expected must be int");
    uint64_t n = (uint64_t)lumen_require_int(nv, "atomic.cas_u64: new must be int");
    return lumen_bool(__atomic_compare_exchange_n(p, &e, n, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST));
}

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
#ifdef _WIN32
    HANDLE handle;
#else
    pthread_t handle;
#endif
} LumenThread;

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
    LumenThread *t = (LumenThread *)param;
    if (t->is_closure) {
        LumenFunc *fn = as_func(t->fn_val);
        LumenVal av[1] = { t->arg_val };
        int n = fn->arity > 0 ? 1 : 0;
        LumenVal res = call_closure(t->fn_val, av, n);
        __atomic_store_n(&t->result_val, res, __ATOMIC_RELEASE);
        t->raw_res = lumen_to_int(res);
    } else {
        t->raw_res = t->raw_fn(t->raw_arg);
        __atomic_store_n(&t->result_val, lumen_from_int(t->raw_res), __ATOMIC_RELEASE);
    }
    lumen_tls_thread_cleanup();
#ifdef _WIN32
    return 0;
#else
    return NULL;
#endif
}

int64_t lumen_raw_thread_spawn(void *fn_ptr, int64_t arg) {
    if (!fn_ptr) lumen_die("thread.spawn: null function pointer");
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
    free(t);
    return res;
}

LumenVal lumen_thread_spawn(LumenVal fn_val, LumenVal arg_val) {
    if (lumen_is_ptr(fn_val) && obj_kind(fn_val) == OBJ_FUNC) {
        LumenThread *t = (LumenThread *)calloc(1, sizeof(LumenThread));
        if (!t) lumen_die("thread.spawn: out of memory");
        t->is_closure = 1;
        t->fn_val = fn_val;
        t->arg_val = arg_val;
        gc_register_thread_root(t);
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
    int64_t h = lumen_require_int(hv, "thread.join: handle must be int");
    if (!h) return lumen_nil();
    LumenThread *t = (LumenThread *)(uintptr_t)h;
#ifdef _WIN32
    WaitForSingleObject(t->handle, INFINITE);
    CloseHandle(t->handle);
#else
    pthread_join(t->handle, NULL);
#endif
    gc_adopt_drain();
    LumenVal rv = t->is_closure ? __atomic_load_n(&t->result_val, __ATOMIC_ACQUIRE) : lumen_from_int(t->raw_res);
    gc_unregister_thread_root(t);
    free(t);
    return rv;
}

LumenVal lumen_thread_cpu_count(void) { return lumen_from_int(lumen_hw_cpu_count()); }
LumenVal lumen_thread_current_id(void) {
#ifdef _WIN32
    return lumen_from_int((int64_t)GetCurrentThreadId());
#else
    return lumen_from_int((int64_t)(uintptr_t)pthread_self());
#endif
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
    int64_t ms = lumen_require_int(msv, "thread.sleep_ms: ms must be int");
    if (ms > 0) {
#ifdef _WIN32
        Sleep((DWORD)ms);
#else
        usleep((useconds_t)(ms * 1000));
#endif
    }
    return lumen_nil();
}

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
} LumenParPool;

static LumenParPool lumen_par = {
    LUMEN_LOCK_INIT, LUMEN_COND_INIT, LUMEN_COND_INIT,
    0, 0, 0, 0, 0, 0, 0, 0, NULL, NULL, 0
};

#ifdef _WIN32
static unsigned __stdcall lumen_par_worker(void *param) {
#else
static void *lumen_par_worker(void *param) {
#endif
    int wid = (int)(intptr_t)param;
    volatile int stack_anchor = 0;
    lumen_tls_thread_init((void *)&stack_anchor);
    uint64_t seen = 0;
    for (;;) {
        lumen_lock_acq(&lumen_par.mu);
        while (lumen_par.job_seq == seen || wid >= lumen_par.active_threads) {
            if (lumen_par.job_seq > seen && wid >= lumen_par.active_threads) {
                seen = lumen_par.job_seq;
            }
            lumen_cond_wait(&lumen_par.cv_work, &lumen_par.mu);
        }
        seen = lumen_par.job_seq;
        int64_t total = lumen_par.end - lumen_par.start;
        int32_t nthr = lumen_par.active_threads;
        int64_t lo = lumen_par.start + (total * wid) / nthr;
        int64_t hi = lumen_par.start + (total * (wid + 1)) / nthr;
        void (*fn)(int64_t, int64_t, void *) = lumen_par.fn;
        void *ctx = lumen_par.ctx;
        lumen_lock_rel(&lumen_par.mu);

        if (lo < hi && fn) fn(lo, hi, ctx);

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
    lumen_par.job_seq++;
    lumen_cond_broadcast(&lumen_par.cv_work);
    lumen_lock_rel(&lumen_par.mu);

    int64_t c0_hi = start + total / nthr;
    fn(start, c0_hi, ctx_ptr);

    lumen_lock_acq(&lumen_par.mu);
    while (lumen_par.remaining > 0) {
        lumen_cond_wait(&lumen_par.cv_done, &lumen_par.mu);
    }
    lumen_par.busy = 0;
    lumen_lock_rel(&lumen_par.mu);
}

LumenVal lumen_parallel_num_threads(void) {
    lumen_par_ensure_threads(0);
    return lumen_from_int(lumen_par.num_threads);
}

LumenVal lumen_parallel_set_threads(LumenVal nv) {
    int64_t n = lumen_require_int(nv, "parallel.set_threads: count must be int");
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
    int64_t s = lumen_require_int(sv, "parallel.for_range: start must be int");
    int64_t e = lumen_require_int(ev, "parallel.for_range: end must be int");
    if (lumen_is_ptr(fnv) && obj_kind(fnv) == OBJ_FUNC) {
        LumenParClosureArgs ca = { fnv, ctxv };
        lumen_raw_parallel_for(s, e, (void *)lumen_par_closure_trampoline, &ca);
        return lumen_nil();
    }
    void *fn_ptr = (void *)lumen_mem_addr(fnv, "parallel.for_range: fn must be pointer or closure");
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
    return lumen_from_int((int64_t)(uintptr_t)m);
}
LumenVal lumen_sync_mutex_lock(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)lumen_mem_addr(mv, "sync.mutex_lock: handle must be int");
    if (m) lumen_lock_acq(&m->lk);
    return lumen_nil();
}
LumenVal lumen_sync_mutex_unlock(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)lumen_mem_addr(mv, "sync.mutex_unlock: handle must be int");
    if (m) lumen_lock_rel(&m->lk);
    return lumen_nil();
}
LumenVal lumen_sync_mutex_free(LumenVal mv) {
    LumenSyncMutex *m = (LumenSyncMutex *)lumen_mem_addr(mv, "sync.mutex_free: handle must be int");
    free(m);
    return lumen_nil();
}

typedef struct { volatile int state; } LumenSpinlock;
LumenVal lumen_sync_spinlock_new(void) {
    LumenSpinlock *s = (LumenSpinlock *)calloc(1, sizeof(LumenSpinlock));
    if (!s) lumen_die("sync.spinlock_new: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)s);
}
LumenVal lumen_sync_spinlock_lock(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)lumen_mem_addr(sv, "sync.spinlock_lock: handle must be int");
    if (!s) return lumen_nil();
    while (__atomic_exchange_n(&s->state, 1, __ATOMIC_ACQUIRE) != 0) {
        while (__atomic_load_n(&s->state, __ATOMIC_RELAXED) != 0) {
#if defined(__x86_64__) || defined(_M_X64)
            __asm__ volatile("pause" ::: "memory");
#endif
        }
    }
    return lumen_nil();
}
LumenVal lumen_sync_spinlock_unlock(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)lumen_mem_addr(sv, "sync.spinlock_unlock: handle must be int");
    if (s) __atomic_store_n(&s->state, 0, __ATOMIC_RELEASE);
    return lumen_nil();
}
LumenVal lumen_sync_spinlock_free(LumenVal sv) {
    LumenSpinlock *s = (LumenSpinlock *)lumen_mem_addr(sv, "sync.spinlock_free: handle must be int");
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
    int64_t c = lumen_require_int(cv, "sync.barrier_new: count must be int");
    if (c < 1) c = 1;
    LumenBarrier *b = (LumenBarrier *)calloc(1, sizeof(LumenBarrier));
    if (!b) lumen_die("sync.barrier_new: out of memory");
    lumen_lock_init(&b->mu);
    lumen_cond_init(&b->cv);
    b->count = c;
    return lumen_from_int((int64_t)(uintptr_t)b);
}
LumenVal lumen_sync_barrier_wait(LumenVal bv) {
    LumenBarrier *b = (LumenBarrier *)lumen_mem_addr(bv, "sync.barrier_wait: handle must be int");
    if (!b) return lumen_nil();
    lumen_lock_acq(&b->mu);
    uint64_t g = b->gen;
    b->waiting++;
    if (b->waiting >= b->count) {
        b->waiting = 0;
        b->gen++;
        lumen_cond_broadcast(&b->cv);
    } else {
        while (b->gen == g) lumen_cond_wait(&b->cv, &b->mu);
    }
    lumen_lock_rel(&b->mu);
    return lumen_nil();
}
LumenVal lumen_sync_barrier_free(LumenVal bv) {
    LumenBarrier *b = (LumenBarrier *)lumen_mem_addr(bv, "sync.barrier_free: handle must be int");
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

static void gc_mark_thread_and_channel_roots(void) {
    lumen_lock_acq(&gc_roots_lock);
    for (size_t i = 0; i < gc_thread_roots_len; i++) {
        LumenThread *t = gc_thread_roots[i];
        gc_markval(t->fn_val);
        gc_markval(t->arg_val);
        gc_markval(__atomic_load_n(&t->result_val, __ATOMIC_ACQUIRE));
    }
    for (size_t i = 0; i < gc_chan_roots_len; i++) {
        LumenChannel *ch = gc_chan_roots[i];
        lumen_lock_acq(&ch->mu);
        for (size_t j = 0; j < ch->len; j++) {
            size_t idx = (ch->head + j) % ch->cap;
            gc_markval(ch->buf[idx]);
        }
        lumen_lock_rel(&ch->mu);
    }
    lumen_lock_rel(&gc_roots_lock);
}

LumenVal lumen_sync_channel_new(LumenVal capv) {
    int64_t c = lumen_require_int(capv, "sync.channel_new: cap must be int");
    if (c < 1) c = 1;
    LumenChannel *ch = (LumenChannel *)calloc(1, sizeof(LumenChannel));
    if (!ch) lumen_die("sync.channel_new: out of memory");
    ch->buf = (LumenVal *)malloc((size_t)c * sizeof(LumenVal));
    if (!ch->buf) { free(ch); lumen_die("sync.channel_new: out of memory"); }
    lumen_lock_init(&ch->mu);
    lumen_cond_init(&ch->cv_ne);
    lumen_cond_init(&ch->cv_nf);
    ch->cap = (size_t)c;
    gc_register_channel_root(ch);
    return lumen_from_int((int64_t)(uintptr_t)ch);
}
LumenVal lumen_sync_channel_send(LumenVal chv, LumenVal v) {
    LumenChannel *ch = (LumenChannel *)lumen_mem_addr(chv, "sync.channel_send: handle must be int");
    if (!ch) return lumen_bool(0);
    lumen_lock_acq(&ch->mu);
    while (ch->len == ch->cap && !ch->closed) lumen_cond_wait(&ch->cv_nf, &ch->mu);
    if (ch->closed) { lumen_lock_rel(&ch->mu); return lumen_bool(0); }
    ch->buf[ch->tail] = v;
    ch->tail = (ch->tail + 1) % ch->cap;
    ch->len++;
    lumen_cond_signal(&ch->cv_ne);
    lumen_lock_rel(&ch->mu);
    return lumen_bool(1);
}
LumenVal lumen_sync_channel_recv(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)lumen_mem_addr(chv, "sync.channel_recv: handle must be int");
    if (!ch) return lumen_nil();
    lumen_lock_acq(&ch->mu);
    while (ch->len == 0 && !ch->closed) lumen_cond_wait(&ch->cv_ne, &ch->mu);
    if (ch->len == 0 && ch->closed) { lumen_lock_rel(&ch->mu); return lumen_nil(); }
    LumenVal v = ch->buf[ch->head];
    ch->head = (ch->head + 1) % ch->cap;
    ch->len--;
    lumen_cond_signal(&ch->cv_nf);
    lumen_lock_rel(&ch->mu);
    return v;
}
LumenVal lumen_sync_channel_try_recv(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)lumen_mem_addr(chv, "sync.channel_try_recv: handle must be int");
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
    LumenChannel *ch = (LumenChannel *)lumen_mem_addr(chv, "sync.channel_close: handle must be int");
    if (!ch) return lumen_nil();
    lumen_lock_acq(&ch->mu);
    ch->closed = 1;
    lumen_cond_broadcast(&ch->cv_ne);
    lumen_cond_broadcast(&ch->cv_nf);
    lumen_lock_rel(&ch->mu);
    return lumen_nil();
}
LumenVal lumen_sync_channel_free(LumenVal chv) {
    LumenChannel *ch = (LumenChannel *)lumen_mem_addr(chv, "sync.channel_free: handle must be int");
    if (ch) { gc_unregister_channel_root(ch); free(ch->buf); free(ch); }
    return lumen_nil();
}

void *lumen_raw_sync_mutex_new(void) {
    LumenSyncMutex *m = (LumenSyncMutex *)malloc(sizeof(LumenSyncMutex));
    if (m) lumen_lock_init(&m->lk);
    return m;
}
void lumen_raw_sync_mutex_lock(void *mv) {
    if (mv) lumen_lock_acq(&((LumenSyncMutex *)mv)->lk);
}
void lumen_raw_sync_mutex_unlock(void *mv) {
    if (mv) lumen_lock_rel(&((LumenSyncMutex *)mv)->lk);
}
void lumen_raw_sync_mutex_free(void *mv) {
    free(mv);
}
void *lumen_raw_sync_spinlock_new(void) {
    return calloc(1, sizeof(LumenSpinlock));
}
void lumen_raw_sync_spinlock_lock(void *sv) {
    LumenSpinlock *s = (LumenSpinlock *)sv;
    if (!s) return;
    while (__atomic_exchange_n(&s->state, 1, __ATOMIC_ACQUIRE) != 0) {
        while (__atomic_load_n(&s->state, __ATOMIC_RELAXED) != 0) {
#if defined(__x86_64__) || defined(_M_X64)
            __asm__ volatile("pause" ::: "memory");
#endif
        }
    }
}
void lumen_raw_sync_spinlock_unlock(void *sv) {
    if (sv) __atomic_store_n(&((LumenSpinlock *)sv)->state, 0, __ATOMIC_RELEASE);
}
void lumen_raw_sync_spinlock_free(void *sv) {
    free(sv);
}
void *lumen_raw_sync_barrier_new(int64_t count) {
    int64_t c = count < 1 ? 1 : count;
    LumenBarrier *b = (LumenBarrier *)calloc(1, sizeof(LumenBarrier));
    if (!b) return NULL;
    lumen_lock_init(&b->mu);
    lumen_cond_init(&b->cv);
    b->count = c;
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
        while (b->gen == g) lumen_cond_wait(&b->cv, &b->mu);
    }
    lumen_lock_rel(&b->mu);
}
void lumen_raw_sync_barrier_free(void *bv) {
    free(bv);
}

// ───────────────────────── AVX2 + FMA Vectorized SIMD Kernels ──────────────
static int lumen_has_avx2_fma(void) {
    static int cached = -1;
    if (cached < 0) {
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
        cached = (__builtin_cpu_supports("avx2") && __builtin_cpu_supports("fma")) ? 1 : 0;
#else
        cached = 0;
#endif
    }
    return cached;
}

#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
__attribute__((target("avx2,fma")))
static double simd_dot_f32_avx2(const float *a, const float *b, int64_t n) {
    int64_t i = 0;
    __m256 acc0 = _mm256_setzero_ps();
    __m256 acc1 = _mm256_setzero_ps();
    __m256 acc2 = _mm256_setzero_ps();
    __m256 acc3 = _mm256_setzero_ps();
    for (; i + 32 <= n; i += 32) {
        acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i),      _mm256_loadu_ps(b + i),      acc0);
        acc1 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 8),  _mm256_loadu_ps(b + i + 8),  acc1);
        acc2 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 16), _mm256_loadu_ps(b + i + 16), acc2);
        acc3 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 24), _mm256_loadu_ps(b + i + 24), acc3);
    }
    acc0 = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
    for (; i + 8 <= n; i += 8) {
        acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i), acc0);
    }
    float tmp[8];
    _mm256_storeu_ps(tmp, acc0);
    double sum = (double)tmp[0] + tmp[1] + tmp[2] + tmp[3] + tmp[4] + tmp[5] + tmp[6] + tmp[7];
    for (; i < n; i++) sum += (double)a[i] * (double)b[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static double simd_dot_f64_avx2(const double *a, const double *b, int64_t n) {
    int64_t i = 0;
    __m256d acc0 = _mm256_setzero_pd();
    __m256d acc1 = _mm256_setzero_pd();
    for (; i + 8 <= n; i += 8) {
        acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i),     _mm256_loadu_pd(b + i),     acc0);
        acc1 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i + 4), _mm256_loadu_pd(b + i + 4), acc1);
    }
    acc0 = _mm256_add_pd(acc0, acc1);
    for (; i + 4 <= n; i += 4) {
        acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i), _mm256_loadu_pd(b + i), acc0);
    }
    double tmp[4];
    _mm256_storeu_pd(tmp, acc0);
    double sum = tmp[0] + tmp[1] + tmp[2] + tmp[3];
    for (; i < n; i++) sum += a[i] * b[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static double simd_sum_f32_avx2(const float *a, int64_t n) {
    int64_t i = 0;
    __m256 acc0 = _mm256_setzero_ps();
    __m256 acc1 = _mm256_setzero_ps();
    for (; i + 16 <= n; i += 16) {
        acc0 = _mm256_add_ps(acc0, _mm256_loadu_ps(a + i));
        acc1 = _mm256_add_ps(acc1, _mm256_loadu_ps(a + i + 8));
    }
    acc0 = _mm256_add_ps(acc0, acc1);
    for (; i + 8 <= n; i += 8) acc0 = _mm256_add_ps(acc0, _mm256_loadu_ps(a + i));
    float tmp[8];
    _mm256_storeu_ps(tmp, acc0);
    double sum = (double)tmp[0] + tmp[1] + tmp[2] + tmp[3] + tmp[4] + tmp[5] + tmp[6] + tmp[7];
    for (; i < n; i++) sum += (double)a[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static void simd_axpy_f32_avx2(float alpha, const float *x, float *y, int64_t n) {
    int64_t i = 0;
    __m256 va = _mm256_set1_ps(alpha);
    for (; i + 16 <= n; i += 16) {
        __m256 y0 = _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i),     _mm256_loadu_ps(y + i));
        __m256 y1 = _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i + 8), _mm256_loadu_ps(y + i + 8));
        _mm256_storeu_ps(y + i,     y0);
        _mm256_storeu_ps(y + i + 8, y1);
    }
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(y + i, _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i), _mm256_loadu_ps(y + i)));
    }
    for (; i < n; i++) y[i] += alpha * x[i];
}

__attribute__((target("avx2,fma")))
static void simd_add_f32_avx2(const float *a, const float *b, float *out, int64_t n) {
    int64_t i = 0;
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_add_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i)));
    }
    for (; i < n; i++) out[i] = a[i] + b[i];
}

__attribute__((target("avx2,fma")))
static void simd_mul_f32_avx2(const float *a, const float *b, float *out, int64_t n) {
    int64_t i = 0;
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_mul_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i)));
    }
    for (; i < n; i++) out[i] = a[i] * b[i];
}

__attribute__((target("avx2,fma")))
static void simd_relu_f32_avx2(const float *x, float *out, int64_t n) {
    int64_t i = 0;
    __m256 z = _mm256_setzero_ps();
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_max_ps(z, _mm256_loadu_ps(x + i)));
    }
    for (; i < n; i++) out[i] = x[i] > 0.0f ? x[i] : 0.0f;
}

typedef struct {
    int64_t m, n, k;
    const float *a;
    const float *b;
    float *c;
} LumenGemmCtx;

__attribute__((target("avx2,fma")))
static void simd_gemm_rows_avx2(int64_t r0, int64_t r1, void *ctx_p) {
    LumenGemmCtx *g = (LumenGemmCtx *)ctx_p;
    int64_t N = g->n, K = g->k;
    const float *A = g->a;
    const float *B = g->b;
    float *C = g->c;
    const int64_t KC = 256;

    for (int64_t kb = 0; kb < K; kb += KC) {
        int64_t k_end = kb + KC < K ? kb + KC : K;
        int64_t i = r0;
        for (; i + 4 <= r1; i += 4) {
            const float *a0 = A + i * K;
            const float *a1 = A + (i + 1) * K;
            const float *a2 = A + (i + 2) * K;
            const float *a3 = A + (i + 3) * K;
            float *c0 = C + i * N;
            float *c1 = C + (i + 1) * N;
            float *c2 = C + (i + 2) * N;
            float *c3 = C + (i + 3) * N;
            int64_t j = 0;
            for (; j + 16 <= N; j += 16) {
                __m256 r00 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j);
                __m256 r01 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j + 8);
                __m256 r10 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j);
                __m256 r11 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j + 8);
                __m256 r20 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j);
                __m256 r21 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j + 8);
                __m256 r30 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j);
                __m256 r31 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j + 8);
                for (int64_t p = kb; p < k_end; p++) {
                    const float *bp = B + p * N + j;
                    __m256 b0 = _mm256_loadu_ps(bp);
                    __m256 b1 = _mm256_loadu_ps(bp + 8);
                    __m256 va0 = _mm256_set1_ps(a0[p]);
                    __m256 va1 = _mm256_set1_ps(a1[p]);
                    __m256 va2 = _mm256_set1_ps(a2[p]);
                    __m256 va3 = _mm256_set1_ps(a3[p]);
                    r00 = _mm256_fmadd_ps(va0, b0, r00);
                    r01 = _mm256_fmadd_ps(va0, b1, r01);
                    r10 = _mm256_fmadd_ps(va1, b0, r10);
                    r11 = _mm256_fmadd_ps(va1, b1, r11);
                    r20 = _mm256_fmadd_ps(va2, b0, r20);
                    r21 = _mm256_fmadd_ps(va2, b1, r21);
                    r30 = _mm256_fmadd_ps(va3, b0, r30);
                    r31 = _mm256_fmadd_ps(va3, b1, r31);
                }
                _mm256_storeu_ps(c0 + j, r00);
                _mm256_storeu_ps(c0 + j + 8, r01);
                _mm256_storeu_ps(c1 + j, r10);
                _mm256_storeu_ps(c1 + j + 8, r11);
                _mm256_storeu_ps(c2 + j, r20);
                _mm256_storeu_ps(c2 + j + 8, r21);
                _mm256_storeu_ps(c3 + j, r30);
                _mm256_storeu_ps(c3 + j + 8, r31);
            }
            for (; j + 8 <= N; j += 8) {
                __m256 r00 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j);
                __m256 r10 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j);
                __m256 r20 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j);
                __m256 r30 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j);
                for (int64_t p = kb; p < k_end; p++) {
                    __m256 b0 = _mm256_loadu_ps(B + p * N + j);
                    r00 = _mm256_fmadd_ps(_mm256_set1_ps(a0[p]), b0, r00);
                    r10 = _mm256_fmadd_ps(_mm256_set1_ps(a1[p]), b0, r10);
                    r20 = _mm256_fmadd_ps(_mm256_set1_ps(a2[p]), b0, r20);
                    r30 = _mm256_fmadd_ps(_mm256_set1_ps(a3[p]), b0, r30);
                }
                _mm256_storeu_ps(c0 + j, r00);
                _mm256_storeu_ps(c1 + j, r10);
                _mm256_storeu_ps(c2 + j, r20);
                _mm256_storeu_ps(c3 + j, r30);
            }
            for (; j < N; j++) {
                float s0 = kb == 0 ? 0.0f : c0[j];
                float s1 = kb == 0 ? 0.0f : c1[j];
                float s2 = kb == 0 ? 0.0f : c2[j];
                float s3 = kb == 0 ? 0.0f : c3[j];
                for (int64_t p = kb; p < k_end; p++) {
                    float bv = B[p * N + j];
                    s0 += a0[p] * bv;
                    s1 += a1[p] * bv;
                    s2 += a2[p] * bv;
                    s3 += a3[p] * bv;
                }
                c0[j] = s0; c1[j] = s1; c2[j] = s2; c3[j] = s3;
            }
        }
        for (; i < r1; i++) {
            const float *ai = A + i * K;
            float *ci = C + i * N;
            int64_t j = 0;
            for (; j + 8 <= N; j += 8) {
                __m256 r0 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(ci + j);
                for (int64_t p = kb; p < k_end; p++) {
                    r0 = _mm256_fmadd_ps(_mm256_set1_ps(ai[p]), _mm256_loadu_ps(B + p * N + j), r0);
                }
                _mm256_storeu_ps(ci + j, r0);
            }
            for (; j < N; j++) {
                float s = kb == 0 ? 0.0f : ci[j];
                for (int64_t p = kb; p < k_end; p++) s += ai[p] * B[p * N + j];
                ci[j] = s;
            }
        }
    }
}
#endif

static void simd_gemm_rows_scalar(int64_t r0, int64_t r1, void *ctx_p) {
    typedef struct { int64_t m, n, k; const float *a; const float *b; float *c; } G;
    G *g = (G *)ctx_p;
    for (int64_t i = r0; i < r1; i++) {
        for (int64_t j = 0; j < g->n; j++) {
            float s = 0.0f;
            for (int64_t p = 0; p < g->k; p++) s += g->a[i * g->k + p] * g->b[p * g->n + j];
            g->c[i * g->n + j] = s;
        }
    }
}

double lumen_raw_simd_dot_f32(void *ap, void *bp, int64_t n) {
    if (!ap || !bp || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_dot_f32_avx2((const float *)ap, (const float *)bp, n);
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += (double)a[i] * (double)b[i];
    return s;
}

double lumen_raw_simd_dot_f64(void *ap, void *bp, int64_t n) {
    if (!ap || !bp || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_dot_f64_avx2((const double *)ap, (const double *)bp, n);
#endif
    const double *a = (const double *)ap, *b = (const double *)bp;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += a[i] * b[i];
    return s;
}

double lumen_raw_simd_sum_f32(void *ap, int64_t n) {
    if (!ap || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_sum_f32_avx2((const float *)ap, n);
#endif
    const float *a = (const float *)ap;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += (double)a[i];
    return s;
}

void lumen_raw_simd_axpy_f32(double alpha, void *xp, void *yp, int64_t n) {
    if (!xp || !yp || n <= 0) return;
    float fa = (float)alpha;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_axpy_f32_avx2(fa, (const float *)xp, (float *)yp, n); return; }
#endif
    const float *x = (const float *)xp;
    float *y = (float *)yp;
    for (int64_t i = 0; i < n; i++) y[i] += fa * x[i];
}

void lumen_raw_simd_add_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_add_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = a[i] + b[i];
}

void lumen_raw_simd_mul_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_mul_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = a[i] * b[i];
}

void lumen_raw_simd_relu_f32(void *xp, void *op, int64_t n) {
    if (!xp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_relu_f32_avx2((const float *)xp, (float *)op, n); return; }
#endif
    const float *x = (const float *)xp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = x[i] > 0.0f ? x[i] : 0.0f;
}

void lumen_raw_simd_gemm_f32(int64_t m, int64_t n, int64_t k, void *ap, void *bp, void *cp) {
    if (m <= 0 || n <= 0 || k <= 0 || !ap || !bp || !cp) return;
    struct { int64_t m, n, k; const float *a; const float *b; float *c; } ctx = {
        m, n, k, (const float *)ap, (const float *)bp, (float *)cp
    };
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    void *fn = lumen_has_avx2_fma() ? (void *)simd_gemm_rows_avx2 : (void *)simd_gemm_rows_scalar;
#else
    void *fn = (void *)simd_gemm_rows_scalar;
#endif
    if ((uint64_t)m * (uint64_t)n * (uint64_t)k >= 32768ull) {
        lumen_raw_parallel_for(0, m, fn, &ctx);
    } else {
        ((void (*)(int64_t, int64_t, void *))fn)(0, m, &ctx);
    }
}

LumenVal lumen_simd_dot_f32(LumenVal av, LumenVal bv, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_dot_f32(
        (void *)lumen_mem_addr(av, "simd.dot_f32"),
        (void *)lumen_mem_addr(bv, "simd.dot_f32"),
        lumen_require_int(nv, "simd.dot_f32: n must be int")));
}
LumenVal lumen_simd_dot_f64(LumenVal av, LumenVal bv, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_dot_f64(
        (void *)lumen_mem_addr(av, "simd.dot_f64"),
        (void *)lumen_mem_addr(bv, "simd.dot_f64"),
        lumen_require_int(nv, "simd.dot_f64: n must be int")));
}
LumenVal lumen_simd_sum_f32(LumenVal av, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_sum_f32(
        (void *)lumen_mem_addr(av, "simd.sum_f32"),
        lumen_require_int(nv, "simd.sum_f32: n must be int")));
}
LumenVal lumen_simd_axpy_f32(LumenVal av, LumenVal xv, LumenVal yv, LumenVal nv) {
    lumen_raw_simd_axpy_f32(
        lumen_export_f64(av),
        (void *)lumen_mem_addr(xv, "simd.axpy_f32"),
        (void *)lumen_mem_addr(yv, "simd.axpy_f32"),
        lumen_require_int(nv, "simd.axpy_f32: n must be int"));
    return lumen_nil();
}
LumenVal lumen_simd_add_f32(LumenVal av, LumenVal bv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_add_f32(
        (void *)lumen_mem_addr(av, "simd.add_f32"),
        (void *)lumen_mem_addr(bv, "simd.add_f32"),
        (void *)lumen_mem_addr(ov, "simd.add_f32"),
        lumen_require_int(nv, "simd.add_f32: n must be int"));
    return lumen_nil();
}
LumenVal lumen_simd_mul_f32(LumenVal av, LumenVal bv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_mul_f32(
        (void *)lumen_mem_addr(av, "simd.mul_f32"),
        (void *)lumen_mem_addr(bv, "simd.mul_f32"),
        (void *)lumen_mem_addr(ov, "simd.mul_f32"),
        lumen_require_int(nv, "simd.mul_f32: n must be int"));
    return lumen_nil();
}
LumenVal lumen_simd_relu_f32(LumenVal xv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_relu_f32(
        (void *)lumen_mem_addr(xv, "simd.relu_f32"),
        (void *)lumen_mem_addr(ov, "simd.relu_f32"),
        lumen_require_int(nv, "simd.relu_f32: n must be int"));
    return lumen_nil();
}
LumenVal lumen_simd_gemm_f32(LumenVal mv, LumenVal nv, LumenVal kv, LumenVal av, LumenVal bv, LumenVal cv) {
    lumen_raw_simd_gemm_f32(
        lumen_require_int(mv, "simd.gemm_f32: m"),
        lumen_require_int(nv, "simd.gemm_f32: n"),
        lumen_require_int(kv, "simd.gemm_f32: k"),
        (void *)lumen_mem_addr(av, "simd.gemm_f32: a"),
        (void *)lumen_mem_addr(bv, "simd.gemm_f32: b"),
        (void *)lumen_mem_addr(cv, "simd.gemm_f32: c"));
    return lumen_nil();
}

// ──────────── Dynamic NVIDIA CUDA Driver Bridge (nvcuda.dll / libcuda.so.1) ───
static const char *lumen_gpu_ptx_src = NULL;
void lumen_gpu_register_ptx(const char *ptx, int64_t len) {
    (void)len;
    lumen_gpu_ptx_src = ptx;
}

typedef int (*CuInitFn)(unsigned int);
typedef int (*CuDevCountFn)(int *);
typedef int (*CuDevGetFn)(int *, int);
typedef int (*CuDevNameFn)(char *, int, int);
typedef int (*CuCtxCreateFn)(void **, unsigned int, int);
typedef int (*CuCtxSetCurFn)(void *);
typedef int (*CuMemAllocFn)(uint64_t *, size_t);
typedef int (*CuMemAllocManagedFn)(uint64_t *, size_t, unsigned int);
typedef int (*CuMemFreeFn)(uint64_t);
typedef int (*CuMemcpyH2DFn)(uint64_t, const void *, size_t);
typedef int (*CuMemcpyD2HFn)(void *, uint64_t, size_t);
typedef int (*CuMemcpyD2DAsyncFn)(uint64_t, uint64_t, size_t, void *);
typedef int (*CuMemsetD8Fn)(uint64_t, unsigned char, size_t);
typedef int (*CuModLoadDataFn)(void **, const void *);
typedef int (*CuModUnloadFn)(void *);
typedef int (*CuModGetFuncFn)(void **, void *, const char *);
typedef int (*CuFuncSetAttrFn)(void *, int, int);
typedef int (*CuLaunchKernelFn)(void *, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned, void *, void **, void **);
typedef int (*CuCtxSyncFn)(void);
typedef int (*CuStreamCreateFn)(void **, unsigned int);
typedef int (*CuStreamDestroyFn)(void *);
typedef int (*CuStreamSyncFn)(void *);
typedef int (*CuMemAllocHostFn)(void **, size_t);
typedef int (*CuMemFreeHostFn)(void *);
typedef int (*CuMemcpyH2DAsyncFn)(uint64_t, const void *, size_t, void *);
typedef int (*CuMemcpyD2HAsyncFn)(void *, uint64_t, size_t, void *);
typedef int (*CuEventCreateFn)(void **, unsigned int);
typedef int (*CuEventDestroyFn)(void *);
typedef int (*CuEventRecordFn)(void *, void *);
typedef int (*CuEventSyncFn)(void *);
typedef int (*CuEventElapsedFn)(float *, void *, void *);
typedef int (*CuStreamBeginCapFn)(void *, int);
typedef int (*CuStreamEndCapFn)(void *, void **);
typedef int (*CuGraphInstFn)(void **, void *, void **, char *, size_t);
typedef int (*CuGraphLaunchFn)(void *, void *);
typedef int (*CuGraphDestroyFn)(void *);
typedef int (*CuGetErrStrFn)(int, const char **);

#define LUMEN_GPU_MAX_DEVS 16

static struct {
    int loaded;
    int ok;
    int initialized;
    void *ctx;
    void *mod;
    void *dev_ctxs[LUMEN_GPU_MAX_DEVS];
    void *dev_mods[LUMEN_GPU_MAX_DEVS];
    CuInitFn cuInit;
    CuDevCountFn cuDeviceGetCount;
    CuDevGetFn cuDeviceGet;
    CuDevNameFn cuDeviceGetName;
    CuCtxCreateFn cuCtxCreate;
    CuCtxSetCurFn cuCtxSetCurrent;
    CuMemAllocFn cuMemAlloc;
    CuMemAllocManagedFn cuMemAllocManaged;
    CuMemFreeFn cuMemFree;
    CuMemcpyH2DFn cuMemcpyHtoD;
    CuMemcpyD2HFn cuMemcpyDtoH;
    CuMemcpyD2DAsyncFn cuMemcpyDtoDAsync;
    CuMemsetD8Fn cuMemsetD8;
    CuModLoadDataFn cuModuleLoadData;
    CuModUnloadFn cuModuleUnload;
    CuModGetFuncFn cuModuleGetFunction;
    CuFuncSetAttrFn cuFuncSetAttribute;
    CuLaunchKernelFn cuLaunchKernel;
    CuCtxSyncFn cuCtxSynchronize;
    CuStreamCreateFn cuStreamCreate;
    CuStreamDestroyFn cuStreamDestroy;
    CuStreamSyncFn cuStreamSynchronize;
    CuMemAllocHostFn cuMemAllocHost;
    CuMemFreeHostFn cuMemFreeHost;
    CuMemcpyH2DAsyncFn cuMemcpyHtoDAsync;
    CuMemcpyD2HAsyncFn cuMemcpyDtoHAsync;
    CuEventCreateFn cuEventCreate;
    CuEventDestroyFn cuEventDestroy;
    CuEventRecordFn cuEventRecord;
    CuEventSyncFn cuEventSynchronize;
    CuEventElapsedFn cuEventElapsedTime;
    CuStreamBeginCapFn cuStreamBeginCapture;
    CuStreamEndCapFn cuStreamEndCapture;
    CuGraphInstFn cuGraphInstantiate;
    CuGraphLaunchFn cuGraphLaunch;
    CuGraphDestroyFn cuGraphDestroy;
    CuGraphDestroyFn cuGraphExecDestroy;
    CuGetErrStrFn cuGetErrorString;
} lumen_cu = {0};

static LUMEN_TLS void *lumen_gpu_cur_stream = NULL;
static LUMEN_TLS void *lumen_gpu_cur_mod = NULL;
static LUMEN_TLS unsigned int lumen_gpu_cur_smem = 0;
static LUMEN_TLS int lumen_gpu_cur_dev = 0;
static LUMEN_TLS int lumen_gpu_last_err_code = 0;
static LUMEN_TLS char lumen_gpu_last_err_msg[256] = {0};

static void lumen_gpu_record_error(const char *where, int rc) {
    lumen_gpu_last_err_code = rc;
    const char *es = NULL;
    if (lumen_cu.cuGetErrorString && lumen_cu.cuGetErrorString(rc, &es) == 0 && es) {
        snprintf(lumen_gpu_last_err_msg, sizeof(lumen_gpu_last_err_msg), "%s: %s (rc=%d)", where, es, rc);
    } else {
        snprintf(lumen_gpu_last_err_msg, sizeof(lumen_gpu_last_err_msg), "%s (rc=%d)", where, rc);
    }
}

static uint64_t *lumen_gpu_dptrs = NULL;
static uint8_t  *lumen_gpu_used = NULL;
static int       lumen_gpu_buf_cap = 0;
static LumenLock lumen_gpu_lock = LUMEN_LOCK_INIT;

typedef struct {
    int kind; // 0=dptr, 1=i32, 2=i64, 3=f32, 4=f64
    uint64_t u64;
    int32_t i32;
    float f32;
    double f64;
} LumenGpuArg;
static LUMEN_TLS LumenGpuArg *lumen_gpu_args = NULL;
static LUMEN_TLS void **lumen_gpu_ptrs = NULL;
static LUMEN_TLS int lumen_gpu_args_cap = 0;
static LUMEN_TLS int lumen_gpu_nargs = 0;

static int lumen_gpu_ensure_arg_cap(void) {
    if (lumen_gpu_nargs < lumen_gpu_args_cap) return 1;
    int ncap = lumen_gpu_args_cap == 0 ? 64 : lumen_gpu_args_cap * 2;
    LumenGpuArg *na = (LumenGpuArg *)realloc(lumen_gpu_args, (size_t)ncap * sizeof(LumenGpuArg));
    void **np = (void **)realloc(lumen_gpu_ptrs, (size_t)ncap * sizeof(void *));
    if (!na || !np) {
        if (na) lumen_gpu_args = na;
        if (np) lumen_gpu_ptrs = np;
        return 0;
    }
    lumen_gpu_args = na;
    lumen_gpu_ptrs = np;
    lumen_gpu_args_cap = ncap;
    return 1;
}

static int lumen_gpu_store_dptr(uint64_t dp) {
    lumen_lock_acq(&lumen_gpu_lock);
    if (lumen_gpu_buf_cap == 0) {
        int cap = 1024;
        lumen_gpu_dptrs = (uint64_t *)calloc((size_t)cap, sizeof(uint64_t));
        lumen_gpu_used = (uint8_t *)calloc((size_t)cap, sizeof(uint8_t));
        if (!lumen_gpu_dptrs || !lumen_gpu_used) {
            lumen_lock_rel(&lumen_gpu_lock);
            return 0;
        }
        lumen_gpu_buf_cap = cap;
    }
    for (int i = 1; i < lumen_gpu_buf_cap; i++) {
        if (!lumen_gpu_used[i]) {
            lumen_gpu_used[i] = 1;
            lumen_gpu_dptrs[i] = dp;
            lumen_lock_rel(&lumen_gpu_lock);
            return i;
        }
    }
    int old_cap = lumen_gpu_buf_cap;
    int new_cap = old_cap * 2;
    uint64_t *nd = (uint64_t *)realloc(lumen_gpu_dptrs, (size_t)new_cap * sizeof(uint64_t));
    uint8_t *nu = (uint8_t *)realloc(lumen_gpu_used, (size_t)new_cap * sizeof(uint8_t));
    if (!nd || !nu) {
        if (nd) lumen_gpu_dptrs = nd;
        if (nu) lumen_gpu_used = nu;
        lumen_lock_rel(&lumen_gpu_lock);
        return 0;
    }
    memset(nd + old_cap, 0, (size_t)(new_cap - old_cap) * sizeof(uint64_t));
    memset(nu + old_cap, 0, (size_t)(new_cap - old_cap) * sizeof(uint8_t));
    lumen_gpu_dptrs = nd;
    lumen_gpu_used = nu;
    lumen_gpu_buf_cap = new_cap;
    lumen_gpu_used[old_cap] = 1;
    lumen_gpu_dptrs[old_cap] = dp;
    lumen_lock_rel(&lumen_gpu_lock);
    return old_cap;
}

static int lumen_gpu_load_driver(void) {
    if (lumen_cu.loaded) return lumen_cu.ok;
    lumen_cu.loaded = 1;
#ifdef _WIN32
    HMODULE h = LoadLibraryA("nvcuda.dll");
    if (!h) {
        snprintf(lumen_gpu_last_err_msg, sizeof(lumen_gpu_last_err_msg), "nvcuda.dll not found");
        return 0;
    }
    #define GPUSYM(field, name, ty) lumen_cu.field = (ty)(uintptr_t)GetProcAddress(h, name)
#else
    void *h = dlopen("libcuda.so.1", RTLD_LAZY);
    if (!h) h = dlopen("libcuda.so", RTLD_LAZY);
    if (!h) {
        snprintf(lumen_gpu_last_err_msg, sizeof(lumen_gpu_last_err_msg), "libcuda.so.1 not found");
        return 0;
    }
    #define GPUSYM(field, name, ty) lumen_cu.field = (ty)(uintptr_t)dlsym(h, name)
#endif
    GPUSYM(cuInit, "cuInit", CuInitFn);
    GPUSYM(cuDeviceGetCount, "cuDeviceGetCount", CuDevCountFn);
    GPUSYM(cuDeviceGet, "cuDeviceGet", CuDevGetFn);
    GPUSYM(cuDeviceGetName, "cuDeviceGetName", CuDevNameFn);
    GPUSYM(cuCtxCreate, "cuCtxCreate_v2", CuCtxCreateFn);
    GPUSYM(cuCtxSetCurrent, "cuCtxSetCurrent", CuCtxSetCurFn);
    GPUSYM(cuMemAlloc, "cuMemAlloc_v2", CuMemAllocFn);
    GPUSYM(cuMemAllocManaged, "cuMemAllocManaged", CuMemAllocManagedFn);
    GPUSYM(cuMemFree, "cuMemFree_v2", CuMemFreeFn);
    GPUSYM(cuMemcpyHtoD, "cuMemcpyHtoD_v2", CuMemcpyH2DFn);
    GPUSYM(cuMemcpyDtoH, "cuMemcpyDtoH_v2", CuMemcpyD2HFn);
    GPUSYM(cuMemcpyDtoDAsync, "cuMemcpyDtoDAsync_v2", CuMemcpyD2DAsyncFn);
    GPUSYM(cuMemsetD8, "cuMemsetD8_v2", CuMemsetD8Fn);
    GPUSYM(cuModuleLoadData, "cuModuleLoadData", CuModLoadDataFn);
    GPUSYM(cuModuleUnload, "cuModuleUnload", CuModUnloadFn);
    GPUSYM(cuModuleGetFunction, "cuModuleGetFunction", CuModGetFuncFn);
    GPUSYM(cuFuncSetAttribute, "cuFuncSetAttribute", CuFuncSetAttrFn);
    GPUSYM(cuLaunchKernel, "cuLaunchKernel", CuLaunchKernelFn);
    GPUSYM(cuCtxSynchronize, "cuCtxSynchronize", CuCtxSyncFn);
    GPUSYM(cuStreamCreate, "cuStreamCreate", CuStreamCreateFn);
    GPUSYM(cuStreamDestroy, "cuStreamDestroy_v2", CuStreamDestroyFn);
    GPUSYM(cuStreamSynchronize, "cuStreamSynchronize", CuStreamSyncFn);
    GPUSYM(cuMemAllocHost, "cuMemAllocHost_v2", CuMemAllocHostFn);
    GPUSYM(cuMemFreeHost, "cuMemFreeHost", CuMemFreeHostFn);
    GPUSYM(cuMemcpyHtoDAsync, "cuMemcpyHtoDAsync_v2", CuMemcpyH2DAsyncFn);
    GPUSYM(cuMemcpyDtoHAsync, "cuMemcpyDtoHAsync_v2", CuMemcpyD2HAsyncFn);
    GPUSYM(cuEventCreate, "cuEventCreate", CuEventCreateFn);
    GPUSYM(cuEventDestroy, "cuEventDestroy_v2", CuEventDestroyFn);
    GPUSYM(cuEventRecord, "cuEventRecord", CuEventRecordFn);
    GPUSYM(cuEventSynchronize, "cuEventSynchronize", CuEventSyncFn);
    GPUSYM(cuEventElapsedTime, "cuEventElapsedTime", CuEventElapsedFn);
    GPUSYM(cuStreamBeginCapture, "cuStreamBeginCapture_v2", CuStreamBeginCapFn);
    GPUSYM(cuStreamEndCapture, "cuStreamEndCapture", CuStreamEndCapFn);
    GPUSYM(cuGraphInstantiate, "cuGraphInstantiate_v2", CuGraphInstFn);
    GPUSYM(cuGraphLaunch, "cuGraphLaunch", CuGraphLaunchFn);
    GPUSYM(cuGraphDestroy, "cuGraphDestroy", CuGraphDestroyFn);
    GPUSYM(cuGraphExecDestroy, "cuGraphExecDestroy", CuGraphDestroyFn);
    GPUSYM(cuGetErrorString, "cuGetErrorString", CuGetErrStrFn);
    #undef GPUSYM
    if (!lumen_cu.cuInit || !lumen_cu.cuDeviceGetCount || !lumen_cu.cuCtxCreate ||
        !lumen_cu.cuMemAlloc || !lumen_cu.cuModuleLoadData || !lumen_cu.cuLaunchKernel) {
        return 0;
    }
    int rc = lumen_cu.cuInit(0);
    if (rc != 0) {
        lumen_gpu_record_error("cuInit", rc);
        return 0;
    }
    lumen_cu.ok = 1;
    return 1;
}

LumenVal lumen_gpu_last_error(void) {
    return lumen_str_new(lumen_gpu_last_err_msg);
}
LumenVal lumen_gpu_available(void) { return lumen_bool(lumen_gpu_load_driver()); }
LumenVal lumen_gpu_device_count(void) {
    if (!lumen_gpu_load_driver()) return lumen_from_int(0);
    int c = 0;
    if (lumen_cu.cuDeviceGetCount(&c) != 0) return lumen_from_int(0);
    return lumen_from_int(c);
}
LumenVal lumen_gpu_device_name(LumenVal idv) {
    if (!lumen_gpu_load_driver()) return lumen_str_new("");
    int dev = 0;
    int ord = (int)lumen_require_int(idv, "gpu.device_name: id must be int");
    if (lumen_cu.cuDeviceGet(&dev, ord) != 0) return lumen_str_new("");
    char buf[256] = {0};
    if (lumen_cu.cuDeviceGetName(buf, (int)sizeof(buf) - 1, dev) != 0) return lumen_str_new("");
    return lumen_str_new(buf);
}
static int lumen_gpu_activate_device(int ord) {
    if (!lumen_gpu_load_driver()) return 0;
    if (ord < 0 || ord >= LUMEN_GPU_MAX_DEVS) return 0;
    lumen_lock_acq(&lumen_gpu_lock);
    void *dctx = lumen_cu.dev_ctxs[ord];
    void *dmod = lumen_cu.dev_mods[ord];
    lumen_lock_rel(&lumen_gpu_lock);
    if (!dctx) {
        int dev = 0;
        int rc = lumen_cu.cuDeviceGet(&dev, ord);
        if (rc != 0) { lumen_gpu_record_error("cuDeviceGet", rc); return 0; }
        rc = lumen_cu.cuCtxCreate(&dctx, 0, dev);
        if (rc != 0) { lumen_gpu_record_error("cuCtxCreate", rc); return 0; }
        if (lumen_gpu_ptx_src) {
            rc = lumen_cu.cuModuleLoadData(&dmod, lumen_gpu_ptx_src);
            if (rc != 0) { lumen_gpu_record_error("cuModuleLoadData", rc); return 0; }
        }
        lumen_lock_acq(&lumen_gpu_lock);
        lumen_cu.dev_ctxs[ord] = dctx;
        lumen_cu.dev_mods[ord] = dmod;
        lumen_lock_rel(&lumen_gpu_lock);
    } else if (lumen_cu.cuCtxSetCurrent) {
        int rc = lumen_cu.cuCtxSetCurrent(dctx);
        if (rc != 0) { lumen_gpu_record_error("cuCtxSetCurrent", rc); return 0; }
    }
    lumen_cu.ctx = dctx;
    if (dmod) lumen_cu.mod = dmod;
    lumen_gpu_cur_mod = dmod;
    lumen_gpu_cur_dev = ord;
    lumen_cu.initialized = 1;
    return 1;
}
LumenVal lumen_gpu_init(LumenVal idv) {
    int ord = (int)lumen_require_int(idv, "gpu.init: id must be int");
    return lumen_bool(lumen_gpu_activate_device(ord));
}
LumenVal lumen_gpu_set_device(LumenVal idv) {
    int ord = (int)lumen_require_int(idv, "gpu.set_device: id must be int");
    return lumen_bool(lumen_gpu_activate_device(ord));
}
LumenVal lumen_gpu_alloc(LumenVal szv) {
    if (!lumen_cu.initialized && !lumen_gpu_load_driver()) return lumen_from_int(0);
    size_t sz = (size_t)lumen_require_int(szv, "gpu.alloc: size must be int");
    uint64_t dp = 0;
    int rc = lumen_cu.cuMemAlloc(&dp, sz);
    if (rc != 0) {
        lumen_gpu_record_error("cuMemAlloc", rc);
        fprintf(stderr, "lumen gpu.alloc: cuMemAlloc(%zu) failed (rc=%d)\n", sz, rc);
        return lumen_from_int(0);
    }
    int h = lumen_gpu_store_dptr(dp);
    if (h == 0) {
        lumen_cu.cuMemFree(dp);
        return lumen_from_int(0);
    }
    return lumen_from_int(h);
}
LumenVal lumen_gpu_alloc_managed(LumenVal szv) {
    if (!lumen_cu.initialized && !lumen_gpu_load_driver()) return lumen_from_int(0);
    if (!lumen_cu.cuMemAllocManaged) return lumen_from_int(0);
    size_t sz = (size_t)lumen_require_int(szv, "gpu.alloc_managed: size must be int");
    uint64_t dp = 0;
    int rc = lumen_cu.cuMemAllocManaged(&dp, sz, 1u);
    if (rc != 0) {
        lumen_gpu_record_error("cuMemAllocManaged", rc);
        return lumen_from_int(0);
    }
    int h = lumen_gpu_store_dptr(dp);
    if (h == 0) {
        lumen_cu.cuMemFree(dp);
        return lumen_from_int(0);
    }
    return lumen_from_int(h);
}
LumenVal lumen_gpu_free(LumenVal hv) {
    int h = (int)lumen_require_int(hv, "gpu.free: handle must be int");
    lumen_lock_acq(&lumen_gpu_lock);
    uint64_t dp = 0;
    if (h > 0 && h < lumen_gpu_buf_cap) {
        dp = lumen_gpu_used[h] ? lumen_gpu_dptrs[h] : 0;
        lumen_gpu_used[h] = 0;
        lumen_gpu_dptrs[h] = 0;
    }
    lumen_lock_rel(&lumen_gpu_lock);
    if (dp && lumen_cu.cuMemFree) lumen_cu.cuMemFree(dp);
    return lumen_nil();
}
static int lumen_gpu_lookup_dptr(int h, uint64_t *out) {
    lumen_lock_acq(&lumen_gpu_lock);
    int ok = (h > 0 && h < lumen_gpu_buf_cap && lumen_gpu_used[h] != 0);
    if (ok) *out = lumen_gpu_dptrs[h];
    lumen_lock_rel(&lumen_gpu_lock);
    return ok;
}
LumenVal lumen_gpu_buf_ptr(LumenVal hv) {
    int h = (int)lumen_require_int(hv, "gpu.buf_ptr: handle must be int");
    uint64_t dp = 0;
    if (!lumen_gpu_lookup_dptr(h, &dp)) return lumen_from_int(0);
    return lumen_from_int((int64_t)dp);
}

#define LUMEN_GPU_FN_CACHE 64
typedef struct { void *mod; char name[128]; void *fn; } LumenGpuFnCache;
static LumenGpuFnCache lumen_gpu_fn_cache[LUMEN_GPU_FN_CACHE];
static int lumen_gpu_fn_cache_len = 0;

static void *lumen_gpu_get_fn(void *mod, const char *kname) {
    if (!mod || !kname) return NULL;
    lumen_lock_acq(&lumen_gpu_lock);
    for (int i = 0; i < lumen_gpu_fn_cache_len; i++) {
        if (lumen_gpu_fn_cache[i].mod == mod && strcmp(lumen_gpu_fn_cache[i].name, kname) == 0) {
            void *cached = lumen_gpu_fn_cache[i].fn;
            lumen_lock_rel(&lumen_gpu_lock);
            return cached;
        }
    }
    lumen_lock_rel(&lumen_gpu_lock);
    void *fn = NULL;
    int rc = lumen_cu.cuModuleGetFunction(&fn, mod, kname);
    if (rc != 0 || !fn) {
        fprintf(stderr, "lumen gpu.launch: cuModuleGetFunction('%s') failed (rc=%d)\n", kname, rc);
        return NULL;
    }
    if (strlen(kname) < sizeof(lumen_gpu_fn_cache[0].name)) {
        lumen_lock_acq(&lumen_gpu_lock);
        int idx = lumen_gpu_fn_cache_len < LUMEN_GPU_FN_CACHE ? lumen_gpu_fn_cache_len++ : 0;
        lumen_gpu_fn_cache[idx].mod = mod;
        strcpy(lumen_gpu_fn_cache[idx].name, kname);
        lumen_gpu_fn_cache[idx].fn = fn;
        lumen_lock_rel(&lumen_gpu_lock);
    }
    return fn;
}

LumenVal lumen_gpu_copy_h2d(LumenVal hv, LumenVal pv, LumenVal szv) {
    int h = (int)lumen_require_int(hv, "gpu.copy_h2d: handle");
    void *hp = (void *)lumen_mem_addr(pv, "gpu.copy_h2d: host ptr");
    size_t sz = (size_t)lumen_require_int(szv, "gpu.copy_h2d: size");
    uint64_t dp = 0;
    if (!lumen_gpu_lookup_dptr(h, &dp)) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuMemcpyHtoD(dp, hp, sz) == 0);
}
LumenVal lumen_gpu_copy_d2h(LumenVal pv, LumenVal hv, LumenVal szv) {
    void *hp = (void *)lumen_mem_addr(pv, "gpu.copy_d2h: host ptr");
    int h = (int)lumen_require_int(hv, "gpu.copy_d2h: handle");
    size_t sz = (size_t)lumen_require_int(szv, "gpu.copy_d2h: size");
    uint64_t dp = 0;
    if (!lumen_gpu_lookup_dptr(h, &dp)) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuMemcpyDtoH(hp, dp, sz) == 0);
}
LumenVal lumen_gpu_memset(LumenVal hv, LumenVal vv, LumenVal szv) {
    int h = (int)lumen_require_int(hv, "gpu.memset: handle");
    unsigned char val = (unsigned char)lumen_require_int(vv, "gpu.memset: val");
    size_t sz = (size_t)lumen_require_int(szv, "gpu.memset: size");
    uint64_t dp = 0;
    if (!lumen_gpu_lookup_dptr(h, &dp)) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuMemsetD8(dp, val, sz) == 0);
}
LumenVal lumen_gpu_arg_clear(void) { lumen_gpu_nargs = 0; return lumen_nil(); }
LumenVal lumen_gpu_arg_buf(LumenVal hv) {
    int h = (int)lumen_require_int(hv, "gpu.arg_buf: handle");
    uint64_t dp = 0;
    if (lumen_gpu_lookup_dptr(h, &dp) && lumen_gpu_ensure_arg_cap()) {
        lumen_gpu_args[lumen_gpu_nargs].kind = 0;
        lumen_gpu_args[lumen_gpu_nargs].u64 = dp;
        lumen_gpu_nargs++;
    }
    return lumen_nil();
}
LumenVal lumen_gpu_arg_i32(LumenVal vv) {
    if (lumen_gpu_ensure_arg_cap()) {
        lumen_gpu_args[lumen_gpu_nargs].kind = 1;
        lumen_gpu_args[lumen_gpu_nargs].i32 = (int32_t)lumen_require_int(vv, "gpu.arg_i32");
        lumen_gpu_nargs++;
    }
    return lumen_nil();
}
LumenVal lumen_gpu_arg_i64(LumenVal vv) {
    if (lumen_gpu_ensure_arg_cap()) {
        lumen_gpu_args[lumen_gpu_nargs].kind = 2;
        lumen_gpu_args[lumen_gpu_nargs].u64 = (uint64_t)lumen_require_int(vv, "gpu.arg_i64");
        lumen_gpu_nargs++;
    }
    return lumen_nil();
}
LumenVal lumen_gpu_arg_f32(LumenVal vv) {
    if (lumen_gpu_ensure_arg_cap()) {
        lumen_gpu_args[lumen_gpu_nargs].kind = 3;
        lumen_gpu_args[lumen_gpu_nargs].f32 = (float)lumen_export_f64(vv);
        lumen_gpu_nargs++;
    }
    return lumen_nil();
}
LumenVal lumen_gpu_arg_f64(LumenVal vv) {
    if (lumen_gpu_ensure_arg_cap()) {
        lumen_gpu_args[lumen_gpu_nargs].kind = 4;
        lumen_gpu_args[lumen_gpu_nargs].f64 = lumen_export_f64(vv);
        lumen_gpu_nargs++;
    }
    return lumen_nil();
}
LumenVal lumen_gpu_launch(
    LumenVal namev, LumenVal gxv, LumenVal gyv, LumenVal gzv,
    LumenVal bxv, LumenVal byv, LumenVal bzv
) {
    const char *kname = lumen_cstr(namev);
    void *mod = lumen_gpu_cur_mod ? lumen_gpu_cur_mod : lumen_cu.dev_mods[lumen_gpu_cur_dev];
    if (!mod) mod = lumen_cu.mod;
    if (!lumen_cu.initialized || !mod) return lumen_bool(0);
    void *fn = lumen_gpu_get_fn(mod, kname);
    if (!fn) {
        lumen_gpu_nargs = 0;
        return lumen_bool(0);
    }
    if (lumen_gpu_cur_smem > 49152 && lumen_cu.cuFuncSetAttribute) {
        int attr_rc = lumen_cu.cuFuncSetAttribute(fn, 8 /* CU_FUNC_ATTRIBUTE_MAX_DYNAMIC_SHARED_SIZE_BYTES */, (int)lumen_gpu_cur_smem);
        if (attr_rc != 0) lumen_gpu_record_error("cuFuncSetAttribute", attr_rc);
    }
    for (int i = 0; i < lumen_gpu_nargs; i++) {
        switch (lumen_gpu_args[i].kind) {
            case 0: case 2: lumen_gpu_ptrs[i] = &lumen_gpu_args[i].u64; break;
            case 1:         lumen_gpu_ptrs[i] = &lumen_gpu_args[i].i32; break;
            case 3:         lumen_gpu_ptrs[i] = &lumen_gpu_args[i].f32; break;
            default:        lumen_gpu_ptrs[i] = &lumen_gpu_args[i].f64; break;
        }
    }
    unsigned gx = (unsigned)lumen_require_int(gxv, "gpu.launch: gx");
    unsigned gy = (unsigned)lumen_require_int(gyv, "gpu.launch: gy");
    unsigned gz = (unsigned)lumen_require_int(gzv, "gpu.launch: gz");
    unsigned bx = (unsigned)lumen_require_int(bxv, "gpu.launch: bx");
    unsigned by = (unsigned)lumen_require_int(byv, "gpu.launch: by");
    unsigned bz = (unsigned)lumen_require_int(bzv, "gpu.launch: bz");
    int rc = lumen_cu.cuLaunchKernel(fn, gx, gy, gz, bx, by, bz, lumen_gpu_cur_smem, lumen_gpu_cur_stream, lumen_gpu_nargs ? lumen_gpu_ptrs : NULL, NULL);
    lumen_gpu_nargs = 0;
    if (rc != 0) {
        lumen_gpu_record_error("cuLaunchKernel", rc);
        fprintf(stderr, "lumen gpu.launch: cuLaunchKernel('%s') failed (rc=%d)\n", kname, rc);
        return lumen_bool(0);
    }
    return lumen_bool(1);
}
LumenVal lumen_gpu_set_shared_mem(LumenVal bv) {
    int64_t b = lumen_require_int(bv, "gpu.set_shared_mem");
    lumen_gpu_cur_smem = b > 0 ? (unsigned int)b : 0u;
    return lumen_nil();
}
LumenVal lumen_gpu_load_ptx(LumenVal ptxv) {
    if (!lumen_cu.initialized || !lumen_cu.cuModuleLoadData) return lumen_from_int(0);
    const char *ptx = lumen_cstr(ptxv);
    if (!ptx || !ptx[0]) return lumen_from_int(0);
    void *mod = NULL;
    if (lumen_cu.cuModuleLoadData(&mod, ptx) != 0) return lumen_from_int(0);
    return lumen_from_int((int64_t)(uintptr_t)mod);
}
LumenVal lumen_gpu_unload_module(LumenVal mv) {
    void *m = (void *)(uintptr_t)lumen_require_int(mv, "gpu.unload_module");
    if (m) {
        lumen_lock_acq(&lumen_gpu_lock);
        for (int i = 0; i < lumen_gpu_fn_cache_len; i++) {
            if (lumen_gpu_fn_cache[i].mod == m) {
                lumen_gpu_fn_cache[i] = lumen_gpu_fn_cache[--lumen_gpu_fn_cache_len];
                i--;
            }
        }
        lumen_lock_rel(&lumen_gpu_lock);
        if (lumen_cu.cuModuleUnload) lumen_cu.cuModuleUnload(m);
    }
    if (m == lumen_gpu_cur_mod) lumen_gpu_cur_mod = NULL;
    return lumen_nil();
}
LumenVal lumen_gpu_set_module(LumenVal mv) {
    void *m = (void *)(uintptr_t)lumen_require_int(mv, "gpu.set_module");
    lumen_gpu_cur_mod = m;
    return lumen_nil();
}
LumenVal lumen_gpu_alloc_pinned(LumenVal szv) {
    int64_t sz = lumen_require_int(szv, "gpu.alloc_pinned");
    if (!lumen_cu.initialized || !lumen_cu.cuMemAllocHost || sz <= 0) return lumen_from_int(0);
    void *p = NULL;
    if (lumen_cu.cuMemAllocHost(&p, (size_t)sz) != 0) return lumen_from_int(0);
    return lumen_from_int((int64_t)(uintptr_t)p);
}
LumenVal lumen_gpu_free_pinned(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "gpu.free_pinned");
    if (p && lumen_cu.cuMemFreeHost) lumen_cu.cuMemFreeHost(p);
    return lumen_nil();
}
LumenVal lumen_gpu_copy_h2d_async(LumenVal hv, LumenVal pv, LumenVal szv) {
    if (!lumen_cu.initialized || !lumen_cu.cuMemcpyHtoDAsync) return lumen_bool(0);
    int h = (int)lumen_require_int(hv, "gpu.copy_h2d_async: handle");
    void *src = (void *)lumen_mem_addr(pv, "gpu.copy_h2d_async");
    int64_t sz = lumen_require_int(szv, "gpu.copy_h2d_async: size");
    uint64_t dp = 0;
    if (!src || sz <= 0 || !lumen_gpu_lookup_dptr(h, &dp)) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuMemcpyHtoDAsync(dp, src, (size_t)sz, lumen_gpu_cur_stream) == 0);
}
LumenVal lumen_gpu_copy_d2h_async(LumenVal pv, LumenVal hv, LumenVal szv) {
    if (!lumen_cu.initialized || !lumen_cu.cuMemcpyDtoHAsync) return lumen_bool(0);
    void *dst = (void *)lumen_mem_addr(pv, "gpu.copy_d2h_async");
    int h = (int)lumen_require_int(hv, "gpu.copy_d2h_async: handle");
    int64_t sz = lumen_require_int(szv, "gpu.copy_d2h_async: size");
    uint64_t dp = 0;
    if (!dst || sz <= 0 || !lumen_gpu_lookup_dptr(h, &dp)) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuMemcpyDtoHAsync(dst, dp, (size_t)sz, lumen_gpu_cur_stream) == 0);
}
LumenVal lumen_gpu_sync(void) {
    if (!lumen_cu.initialized || !lumen_cu.cuCtxSynchronize) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuCtxSynchronize() == 0);
}
LumenVal lumen_gpu_stream_create(void) {
    if (!lumen_gpu_load_driver() || !lumen_cu.cuStreamCreate) return lumen_from_int(0);
    void *s = NULL;
    if (lumen_cu.cuStreamCreate(&s, 0) != 0) return lumen_from_int(0);
    return lumen_from_int((int64_t)(uintptr_t)s);
}
LumenVal lumen_gpu_stream_destroy(LumenVal sv) {
    void *s = (void *)(uintptr_t)lumen_require_int(sv, "gpu.stream_destroy");
    if (s && lumen_cu.cuStreamDestroy) lumen_cu.cuStreamDestroy(s);
    if (s == lumen_gpu_cur_stream) lumen_gpu_cur_stream = NULL;
    return lumen_nil();
}
LumenVal lumen_gpu_stream_sync(LumenVal sv) {
    void *s = (void *)(uintptr_t)lumen_require_int(sv, "gpu.stream_sync");
    if (!lumen_cu.initialized || !lumen_cu.cuStreamSynchronize) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuStreamSynchronize(s) == 0);
}
LumenVal lumen_gpu_set_stream(LumenVal sv) {
    int64_t h = lumen_require_int(sv, "gpu.set_stream");
    lumen_gpu_cur_stream = (void *)(uintptr_t)h;
    return lumen_nil();
}
LumenVal lumen_gpu_copy_d2d_async(LumenVal dst_hv, LumenVal src_hv, LumenVal szv) {
    if (!lumen_cu.initialized || !lumen_cu.cuMemcpyDtoDAsync) return lumen_bool(0);
    int dh = (int)lumen_require_int(dst_hv, "gpu.copy_d2d_async: dst");
    int sh = (int)lumen_require_int(src_hv, "gpu.copy_d2d_async: src");
    int64_t sz = lumen_require_int(szv, "gpu.copy_d2d_async: size");
    uint64_t dd = 0, ds = 0;
    if (sz <= 0 || !lumen_gpu_lookup_dptr(dh, &dd) || !lumen_gpu_lookup_dptr(sh, &ds)) return lumen_bool(0);
    int rc = lumen_cu.cuMemcpyDtoDAsync(dd, ds, (size_t)sz, lumen_gpu_cur_stream);
    if (rc != 0) { lumen_gpu_record_error("cuMemcpyDtoDAsync", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_event_create(void) {
    if (!lumen_gpu_load_driver() || !lumen_cu.cuEventCreate) return lumen_from_int(0);
    void *ev = NULL;
    int rc = lumen_cu.cuEventCreate(&ev, 0);
    if (rc != 0) { lumen_gpu_record_error("cuEventCreate", rc); return lumen_from_int(0); }
    return lumen_from_int((int64_t)(uintptr_t)ev);
}
LumenVal lumen_gpu_event_record(LumenVal evv) {
    void *ev = (void *)(uintptr_t)lumen_require_int(evv, "gpu.event_record");
    if (!lumen_cu.initialized || !ev || !lumen_cu.cuEventRecord) return lumen_bool(0);
    int rc = lumen_cu.cuEventRecord(ev, lumen_gpu_cur_stream);
    if (rc != 0) { lumen_gpu_record_error("cuEventRecord", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_event_sync(LumenVal evv) {
    void *ev = (void *)(uintptr_t)lumen_require_int(evv, "gpu.event_sync");
    if (!lumen_cu.initialized || !ev || !lumen_cu.cuEventSynchronize) return lumen_bool(0);
    int rc = lumen_cu.cuEventSynchronize(ev);
    if (rc != 0) { lumen_gpu_record_error("cuEventSynchronize", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_event_elapsed_ms(LumenVal sv, LumenVal ev) {
    void *a = (void *)(uintptr_t)lumen_require_int(sv, "gpu.event_elapsed_ms: start");
    void *b = (void *)(uintptr_t)lumen_require_int(ev, "gpu.event_elapsed_ms: end");
    if (!lumen_cu.initialized || !a || !b || !lumen_cu.cuEventElapsedTime) return lumen_from_double(0.0);
    float ms = 0.0f;
    int rc = lumen_cu.cuEventElapsedTime(&ms, a, b);
    if (rc != 0) { lumen_gpu_record_error("cuEventElapsedTime", rc); return lumen_from_double(0.0); }
    return lumen_from_double((double)ms);
}
LumenVal lumen_gpu_event_destroy(LumenVal evv) {
    void *ev = (void *)(uintptr_t)lumen_require_int(evv, "gpu.event_destroy");
    if (ev && lumen_cu.cuEventDestroy) lumen_cu.cuEventDestroy(ev);
    return lumen_nil();
}
LumenVal lumen_gpu_graph_begin(void) {
    if (!lumen_cu.initialized || !lumen_cu.cuStreamBeginCapture) return lumen_bool(0);
    if (!lumen_gpu_cur_stream && lumen_cu.cuStreamCreate) {
        void *s = NULL;
        if (lumen_cu.cuStreamCreate(&s, 0) == 0) lumen_gpu_cur_stream = s;
    }
    if (!lumen_gpu_cur_stream) return lumen_bool(0);
    int rc = lumen_cu.cuStreamBeginCapture(lumen_gpu_cur_stream, 0);
    if (rc != 0) { lumen_gpu_record_error("cuStreamBeginCapture", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_graph_end(void) {
    if (!lumen_cu.initialized || !lumen_gpu_cur_stream || !lumen_cu.cuStreamEndCapture || !lumen_cu.cuGraphInstantiate) {
        return lumen_from_int(0);
    }
    void *graph = NULL;
    int rc = lumen_cu.cuStreamEndCapture(lumen_gpu_cur_stream, &graph);
    if (rc != 0 || !graph) { lumen_gpu_record_error("cuStreamEndCapture", rc); return lumen_from_int(0); }
    void *exec = NULL;
    rc = lumen_cu.cuGraphInstantiate(&exec, graph, NULL, NULL, 0);
    if (lumen_cu.cuGraphDestroy) lumen_cu.cuGraphDestroy(graph);
    if (rc != 0 || !exec) { lumen_gpu_record_error("cuGraphInstantiate", rc); return lumen_from_int(0); }
    return lumen_from_int((int64_t)(uintptr_t)exec);
}
LumenVal lumen_gpu_graph_launch(LumenVal gv) {
    void *exec = (void *)(uintptr_t)lumen_require_int(gv, "gpu.graph_launch");
    if (!lumen_cu.initialized || !exec || !lumen_cu.cuGraphLaunch) return lumen_bool(0);
    int rc = lumen_cu.cuGraphLaunch(exec, lumen_gpu_cur_stream);
    if (rc != 0) { lumen_gpu_record_error("cuGraphLaunch", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_graph_destroy(LumenVal gv) {
    void *exec = (void *)(uintptr_t)lumen_require_int(gv, "gpu.graph_destroy");
    if (exec && lumen_cu.cuGraphExecDestroy) lumen_cu.cuGraphExecDestroy(exec);
    return lumen_nil();
}

/* ============================================================================
 * Wave C stdlib runtime support (path, fs, bits, bytes, crypto, regex, proc, http)
 * ========================================================================== */

static uint8_t *rt_extract_bytes(LumenVal v, size_t *out_len) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            uint8_t *buf = (uint8_t *)malloc(s->len ? s->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            if (s->len) memcpy(buf, s->data, s->len);
            *out_len = s->len;
            return buf;
        }
        if (o && o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            uint8_t *buf = (uint8_t *)malloc(l->len ? l->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            for (size_t i = 0; i < l->len; i++) {
                buf[i] = (uint8_t)(lumen_to_int(l->items[i]) & 0xFF);
            }
            *out_len = l->len;
            return buf;
        }
    }
    *out_len = 0;
    return (uint8_t *)calloc(1, 1);
}

static const char *rt_str_ptr(LumenVal v, size_t *out_len) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            if (out_len) *out_len = s->len;
            return s->data ? s->data : "";
        }
    }
    const char *c = lumen_cstr(v);
    if (out_len) *out_len = c ? strlen(c) : 0;
    return c ? c : "";
}

/* ---- path.* ------------------------------------------------------------- */

static int rt_is_alpha(char c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
}

static size_t rt_path_root_len(const char *s, size_t len) {
    if (len >= 2 && rt_is_alpha(s[0]) && s[1] == ':') {
        return (len >= 3 && (s[2] == '/' || s[2] == '\\')) ? 3 : 2;
    }
    if (len >= 1 && (s[0] == '/' || s[0] == '\\')) return 1;
    return 0;
}

static char *rt_path_normalize_cstr(const char *p, size_t len, size_t *out_len) {
    char *fwd = (char *)malloc(len + 1);
    for (size_t i = 0; i < len; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[len] = '\0';

    size_t rlen = rt_path_root_len(fwd, len);
    int abs_root = (rlen == 1) || (rlen == 3 && fwd[1] == ':' && fwd[2] == '/');

    size_t seg_cap = 16, nsegs = 0;
    char **segs = (char **)malloc(seg_cap * sizeof(char *));
    size_t i = rlen;
    while (i <= len) {
        size_t j = i;
        while (j < len && fwd[j] != '/') j++;
        size_t slen = j - i;
        if (slen == 0 || (slen == 1 && fwd[i] == '.')) {
            /* skip */
        } else if (slen == 2 && fwd[i] == '.' && fwd[i + 1] == '.') {
            if (nsegs > 0 && strcmp(segs[nsegs - 1], "..") != 0) {
                nsegs--;
            } else if (!abs_root) {
                if (nsegs == seg_cap) { seg_cap *= 2; segs = (char **)realloc(segs, seg_cap * sizeof(char *)); }
                fwd[j] = '\0';
                segs[nsegs++] = fwd + i;
            }
        } else {
            if (nsegs == seg_cap) { seg_cap *= 2; segs = (char **)realloc(segs, seg_cap * sizeof(char *)); }
            fwd[j] = '\0';
            segs[nsegs++] = fwd + i;
        }
        if (j >= len) break;
        i = j + 1;
    }

    size_t total = rlen + 1;
    for (size_t k = 0; k < nsegs; k++) total += strlen(segs[k]) + 1;
    char *res = (char *)malloc(total + 2);
    size_t pos = 0;
    for (size_t k = 0; k < rlen; k++) res[pos++] = fwd[k];
    for (size_t k = 0; k < nsegs; k++) {
        if (k > 0) res[pos++] = '/';
        size_t kl = strlen(segs[k]);
        memcpy(res + pos, segs[k], kl);
        pos += kl;
    }
    if (pos == 0) { res[pos++] = '.'; }
    res[pos] = '\0';
    free(segs);
    free(fwd);
    if (out_len) *out_len = pos;
    return res;
}

static int rt_path_is_abs_c(const char *p, size_t len) {
    if (len >= 1 && (p[0] == '/' || p[0] == '\\')) return 1;
    if (len >= 3 && rt_is_alpha(p[0]) && p[1] == ':' && (p[2] == '/' || p[2] == '\\')) return 1;
    return 0;
}

LumenVal lumen_path_normalize(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    size_t on = 0;
    char *r = rt_path_normalize_cstr(p, n, &on);
    LumenVal v = lumen_str_new_len(r, on);
    free(r);
    return v;
}

LumenVal lumen_path_is_abs(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    return lumen_bool(rt_path_is_abs_c(p, n));
}

LumenVal lumen_path_join(LumenVal av, LumenVal bv) {
    size_t n1 = 0, n2 = 0;
    const char *p1 = rt_str_ptr(av, &n1);
    const char *p2 = rt_str_ptr(bv, &n2);
    if (n2 == 0) return lumen_path_normalize(av);
    if (rt_path_is_abs_c(p2, n2) || n1 == 0) return lumen_path_normalize(bv);
    char *tmp = (char *)malloc(n1 + n2 + 2);
    memcpy(tmp, p1, n1);
    tmp[n1] = '/';
    memcpy(tmp + n1 + 1, p2, n2);
    tmp[n1 + 1 + n2] = '\0';
    size_t on = 0;
    char *norm = rt_path_normalize_cstr(tmp, n1 + 1 + n2, &on);
    LumenVal v = lumen_str_new_len(norm, on);
    free(norm);
    free(tmp);
    return v;
}

LumenVal lumen_path_dirname(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *fwd = (char *)malloc(n + 1);
    for (size_t i = 0; i < n; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[n] = '\0';
    size_t rlen = rt_path_root_len(fwd, n);
    size_t end = n;
    while (end > rlen && fwd[end - 1] == '/') end--;
    LumenVal out;
    if (end == rlen) {
        out = lumen_str_new_len(fwd, rlen);
    } else {
        size_t slash = (size_t)-1;
        for (size_t i = end; i > 0; i--) {
            if (fwd[i - 1] == '/') { slash = i - 1; break; }
        }
        if (slash == (size_t)-1 || slash < rlen) {
            out = lumen_str_new_len(fwd, rlen);
        } else {
            out = lumen_str_new_len(fwd, slash);
        }
    }
    free(fwd);
    return out;
}

static char *rt_basename_alloc(const char *p, size_t n, size_t *out_len) {
    char *fwd = (char *)malloc(n + 1);
    for (size_t i = 0; i < n; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[n] = '\0';
    size_t rlen = rt_path_root_len(fwd, n);
    size_t end = n;
    while (end > rlen && fwd[end - 1] == '/') end--;
    char *res;
    if (end == rlen) {
        res = (char *)malloc(1);
        res[0] = '\0';
        *out_len = 0;
    } else {
        size_t start = rlen;
        for (size_t i = end; i > rlen; i--) {
            if (fwd[i - 1] == '/') { start = i; break; }
        }
        size_t bl = end - start;
        res = (char *)malloc(bl + 1);
        memcpy(res, fwd + start, bl);
        res[bl] = '\0';
        *out_len = bl;
    }
    free(fwd);
    return res;
}

LumenVal lumen_path_basename(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    LumenVal v = lumen_str_new_len(b, bn);
    free(b);
    return v;
}

LumenVal lumen_path_stem(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    size_t dot = bn;
    for (size_t i = bn; i > 0; i--) {
        if (b[i - 1] == '.') {
            if (i - 1 > 0) dot = i - 1;
            break;
        }
    }
    LumenVal v = lumen_str_new_len(b, dot);
    free(b);
    return v;
}

LumenVal lumen_path_ext(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    size_t dot = bn;
    for (size_t i = bn; i > 0; i--) {
        if (b[i - 1] == '.') {
            if (i - 1 > 0) dot = i - 1;
            break;
        }
    }
    LumenVal v = (dot < bn) ? lumen_str_new_len(b + dot, bn - dot) : lumen_str_new_len("", 0);
    free(b);
    return v;
}

LumenVal lumen_path_with_ext(LumenVal pv, LumenVal ev) {
    size_t pn = 0, en = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *ext = rt_str_ptr(ev, &en);
    LumenVal dirv = lumen_path_dirname(pv);
    LumenVal stemv = lumen_path_stem(pv);
    size_t dn = 0, sn = 0;
    const char *dir = rt_str_ptr(dirv, &dn);
    const char *stem = rt_str_ptr(stemv, &sn);
    (void)p; (void)pn;
    size_t cap = dn + sn + en + 4;
    char *buf = (char *)malloc(cap);
    size_t pos = 0;
    if (dn > 0) {
        memcpy(buf + pos, dir, dn);
        pos += dn;
        if (buf[pos - 1] != '/') buf[pos++] = '/';
    }
    memcpy(buf + pos, stem, sn);
    pos += sn;
    if (en > 0) {
        if (ext[0] != '.') buf[pos++] = '.';
        memcpy(buf + pos, ext, en);
        pos += en;
    }
    buf[pos] = '\0';
    LumenVal out = lumen_str_new_len(buf, pos);
    free(buf);
    return out;
}

LumenVal lumen_path_abs(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    if (rt_path_is_abs_c(p, n)) return lumen_path_normalize(pv);
    char cwd[4096];
    if (!getcwd(cwd, sizeof(cwd))) return lumen_path_normalize(pv);
    size_t cn = strlen(cwd);
    char *tmp = (char *)malloc(cn + n + 2);
    memcpy(tmp, cwd, cn);
    tmp[cn] = '/';
    memcpy(tmp + cn + 1, p, n);
    tmp[cn + 1 + n] = '\0';
    size_t on = 0;
    char *norm = rt_path_normalize_cstr(tmp, cn + 1 + n, &on);
    LumenVal v = lumen_str_new_len(norm, on);
    free(norm);
    free(tmp);
    return v;
}

/* ---- fs.* --------------------------------------------------------------- */

LumenVal lumen_fs_read_text(LumenVal pv) { return lumen_os_read(pv); }
LumenVal lumen_fs_write_text(LumenVal pv, LumenVal tv) { return lumen_os_write(pv, tv); }
LumenVal lumen_fs_append_text(LumenVal pv, LumenVal tv) { return lumen_os_append(pv, tv); }
LumenVal lumen_fs_exists(LumenVal pv) { return lumen_os_exists(pv); }
LumenVal lumen_fs_is_file(LumenVal pv) { return lumen_os_is_file(pv); }
LumenVal lumen_fs_is_dir(LumenVal pv) { return lumen_os_is_dir(pv); }
LumenVal lumen_fs_rename(LumenVal a, LumenVal b) { return lumen_os_rename(a, b); }
LumenVal lumen_fs_list(LumenVal pv) { return lumen_os_listdir(pv); }

LumenVal lumen_fs_read_bytes(LumenVal pv) {
    FILE *f = fopen(lumen_cstr(pv), "rb");
    if (!f) return lumen_nil();
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz < 0) sz = 0;
    LumenVal lst = lumen_list_new((int64_t)sz);
    uint8_t buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((int64_t)buf[i]));
    }
    fclose(f);
    return lst;
}

LumenVal lumen_fs_write_bytes(LumenVal pv, LumenVal dv) {
    size_t len = 0;
    uint8_t *data = rt_extract_bytes(dv, &len);
    FILE *f = fopen(lumen_cstr(pv), "wb");
    if (!f) { free(data); return lumen_false(); }
    size_t wrote = len ? fwrite(data, 1, len, f) : 0;
    int ok = (fclose(f) == 0) && (wrote == len);
    free(data);
    return lumen_bool(ok);
}

LumenVal lumen_fs_size(LumenVal pv) {
    struct stat st;
    if (stat(lumen_cstr(pv), &st) != 0) return lumen_from_int(-1);
    if ((st.st_mode & S_IFMT) != S_IFREG) return lumen_from_int(-1);
    return lumen_from_int((int64_t)st.st_size);
}

static int rt_mkdir_one(const char *p) {
#ifdef _WIN32
    return mkdir(p) == 0;
#else
    return mkdir(p, 0777) == 0;
#endif
}

LumenVal lumen_fs_mkdir_all(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    if (n == 0) return lumen_false();
    char *buf = (char *)malloc(n + 1);
    for (size_t i = 0; i < n; i++) buf[i] = (p[i] == '\\') ? '/' : p[i];
    buf[n] = '\0';
    size_t rlen = rt_path_root_len(buf, n);
    for (size_t i = rlen ? rlen : 1; i <= n; i++) {
        if (buf[i] == '/' || buf[i] == '\0') {
            char saved = buf[i];
            buf[i] = '\0';
            if (buf[0] != '\0') {
                struct stat st;
                if (stat(buf, &st) != 0) {
                    if (!rt_mkdir_one(buf)) { free(buf); return lumen_false(); }
                } else if ((st.st_mode & S_IFMT) != S_IFDIR) {
                    free(buf);
                    return lumen_false();
                }
            }
            buf[i] = saved;
        }
    }
    free(buf);
    return lumen_true();
}

LumenVal lumen_fs_remove(LumenVal pv) {
    const char *p = lumen_cstr(pv);
    if (remove(p) == 0) return lumen_true();
    return lumen_bool(rmdir(p) == 0);
}

static int rt_remove_all_rec(const char *p) {
    struct stat st;
    if (stat(p, &st) != 0) return 0;
    if ((st.st_mode & S_IFMT) != S_IFDIR) return remove(p) == 0;
    DIR *d = opendir(p);
    if (!d) return 0;
    struct dirent *e;
    int ok = 1;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        size_t lp = strlen(p), ln = strlen(e->d_name);
        char *sub = (char *)malloc(lp + ln + 2);
        snprintf(sub, lp + ln + 2, "%s/%s", p, e->d_name);
        if (!rt_remove_all_rec(sub)) ok = 0;
        free(sub);
    }
    closedir(d);
    if (rmdir(p) != 0) ok = 0;
    return ok;
}

LumenVal lumen_fs_remove_all(LumenVal pv) {
    return lumen_bool(rt_remove_all_rec(lumen_cstr(pv)));
}

LumenVal lumen_fs_copy(LumenVal sv, LumenVal dv) {
    FILE *in = fopen(lumen_cstr(sv), "rb");
    if (!in) return lumen_false();
    FILE *out = fopen(lumen_cstr(dv), "wb");
    if (!out) { fclose(in); return lumen_false(); }
    char buf[8192];
    size_t n;
    int ok = 1;
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) { ok = 0; break; }
    }
    if (ferror(in)) ok = 0;
    fclose(in);
    if (fclose(out) != 0) ok = 0;
    return lumen_bool(ok);
}

static int rt_walk_collect(const char *base, const char *rel, char ***arr, size_t *len, size_t *cap) {
    DIR *d = opendir(base);
    if (!d) return 0;
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        size_t lb = strlen(base), ln = strlen(e->d_name), lr = strlen(rel);
        char *full = (char *)malloc(lb + ln + 2);
        snprintf(full, lb + ln + 2, "%s/%s", base, e->d_name);
        char *nrel = (char *)malloc(lr + ln + 2);
        if (lr == 0) snprintf(nrel, lr + ln + 2, "%s", e->d_name);
        else snprintf(nrel, lr + ln + 2, "%s/%s", rel, e->d_name);
        struct stat st;
        if (stat(full, &st) == 0 && (st.st_mode & S_IFMT) == S_IFDIR) {
            rt_walk_collect(full, nrel, arr, len, cap);
            free(nrel);
        } else {
            if (*len == *cap) {
                *cap = (*cap == 0) ? 16 : (*cap * 2);
                *arr = (char **)realloc(*arr, *cap * sizeof(char *));
            }
            (*arr)[(*len)++] = nrel;
        }
        free(full);
    }
    closedir(d);
    return 1;
}

LumenVal lumen_fs_walk(LumenVal pv) {
    const char *root = lumen_cstr(pv);
    char **arr = NULL;
    size_t len = 0, cap = 0;
    if (!rt_walk_collect(root, "", &arr, &len, &cap)) {
        free(arr);
        return lumen_nil();
    }
    if (len > 1) qsort(arr, len, sizeof(char *), os_cmpstr);
    LumenVal lst = lumen_list_new((int64_t)len);
    for (size_t i = 0; i < len; i++) {
        lumen_list_push(lst, lumen_str_new(arr[i]));
        free(arr[i]);
    }
    free(arr);
    return lst;
}

LumenVal lumen_fs_temp_dir(void) {
#ifdef _WIN32
    char buf[MAX_PATH + 2];
    DWORD n = GetTempPathA(MAX_PATH + 1, buf);
    if (n > 0 && n <= MAX_PATH) {
        size_t on = 0;
        char *r = rt_path_normalize_cstr(buf, (size_t)n, &on);
        LumenVal v = lumen_str_new_len(r, on);
        free(r);
        return v;
    }
#endif
    const char *t = getenv("TMPDIR");
    if (!t || !*t) t = getenv("TEMP");
    if (!t || !*t) t = getenv("TMP");
    if (!t || !*t) t = "/tmp";
    size_t on = 0;
    char *r = rt_path_normalize_cstr(t, strlen(t), &on);
    LumenVal v = lumen_str_new_len(r, on);
    free(r);
    return v;
}

/* ---- bits.* ------------------------------------------------------------- */

LumenVal lumen_bits_popcount(LumenVal xv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int c = 0;
    while (v) { v &= (v - 1); c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_clz32(LumenVal xv) {
    uint32_t v = (uint32_t)lumen_to_int(xv);
    if (v == 0) return lumen_from_int(32);
    int c = 0;
    while ((v & 0x80000000U) == 0) { v <<= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_ctz32(LumenVal xv) {
    uint32_t v = (uint32_t)lumen_to_int(xv);
    if (v == 0) return lumen_from_int(32);
    int c = 0;
    while ((v & 1U) == 0) { v >>= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_rotl32(LumenVal xv, LumenVal nv) {
    uint32_t v = (uint32_t)lumen_to_int(xv);
    uint32_t n = (uint32_t)(lumen_to_int(nv) & 31);
    uint32_t r = n ? ((v << n) | (v >> (32 - n))) : v;
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_rotr32(LumenVal xv, LumenVal nv) {
    uint32_t v = (uint32_t)lumen_to_int(xv);
    uint32_t n = (uint32_t)(lumen_to_int(nv) & 31);
    uint32_t r = n ? ((v >> n) | (v << (32 - n))) : v;
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_bswap32(LumenVal xv) {
    uint32_t v = (uint32_t)lumen_to_int(xv);
    uint32_t r = ((v & 0xFFU) << 24) | ((v & 0xFF00U) << 8) | ((v >> 8) & 0xFF00U) | ((v >> 24) & 0xFFU);
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_bit_len(LumenVal xv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int c = 0;
    while (v) { v >>= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_get(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int64_t idx = lumen_to_int(iv);
    return lumen_bool(idx >= 0 && idx < 64 && ((v >> (unsigned)idx) & 1U) != 0);
}

LumenVal lumen_bits_set(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int64_t idx = lumen_to_int(iv);
    if (idx >= 0 && idx < 64) v |= (UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

LumenVal lumen_bits_clear(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int64_t idx = lumen_to_int(iv);
    if (idx >= 0 && idx < 64) v &= ~(UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

LumenVal lumen_bits_toggle(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)lumen_to_int(xv);
    int64_t idx = lumen_to_int(iv);
    if (idx >= 0 && idx < 64) v ^= (UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

uint16_t lumen_raw_f32_to_f16(float f) {
    uint32_t x;
    memcpy(&x, &f, 4);
    uint32_t sign = (x >> 16) & 0x8000u;
    uint32_t mant = x & 0x007FFFFFu;
    int32_t exp = (int32_t)((x >> 23) & 0xFFu);
    if (exp == 0xFF) {
        if (mant == 0) return (uint16_t)(sign | 0x7C00u);
        uint16_t nan_m = (uint16_t)(mant >> 13);
        return (uint16_t)(sign | 0x7C00u | (nan_m ? nan_m : 1u));
    }
    int32_t h_exp = exp - 127 + 15;
    if (h_exp >= 31) return (uint16_t)(sign | 0x7C00u);
    if (h_exp <= 0) {
        if (h_exp < -10) return (uint16_t)sign;
        uint32_t sig = mant | 0x00800000u;
        uint32_t shift = (uint32_t)(14 - h_exp);
        uint32_t half_m = sig >> shift;
        uint32_t rem = sig & ((1u << shift) - 1u);
        uint32_t mid = 1u << (shift - 1u);
        if (rem > mid || (rem == mid && (half_m & 1u))) half_m++;
        return (uint16_t)(sign | half_m);
    }
    uint32_t half_m = mant >> 13;
    uint32_t rem = mant & 0x1FFFu;
    if (rem > 0x1000u || (rem == 0x1000u && (half_m & 1u))) {
        half_m++;
        if (half_m == 0x0400u) {
            half_m = 0;
            h_exp++;
            if (h_exp >= 31) return (uint16_t)(sign | 0x7C00u);
        }
    }
    return (uint16_t)(sign | ((uint32_t)h_exp << 10) | half_m);
}

float lumen_raw_f16_to_f32(uint16_t h) {
    uint32_t sign = ((uint32_t)(h & 0x8000u)) << 16;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x03FFu;
    uint32_t f;
    if (exp == 0) {
        if (mant == 0) {
            f = sign;
        } else {
            exp = 1;
            while ((mant & 0x0400u) == 0) { mant <<= 1; exp--; }
            mant &= 0x03FFu;
            f = sign | ((exp + (127 - 15)) << 23) | (mant << 13);
        }
    } else if (exp == 31) {
        f = sign | 0x7F800000u | (mant << 13);
    } else {
        f = sign | ((exp + (127 - 15)) << 23) | (mant << 13);
    }
    float out;
    memcpy(&out, &f, 4);
    return out;
}

uint16_t lumen_raw_f32_to_bf16(float f) {
    uint32_t x;
    memcpy(&x, &f, 4);
    if ((x & 0x7FFFFFFFu) > 0x7F800000u) return (uint16_t)((x >> 16) | 0x0040u);
    uint32_t lsb = (x >> 16) & 1u;
    x += 0x7FFFu + lsb;
    return (uint16_t)(x >> 16);
}

float lumen_raw_bf16_to_f32(uint16_t b) {
    uint32_t x = ((uint32_t)b) << 16;
    float out;
    memcpy(&out, &x, 4);
    return out;
}

LumenVal lumen_bits_f64_to_u64(LumenVal xv) {
    double d = as_num(xv);
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)u);
}

LumenVal lumen_bits_u64_to_f64(LumenVal uv) {
    uint64_t u = (uint64_t)lumen_to_int(uv);
    double d;
    memcpy(&d, &u, 8);
    return lumen_from_double(d);
}

LumenVal lumen_bits_f64_hi32(LumenVal xv) {
    double d = as_num(xv);
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)(uint32_t)(u >> 32));
}

LumenVal lumen_bits_f64_lo32(LumenVal xv) {
    double d = as_num(xv);
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)(uint32_t)(u & 0xFFFFFFFFu));
}

LumenVal lumen_bits_f64_from_parts(LumenVal hiv, LumenVal lov) {
    uint64_t hi = (uint64_t)(uint32_t)lumen_to_int(hiv);
    uint64_t lo = (uint64_t)(uint32_t)lumen_to_int(lov);
    uint64_t u = (hi << 32) | lo;
    double d;
    memcpy(&d, &u, 8);
    return lumen_from_double(d);
}

LumenVal lumen_bits_f32_to_u32(LumenVal xv) {
    float f = (float)as_num(xv);
    uint32_t u;
    memcpy(&u, &f, 4);
    return lumen_from_int((int64_t)u);
}

LumenVal lumen_bits_u32_to_f32(LumenVal uv) {
    uint32_t u = (uint32_t)lumen_to_int(uv);
    float f;
    memcpy(&f, &u, 4);
    return lumen_from_double((double)f);
}

LumenVal lumen_bits_f32_to_f16(LumenVal xv) {
    return lumen_from_int((int64_t)lumen_raw_f32_to_f16((float)as_num(xv)));
}

LumenVal lumen_bits_f16_to_f32(LumenVal hv) {
    return lumen_from_double((double)lumen_raw_f16_to_f32((uint16_t)lumen_to_int(hv)));
}

LumenVal lumen_bits_f32_to_bf16(LumenVal xv) {
    return lumen_from_int((int64_t)lumen_raw_f32_to_bf16((float)as_num(xv)));
}

LumenVal lumen_bits_bf16_to_f32(LumenVal hv) {
    return lumen_from_double((double)lumen_raw_bf16_to_f32((uint16_t)lumen_to_int(hv)));
}

/* ---- bytes.* ------------------------------------------------------------ */

static LumenVal rt_bytes_to_hex_val(const uint8_t *d, size_t n) {
    static const char HEX[] = "0123456789abcdef";
    char *out = (char *)malloc(n * 2 + 1);
    for (size_t i = 0; i < n; i++) {
        out[i * 2] = HEX[(d[i] >> 4) & 0xF];
        out[i * 2 + 1] = HEX[d[i] & 0xF];
    }
    out[n * 2] = '\0';
    LumenVal v = lumen_str_new_len(out, n * 2);
    free(out);
    return v;
}

static int rt_hex_nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

LumenVal lumen_bytes_from_str(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((uint8_t)s[i]));
    return lst;
}

LumenVal lumen_bytes_to_str(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal v = lumen_str_new_len((const char *)d, n);
    free(d);
    return v;
}

LumenVal lumen_bytes_to_hex(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal v = rt_bytes_to_hex_val(d, n);
    free(d);
    return v;
}

LumenVal lumen_bytes_from_hex(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    if (n % 2 != 0) return lumen_nil();
    LumenVal lst = lumen_list_new((int64_t)(n / 2));
    for (size_t i = 0; i < n; i += 2) {
        int hi = rt_hex_nibble(s[i]);
        int lo = rt_hex_nibble(s[i + 1]);
        if (hi < 0 || lo < 0) return lumen_nil();
        lumen_list_push(lst, lumen_from_int((hi << 4) | lo));
    }
    return lst;
}

LumenVal lumen_bytes_b64_encode(LumenVal xv) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n);
    size_t cap = ((n + 2) / 3) * 4 + 1;
    char *out = (char *)malloc(cap);
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        uint32_t a = d[i];
        uint32_t b = (i + 1 < n) ? d[i + 1] : 0;
        uint32_t c = (i + 2 < n) ? d[i + 2] : 0;
        uint32_t v = (a << 16) | (b << 8) | c;
        out[j++] = TBL[(v >> 18) & 63];
        out[j++] = TBL[(v >> 12) & 63];
        out[j++] = (i + 1 < n) ? TBL[(v >> 6) & 63] : '=';
        out[j++] = (i + 2 < n) ? TBL[v & 63] : '=';
    }
    out[j] = '\0';
    LumenVal res = lumen_str_new_len(out, j);
    free(out);
    free(d);
    return res;
}

static int rt_b64_idx(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

static uint8_t *rt_b64_decode_raw(const char *s, size_t n, size_t *out_len, int *ok) {
    char *clean = (char *)malloc(n + 1);
    size_t cn = 0;
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (c != ' ' && c != '\n' && c != '\r' && c != '\t') clean[cn++] = c;
    }
    if (cn % 4 != 0) { free(clean); *ok = 0; *out_len = 0; return NULL; }
    uint8_t *out = (uint8_t *)malloc((cn / 4) * 3 + 1);
    size_t j = 0;
    for (size_t i = 0; i < cn; i += 4) {
        int is_last = (i + 4 == cn);
        int pad = (clean[i + 2] == '=' && clean[i + 3] == '=') ? 2 : (clean[i + 3] == '=' ? 1 : 0);
        if (pad > 0 && !is_last) { free(clean); free(out); *ok = 0; *out_len = 0; return NULL; }
        int a = rt_b64_idx(clean[i]);
        int b = rt_b64_idx(clean[i + 1]);
        int c = (pad == 2) ? 0 : rt_b64_idx(clean[i + 2]);
        int d = (pad >= 1) ? 0 : rt_b64_idx(clean[i + 3]);
        if (a < 0 || b < 0 || c < 0 || d < 0) { free(clean); free(out); *ok = 0; *out_len = 0; return NULL; }
        uint32_t v = ((uint32_t)a << 18) | ((uint32_t)b << 12) | ((uint32_t)c << 6) | (uint32_t)d;
        out[j++] = (uint8_t)((v >> 16) & 0xFF);
        if (pad < 2) out[j++] = (uint8_t)((v >> 8) & 0xFF);
        if (pad < 1) out[j++] = (uint8_t)(v & 0xFF);
    }
    free(clean);
    *ok = 1;
    *out_len = j;
    return out;
}

LumenVal lumen_bytes_b64_decode(LumenVal sv) {
    size_t n = 0, on = 0;
    int ok = 0;
    const char *s = rt_str_ptr(sv, &n);
    uint8_t *d = rt_b64_decode_raw(s, n, &on, &ok);
    if (!ok) return lumen_nil();
    LumenVal v = lumen_str_new_len((const char *)d, on);
    free(d);
    return v;
}

LumenVal lumen_bytes_b64_decode_bytes(LumenVal sv) {
    size_t n = 0, on = 0;
    int ok = 0;
    const char *s = rt_str_ptr(sv, &n);
    uint8_t *d = rt_b64_decode_raw(s, n, &on, &ok);
    if (!ok) return lumen_nil();
    LumenVal lst = lumen_list_new((int64_t)on);
    for (size_t i = 0; i < on; i++) lumen_list_push(lst, lumen_from_int(d[i]));
    free(d);
    return lst;
}

LumenVal lumen_bytes_pack_u32_le(LumenVal nv) {
    uint32_t u = (uint32_t)lumen_to_int(nv);
    LumenVal lst = lumen_list_new(4);
    lumen_list_push(lst, lumen_from_int(u & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 8) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 16) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 24) & 0xFFU));
    return lst;
}

LumenVal lumen_bytes_pack_u32_be(LumenVal nv) {
    uint32_t u = (uint32_t)lumen_to_int(nv);
    LumenVal lst = lumen_list_new(4);
    lumen_list_push(lst, lumen_from_int((u >> 24) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 16) & 0xFFU));
    lumen_list_push(lst, lumen_from_int((u >> 8) & 0xFFU));
    lumen_list_push(lst, lumen_from_int(u & 0xFFU));
    return lst;
}

LumenVal lumen_bytes_unpack_u32_le(LumenVal xv, LumenVal ov) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    int64_t off = lumen_to_int(ov);
    if (off < 0 || (size_t)off + 4 > len || (size_t)off + 4 < (size_t)off) {
        free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = (uint32_t)d[o] | ((uint32_t)d[o + 1] << 8) | ((uint32_t)d[o + 2] << 16) | ((uint32_t)d[o + 3] << 24);
    free(d);
    return lumen_from_int((int64_t)(uint64_t)u);
}

LumenVal lumen_bytes_unpack_u32_be(LumenVal xv, LumenVal ov) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    int64_t off = lumen_to_int(ov);
    if (off < 0 || (size_t)off + 4 > len || (size_t)off + 4 < (size_t)off) {
        free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = ((uint32_t)d[o] << 24) | ((uint32_t)d[o + 1] << 16) | ((uint32_t)d[o + 2] << 8) | (uint32_t)d[o + 3];
    free(d);
    return lumen_from_int((int64_t)(uint64_t)u);
}

/* ---- crypto.* ----------------------------------------------------------- */

#define RT_ROTR32(x, n) (((x) >> (n)) | ((x) << (32 - (n))))

static void rt_sha256_raw(const uint8_t *data, size_t len, uint8_t out[32]) {
    static const uint32_t K[64] = {
        0x428a2f98U,0x71374491U,0xb5c0fbcfU,0xe9b5dba5U,0x3956c25bU,0x59f111f1U,0x923f82a4U,0xab1c5ed5U,
        0xd807aa98U,0x12835b01U,0x243185beU,0x550c7dc3U,0x72be5d74U,0x80deb1feU,0x9bdc06a7U,0xc19bf174U,
        0xe49b69c1U,0xefbe4786U,0x0fc19dc6U,0x240ca1ccU,0x2de92c6fU,0x4a7484aaU,0x5cb0a9dcU,0x76f988daU,
        0x983e5152U,0xa831c66dU,0xb00327c8U,0xbf597fc7U,0xc6e00bf3U,0xd5a79147U,0x06ca6351U,0x14292967U,
        0x27b70a85U,0x2e1b2138U,0x4d2c6dfcU,0x53380d13U,0x650a7354U,0x766a0abbU,0x81c2c92eU,0x92722c85U,
        0xa2bfe8a1U,0xa81a664bU,0xc24b8b70U,0xc76c51a3U,0xd192e819U,0xd6990624U,0xf40e3585U,0x106aa070U,
        0x19a4c116U,0x1e376c08U,0x2748774cU,0x34b0bcb5U,0x391c0cb3U,0x4ed8aa4aU,0x5b9cca4fU,0x682e6ff3U,
        0x748f82eeU,0x78a5636fU,0x84c87814U,0x8cc70208U,0x90befffaU,0xa4506cebU,0xbef9a3f7U,0xc67178f2U
    };
    uint32_t h[8] = {
        0x6a09e667U, 0xbb67ae85U, 0x3c6ef372U, 0xa54ff53aU,
        0x510e527fU, 0x9b05688cU, 0x1f83d9abU, 0x5be0cd19U
    };
    size_t plen = len + 1 + ((56 - ((len + 1) % 64) + 64) % 64) + 8;
    uint8_t *pad = (uint8_t *)calloc(1, plen);
    if (len) memcpy(pad, data, len);
    pad[len] = 0x80;
    uint64_t bitlen = (uint64_t)len * 8ULL;
    for (int i = 0; i < 8; i++) pad[plen - 8 + i] = (uint8_t)(bitlen >> (56 - i * 8));

    for (size_t off = 0; off < plen; off += 64) {
        uint32_t w[64];
        for (int i = 0; i < 16; i++) {
            w[i] = ((uint32_t)pad[off + i*4] << 24) | ((uint32_t)pad[off + i*4 + 1] << 16) |
                   ((uint32_t)pad[off + i*4 + 2] << 8) | (uint32_t)pad[off + i*4 + 3];
        }
        for (int i = 16; i < 64; i++) {
            uint32_t s0 = RT_ROTR32(w[i-15], 7) ^ RT_ROTR32(w[i-15], 18) ^ (w[i-15] >> 3);
            uint32_t s1 = RT_ROTR32(w[i-2], 17) ^ RT_ROTR32(w[i-2], 19) ^ (w[i-2] >> 10);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint32_t a=h[0], b=h[1], c=h[2], d=h[3], e=h[4], f=h[5], g=h[6], hh=h[7];
        for (int i = 0; i < 64; i++) {
            uint32_t s1 = RT_ROTR32(e, 6) ^ RT_ROTR32(e, 11) ^ RT_ROTR32(e, 25);
            uint32_t ch = (e & f) ^ ((~e) & g);
            uint32_t t1 = hh + s1 + ch + K[i] + w[i];
            uint32_t s0 = RT_ROTR32(a, 2) ^ RT_ROTR32(a, 13) ^ RT_ROTR32(a, 22);
            uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint32_t t2 = s0 + maj;
            hh = g; g = f; f = e; e = d + t1;
            d = c; c = b; b = a; a = t1 + t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    free(pad);
    for (int i = 0; i < 8; i++) {
        out[i*4]   = (uint8_t)(h[i] >> 24);
        out[i*4+1] = (uint8_t)(h[i] >> 16);
        out[i*4+2] = (uint8_t)(h[i] >> 8);
        out[i*4+3] = (uint8_t)(h[i]);
    }
}

LumenVal lumen_crypto_sha256(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    uint8_t digest[32];
    rt_sha256_raw(d, len, digest);
    free(d);
    return rt_bytes_to_hex_val(digest, 32);
}

LumenVal lumen_crypto_hmac_sha256(LumenVal kv, LumenVal mv) {
    size_t kl = 0, ml = 0;
    uint8_t *k = rt_extract_bytes(kv, &kl);
    uint8_t *m = rt_extract_bytes(mv, &ml);
    uint8_t kb[64];
    memset(kb, 0, sizeof(kb));
    if (kl > 64) rt_sha256_raw(k, kl, kb);
    else if (kl > 0) memcpy(kb, k, kl);
    uint8_t *ipad = (uint8_t *)malloc(64 + ml);
    uint8_t opad[96];
    for (int i = 0; i < 64; i++) {
        ipad[i] = kb[i] ^ 0x36U;
        opad[i] = kb[i] ^ 0x5cU;
    }
    if (ml) memcpy(ipad + 64, m, ml);
    rt_sha256_raw(ipad, 64 + ml, opad + 64);
    uint8_t mac[32];
    rt_sha256_raw(opad, 96, mac);
    free(ipad);
    free(k);
    free(m);
    return rt_bytes_to_hex_val(mac, 32);
}

LumenVal lumen_crypto_fnv1a(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    uint32_t h = 0x811c9dc5U;
    for (size_t i = 0; i < len; i++) {
        h ^= d[i];
        h *= 0x01000193U;
    }
    free(d);
    return lumen_from_int((int64_t)(uint64_t)h);
}

LumenVal lumen_crypto_crc32(LumenVal xv) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    uint32_t crc = 0xFFFFFFFFU;
    for (size_t i = 0; i < len; i++) {
        crc ^= d[i];
        for (int j = 0; j < 8; j++) {
            uint32_t mask = (uint32_t)(-(int32_t)(crc & 1U));
            crc = (crc >> 1) ^ (0xEDB88320U & mask);
        }
    }
    free(d);
    return lumen_from_int((int64_t)(uint64_t)(~crc));
}

static int rt_csprng(uint8_t *buf, size_t n) {
    if (n == 0) return 1;
#ifdef _WIN32
    HMODULE hb = LoadLibraryA("bcrypt.dll");
    if (hb) {
        typedef LONG (WINAPI *PFN_BCryptGenRandom)(void*, uint8_t*, ULONG, ULONG);
        PFN_BCryptGenRandom fn = (PFN_BCryptGenRandom)(void *)GetProcAddress(hb, "BCryptGenRandom");
        if (fn && fn(NULL, buf, (ULONG)n, 2) >= 0) return 1;
    }
    HMODULE ha = LoadLibraryA("advapi32.dll");
    if (ha) {
        typedef BOOLEAN (WINAPI *PFN_RtlGenRandom)(void*, ULONG);
        PFN_RtlGenRandom fn = (PFN_RtlGenRandom)(void *)GetProcAddress(ha, "SystemFunction036");
        if (fn && fn(buf, (ULONG)n)) return 1;
    }
    return 0;
#else
    FILE *f = fopen("/dev/urandom", "rb");
    if (!f) return 0;
    size_t got = fread(buf, 1, n, f);
    fclose(f);
    return got == n;
#endif
}

LumenVal lumen_crypto_random_bytes(LumenVal nv) {
    int64_t n = lumen_to_int(nv);
    if (n < 0) n = 0;
    uint8_t *buf = (uint8_t *)malloc((size_t)n ? (size_t)n : 1);
    if (!rt_csprng(buf, (size_t)n)) { free(buf); lumen_die("crypto.random_bytes: OS CSPRNG failed"); }
    LumenVal lst = lumen_list_new(n);
    for (int64_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int(buf[i]));
    free(buf);
    return lst;
}

LumenVal lumen_crypto_random_hex(LumenVal nv) {
    int64_t n = lumen_to_int(nv);
    if (n < 0) n = 0;
    uint8_t *buf = (uint8_t *)malloc((size_t)n ? (size_t)n : 1);
    if (!rt_csprng(buf, (size_t)n)) { free(buf); lumen_die("crypto.random_hex: OS CSPRNG failed"); }
    LumenVal v = rt_bytes_to_hex_val(buf, (size_t)n);
    free(buf);
    return v;
}

LumenVal lumen_crypto_ct_eq(LumenVal av, LumenVal bv) {
    size_t la = 0, lb = 0;
    uint8_t *a = rt_extract_bytes(av, &la);
    uint8_t *b = rt_extract_bytes(bv, &lb);
    int eq = 0;
    if (la == lb) {
        uint8_t diff = 0;
        for (size_t i = 0; i < la; i++) diff |= (a[i] ^ b[i]);
        eq = (diff == 0);
    }
    free(a);
    free(b);
    return lumen_bool(eq);
}

/* ---- regex.* (Thompson NFA matching regex_engine.rs) -------------------- */

enum {
    RX_BYTE = 0,
    RX_ANY,
    RX_CLASS,
    RX_BOL,
    RX_EOL,
    RX_SPLIT,
    RX_JMP,
    RX_MATCH
};

typedef struct {
    int op;
    uint8_t ch;
    int negate;
    uint64_t bm[4];
    size_t a;
    size_t b;
} RxInst;

typedef struct {
    RxInst *prog;
    size_t len;
    size_t cap;
    size_t start;
} RxProg;

typedef struct {
    size_t start;
    size_t *outs;
    size_t nouts;
    size_t cap;
} RxFrag;

static void rx_bm_set(uint64_t bm[4], uint8_t b) { bm[b >> 6] |= (UINT64_C(1) << (b & 63)); }
static int rx_bm_has(const uint64_t bm[4], uint8_t b) { return (bm[b >> 6] & (UINT64_C(1) << (b & 63))) != 0; }

static int rx_is_alnum(uint8_t b) {
    return (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z') || (b >= '0' && b <= '9');
}

static int rx_fill_esc_class(uint64_t bm[4], uint8_t esc) {
    if (esc == 'd') { for (int c = '0'; c <= '9'; c++) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'D') { for (int c = 0; c < 256; c++) if (c < '0' || c > '9') rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'w') { for (int c = 0; c < 256; c++) if (rx_is_alnum((uint8_t)c) || c == '_') rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'W') { for (int c = 0; c < 256; c++) if (!(rx_is_alnum((uint8_t)c) || c == '_')) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 's') {
        const uint8_t ws[6] = {' ', '\t', '\r', '\n', 0x0B, 0x0C};
        for (int i = 0; i < 6; i++) rx_bm_set(bm, ws[i]);
        return 1;
    }
    if (esc == 'S') {
        for (int c = 0; c < 256; c++) {
            if (!(c == ' ' || c == '\t' || c == '\r' || c == '\n' || c == 0x0B || c == 0x0C)) rx_bm_set(bm, (uint8_t)c);
        }
        return 1;
    }
    return 0;
}

static size_t rx_emit(RxProg *p, RxInst inst) {
    if (p->len == p->cap) {
        p->cap = p->cap ? p->cap * 2 : 32;
        p->prog = (RxInst *)realloc(p->prog, p->cap * sizeof(RxInst));
    }
    p->prog[p->len] = inst;
    return p->len++;
}

static RxFrag rx_frag_one(size_t start, size_t out_idx) {
    RxFrag f;
    f.start = start;
    f.cap = 4;
    f.outs = (size_t *)malloc(f.cap * sizeof(size_t));
    f.outs[0] = out_idx;
    f.nouts = 1;
    return f;
}

static void rx_frag_push(RxFrag *f, size_t idx) {
    if (f->nouts == f->cap) {
        f->cap = f->cap ? f->cap * 2 : 4;
        f->outs = (size_t *)realloc(f->outs, f->cap * sizeof(size_t));
    }
    f->outs[f->nouts++] = idx;
}

static void rx_patch(RxProg *p, const RxFrag *f, size_t target) {
    for (size_t i = 0; i < f->nouts; i++) {
        RxInst *ins = &p->prog[f->outs[i]];
        if (ins->op == RX_JMP) ins->a = target;
        else if (ins->op == RX_SPLIT) {
            if (ins->a == SIZE_MAX) ins->a = target;
            if (ins->b == SIZE_MAX) ins->b = target;
        }
    }
}

typedef struct {
    const uint8_t *pat;
    size_t len;
    size_t pos;
    RxProg prog;
} RxParse;

static int rx_parse_alt(RxParse *st, RxFrag *out);

static int rx_class_char(RxParse *st, uint8_t *out) {
    if (st->pos >= st->len) return 0;
    if (st->pat[st->pos] == '\\') {
        st->pos++;
        if (st->pos >= st->len) return 0;
        uint8_t esc = st->pat[st->pos++];
        *out = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
        return 1;
    }
    *out = st->pat[st->pos++];
    return 1;
}

static int rx_parse_class(RxParse *st, RxInst *out) {
    memset(out, 0, sizeof(*out));
    out->op = RX_CLASS;
    if (st->pos < st->len && st->pat[st->pos] == '^') { out->negate = 1; st->pos++; }
    int first = 1;
    while (st->pos < st->len) {
        if (st->pat[st->pos] == ']' && !first) { st->pos++; return 1; }
        first = 0;
        if (st->pat[st->pos] == '\\') {
            st->pos++;
            if (st->pos >= st->len) return 0;
            uint8_t esc = st->pat[st->pos++];
            if (rx_fill_esc_class(out->bm, esc)) continue;
            uint8_t c = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
            if (st->pos + 1 < st->len && st->pat[st->pos] == '-' && st->pat[st->pos + 1] != ']') {
                st->pos++;
                uint8_t end = 0;
                if (!rx_class_char(st, &end) || end < c) return 0;
                for (int k = c; k <= end; k++) rx_bm_set(out->bm, (uint8_t)k);
            } else rx_bm_set(out->bm, c);
            continue;
        }
        uint8_t c = st->pat[st->pos++];
        if (st->pos + 1 < st->len && st->pat[st->pos] == '-' && st->pat[st->pos + 1] != ']') {
            st->pos++;
            uint8_t end = 0;
            if (!rx_class_char(st, &end) || end < c) return 0;
            for (int k = c; k <= end; k++) rx_bm_set(out->bm, (uint8_t)k);
        } else rx_bm_set(out->bm, c);
    }
    return 0;
}

static int rx_parse_atom(RxParse *st, int *has_atom, RxFrag *out) {
    *has_atom = 0;
    if (st->pos >= st->len) return 1;
    uint8_t c = st->pat[st->pos];
    if (c == '|' || c == ')') return 1;
    if (c == '*' || c == '+' || c == '?') return 0;
    if (c == '(') {
        st->pos++;
        if (!rx_parse_alt(st, out)) return 0;
        if (st->pos >= st->len || st->pat[st->pos] != ')') { free(out->outs); return 0; }
        st->pos++;
        *has_atom = 1;
        return 1;
    }
    RxInst ins;
    memset(&ins, 0, sizeof(ins));
    if (c == '[') {
        st->pos++;
        if (!rx_parse_class(st, &ins)) return 0;
    } else if (c == '.') {
        st->pos++; ins.op = RX_ANY;
    } else if (c == '^') {
        st->pos++; ins.op = RX_BOL;
    } else if (c == '$') {
        st->pos++; ins.op = RX_EOL;
    } else if (c == '\\') {
        st->pos++;
        if (st->pos >= st->len) return 0;
        uint8_t esc = st->pat[st->pos++];
        if (rx_fill_esc_class(ins.bm, esc)) { ins.op = RX_CLASS; }
        else {
            ins.op = RX_BYTE;
            ins.ch = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
        }
    } else {
        st->pos++; ins.op = RX_BYTE; ins.ch = c;
    }
    size_t idx = rx_emit(&st->prog, ins);
    RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
    size_t jidx = rx_emit(&st->prog, j);
    *out = rx_frag_one(idx, jidx);
    *has_atom = 1;
    return 1;
}

static int rx_parse_term(RxParse *st, int *has_term, RxFrag *out) {
    int ha = 0;
    RxFrag f = {0, NULL, 0, 0};
    if (!rx_parse_atom(st, &ha, &f)) return 0;
    if (!ha) { *has_term = 0; return 1; }
    while (st->pos < st->len) {
        uint8_t q = st->pat[st->pos];
        if (q == '*') {
            st->pos++;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT; sp.a = f.start; sp.b = SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(sidx, sidx);
        } else if (q == '+') {
            st->pos++;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT; sp.a = f.start; sp.b = SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(f.start, sidx);
        } else if (q == '?') {
            st->pos++;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT; sp.a = f.start; sp.b = SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_frag_push(&f, sidx);
            f.start = sidx;
        } else break;
    }
    *out = f;
    *has_term = 1;
    return 1;
}

static int rx_parse_concat(RxParse *st, RxFrag *out) {
    int has_acc = 0;
    RxFrag acc = {0, NULL, 0, 0};
    for (;;) {
        int ht = 0;
        RxFrag nx = {0, NULL, 0, 0};
        if (!rx_parse_term(st, &ht, &nx)) { if (has_acc) free(acc.outs); return 0; }
        if (!ht) break;
        if (!has_acc) { acc = nx; has_acc = 1; }
        else {
            rx_patch(&st->prog, &acc, nx.start);
            free(acc.outs);
            acc.outs = nx.outs;
            acc.nouts = nx.nouts;
            acc.cap = nx.cap;
        }
    }
    if (!has_acc) {
        RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
        size_t jidx = rx_emit(&st->prog, j);
        *out = rx_frag_one(jidx, jidx);
    } else *out = acc;
    return 1;
}

static int rx_parse_alt(RxParse *st, RxFrag *out) {
    RxFrag cur = {0, NULL, 0, 0};
    if (!rx_parse_concat(st, &cur)) return 0;
    while (st->pos < st->len && st->pat[st->pos] == '|') {
        st->pos++;
        RxFrag rhs = {0, NULL, 0, 0};
        if (!rx_parse_concat(st, &rhs)) { free(cur.outs); return 0; }
        RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT; sp.a = cur.start; sp.b = rhs.start;
        size_t sidx = rx_emit(&st->prog, sp);
        for (size_t i = 0; i < rhs.nouts; i++) rx_frag_push(&cur, rhs.outs[i]);
        free(rhs.outs);
        cur.start = sidx;
    }
    *out = cur;
    return 1;
}

static int rx_compile(const char *pat, size_t plen, RxProg *out) {
    RxParse st;
    st.pat = (const uint8_t *)pat;
    st.len = plen;
    st.pos = 0;
    memset(&st.prog, 0, sizeof(st.prog));
    RxFrag root = {0, NULL, 0, 0};
    if (!rx_parse_alt(&st, &root)) { free(st.prog.prog); return 0; }
    if (st.pos != st.len) { free(root.outs); free(st.prog.prog); return 0; }
    RxInst m; memset(&m, 0, sizeof(m)); m.op = RX_MATCH;
    size_t midx = rx_emit(&st.prog, m);
    rx_patch(&st.prog, &root, midx);
    free(root.outs);
    st.prog.start = root.start;
    *out = st.prog;
    return 1;
}

static void rx_add_state(const RxProg *rx, size_t *list, size_t *llen, size_t *seen, size_t gen,
                         size_t pc, size_t pos, size_t text_len) {
    if (seen[pc] == gen) return;
    seen[pc] = gen;
    const RxInst *ins = &rx->prog[pc];
    if (ins->op == RX_JMP) {
        rx_add_state(rx, list, llen, seen, gen, ins->a, pos, text_len);
    } else if (ins->op == RX_SPLIT) {
        rx_add_state(rx, list, llen, seen, gen, ins->a, pos, text_len);
        rx_add_state(rx, list, llen, seen, gen, ins->b, pos, text_len);
    } else if (ins->op == RX_BOL) {
        if (pos == 0) rx_add_state(rx, list, llen, seen, gen, pc + 1, pos, text_len);
    } else if (ins->op == RX_EOL) {
        if (pos == text_len) rx_add_state(rx, list, llen, seen, gen, pc + 1, pos, text_len);
    } else {
        list[(*llen)++] = pc;
    }
}

static int rx_match_at(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t start, size_t *best_end) {
    size_t n = rx->len;
    size_t *clist = (size_t *)malloc(n * sizeof(size_t));
    size_t *nlist = (size_t *)malloc(n * sizeof(size_t));
    size_t *seen = (size_t *)calloc(n, sizeof(size_t));
    size_t clen = 0, gen = 1;
    int matched = 0;

    rx_add_state(rx, clist, &clen, seen, gen, rx->start, start, tlen);
    for (size_t k = 0; k < clen; k++) {
        if (rx->prog[clist[k]].op == RX_MATCH) { matched = 1; *best_end = start; break; }
    }
    for (size_t i = start; i < tlen && clen > 0; i++) {
        uint8_t b = txt[i];
        size_t nlen = 0;
        gen++;
        for (size_t k = 0; k < clen; k++) {
            size_t pc = clist[k];
            const RxInst *ins = &rx->prog[pc];
            int ok = 0;
            if (ins->op == RX_BYTE) ok = (b == ins->ch);
            else if (ins->op == RX_ANY) ok = (b != '\n');
            else if (ins->op == RX_CLASS) ok = (rx_bm_has(ins->bm, b) ^ ins->negate);
            if (ok) rx_add_state(rx, nlist, &nlen, seen, gen, pc + 1, i + 1, tlen);
        }
        size_t *tmp = clist; clist = nlist; nlist = tmp; clen = nlen;
        for (size_t k = 0; k < clen; k++) {
            if (rx->prog[clist[k]].op == RX_MATCH) { matched = 1; *best_end = i + 1; break; }
        }
    }
    free(clist); free(nlist); free(seen);
    return matched;
}

static int rx_find_from(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t from, size_t *ms, size_t *me) {
    for (size_t s = from; s <= tlen; s++) {
        size_t e = 0;
        if (rx_match_at(rx, txt, tlen, s, &e)) { *ms = s; *me = e; return 1; }
    }
    return 0;
}

LumenVal lumen_regex_is_valid(LumenVal pv) {
    size_t n = 0; const char *p = rt_str_ptr(pv, &n);
    RxProg rx;
    if (!rx_compile(p, n, &rx)) return lumen_false();
    free(rx.prog);
    return lumen_true();
}

LumenVal lumen_regex_is_match(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_false();
    size_t s = 0, e = 0;
    int ok = rx_find_from(&rx, (const uint8_t *)t, tn, 0, &s, &e);
    free(rx.prog);
    return lumen_bool(ok);
}

LumenVal lumen_regex_find(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_nil();
    size_t s = 0, e = 0;
    int ok = rx_find_from(&rx, (const uint8_t *)t, tn, 0, &s, &e);
    free(rx.prog);
    return ok ? lumen_str_new_len(t + s, e - s) : lumen_nil();
}

static size_t rx_utf8_step(const char *t, size_t tn, size_t s) {
    if (s >= tn) return 0;
    uint8_t b = (uint8_t)t[s];
    size_t adv = 1;
    if ((b & 0xE0) == 0xC0) adv = 2;
    else if ((b & 0xF0) == 0xE0) adv = 3;
    else if ((b & 0xF8) == 0xF0) adv = 4;
    if (s + adv > tn) adv = tn - s;
    return adv;
}

LumenVal lumen_regex_find_all(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    LumenVal lst = lumen_list_new(0);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lst;
    size_t pos = 0;
    while (pos <= tn) {
        size_t s = 0, e = 0;
        if (!rx_find_from(&rx, (const uint8_t *)t, tn, pos, &s, &e)) break;
        lumen_list_push(lst, lumen_str_new_len(t + s, e - s));
        if (e > s) pos = e;
        else if (s < tn) pos = s + rx_utf8_step(t, tn, s);
        else break;
    }
    free(rx.prog);
    return lst;
}

LumenVal lumen_regex_replace(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_str_new_len(t, tn);
    size_t s = 0, e = 0;
    if (!rx_find_from(&rx, (const uint8_t *)t, tn, 0, &s, &e)) {
        free(rx.prog);
        return lumen_str_new_len(t, tn);
    }
    free(rx.prog);
    char *buf = (char *)malloc(tn + rn + 1);
    if (s) memcpy(buf, t, s);
    if (rn) memcpy(buf + s, r, rn);
    if (tn > e) memcpy(buf + s + rn, t + e, tn - e);
    LumenVal out = lumen_str_new_len(buf, s + rn + (tn - e));
    free(buf);
    return out;
}

LumenVal lumen_regex_replace_all(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_str_new_len(t, tn);
    size_t cap = tn + rn * 2 + 64, len = 0;
    char *buf = (char *)malloc(cap);
    size_t last_emit = 0, pos = 0;
    while (pos <= tn) {
        size_t s = 0, e = 0;
        if (!rx_find_from(&rx, (const uint8_t *)t, tn, pos, &s, &e)) break;
        size_t prefix = s - last_emit;
        size_t need = len + prefix + rn + 2;
        if (need > cap) { while (cap < need) cap *= 2; buf = (char *)realloc(buf, cap); }
        if (prefix) { memcpy(buf + len, t + last_emit, prefix); len += prefix; }
        if (rn) { memcpy(buf + len, r, rn); len += rn; }
        last_emit = e;
        if (e > s) pos = e;
        else if (s < tn) {
            size_t adv = rx_utf8_step(t, tn, s);
            if (len + adv > cap) { while (cap < len + adv) cap *= 2; buf = (char *)realloc(buf, cap); }
            memcpy(buf + len, t + s, adv);
            len += adv;
            last_emit = s + adv;
            pos = s + adv;
        } else break;
    }
    if (last_emit < tn) {
        size_t tail = tn - last_emit;
        if (len + tail > cap) { cap = len + tail + 1; buf = (char *)realloc(buf, cap); }
        memcpy(buf + len, t + last_emit, tail);
        len += tail;
    }
    free(rx.prog);
    LumenVal out = lumen_str_new_len(buf, len);
    free(buf);
    return out;
}

LumenVal lumen_regex_split(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    LumenVal lst = lumen_list_new(0);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) { lumen_list_push(lst, lumen_str_new_len(t, tn)); return lst; }
    size_t last = 0, pos = 0;
    while (pos <= tn) {
        size_t s = 0, e = 0;
        if (!rx_find_from(&rx, (const uint8_t *)t, tn, pos, &s, &e)) break;
        if (e == s && s == last && s < tn) { pos = s + rx_utf8_step(t, tn, s); continue; }
        lumen_list_push(lst, lumen_str_new_len(t + last, s - last));
        last = e;
        if (e > s) pos = e;
        else if (s < tn) pos = s + rx_utf8_step(t, tn, s);
        else break;
    }
    lumen_list_push(lst, lumen_str_new_len(t + last, tn - last));
    free(rx.prog);
    return lst;
}

/* ---- proc.* ------------------------------------------------------------- */

static LumenVal rt_proc_map(int64_t status, const char *so, size_t sol, const char *se, size_t sel) {
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("status"), lumen_from_int(status));
    lumen_map_set(m, lumen_str_new("stdout"), lumen_str_new_len(so ? so : "", sol));
    lumen_map_set(m, lumen_str_new("stderr"), lumen_str_new_len(se ? se : "", sel));
    lumen_map_set(m, lumen_str_new("ok"), lumen_bool(status == 0));
    return m;
}

#ifdef _WIN32
typedef struct {
    HANDLE h;
    char *buf;
    size_t len;
} RtPipeRead;

static DWORD WINAPI rt_pipe_reader(LPVOID p) {
    RtPipeRead *rp = (RtPipeRead *)p;
    size_t cap = 256, len = 0;
    char *buf = (char *)malloc(cap);
    char tmp[4096];
    DWORD got = 0;
    while (ReadFile(rp->h, tmp, sizeof(tmp), &got, NULL) && got > 0) {
        if (len + got + 1 > cap) { while (cap < len + got + 1) cap *= 2; buf = (char *)realloc(buf, cap); }
        memcpy(buf + len, tmp, got);
        len += got;
    }
    buf[len] = '\0';
    rp->buf = buf;
    rp->len = len;
    return 0;
}

static void rt_win_quote_arg(const char *s, size_t slen, char **out, size_t *len, size_t *cap) {
    int need_q = (slen == 0);
    for (size_t i = 0; i < slen && !need_q; i++) {
        if (s[i] == ' ' || s[i] == '\t' || s[i] == '"') need_q = 1;
    }
    size_t worst = *len + slen * 2 + 8;
    if (worst > *cap) { while (*cap < worst) *cap *= 2; *out = (char *)realloc(*out, *cap); }
    if (!need_q) {
        memcpy(*out + *len, s, slen);
        *len += slen;
        return;
    }
    (*out)[(*len)++] = '"';
    size_t bs = 0;
    for (size_t i = 0; i < slen; i++) {
        if (s[i] == '\\') bs++;
        else if (s[i] == '"') {
            for (size_t k = 0; k < bs * 2 + 1; k++) (*out)[(*len)++] = '\\';
            (*out)[(*len)++] = '"';
            bs = 0;
        } else {
            for (size_t k = 0; k < bs; k++) (*out)[(*len)++] = '\\';
            bs = 0;
            (*out)[(*len)++] = s[i];
        }
    }
    for (size_t k = 0; k < bs * 2; k++) (*out)[(*len)++] = '\\';
    (*out)[(*len)++] = '"';
}

static void rt_win_spawn(const char *cmdline, int64_t *out_status, char **so, size_t *sol, char **se, size_t *sel) {
    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE outRd = NULL, outWr = NULL, errRd = NULL, errWr = NULL;
    if (!CreatePipe(&outRd, &outWr, &sa, 0) || !CreatePipe(&errRd, &errWr, &sa, 0)) {
        if (outRd) CloseHandle(outRd);
        if (outWr) CloseHandle(outWr);
        if (errRd) CloseHandle(errRd);
        if (errWr) CloseHandle(errWr);
        *out_status = -1;
        *so = (char *)calloc(1, 1); *sol = 0;
        *se = strdup("CreatePipe failed"); *sel = strlen(*se);
        return;
    }
    SetHandleInformation(outRd, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(errRd, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof(si));
    memset(&pi, 0, sizeof(pi));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = outWr;
    si.hStdError = errWr;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);

    char *mut_cmd = strdup(cmdline);
    BOOL ok = CreateProcessA(NULL, mut_cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    free(mut_cmd);
    CloseHandle(outWr);
    CloseHandle(errWr);
    if (!ok) {
        CloseHandle(outRd);
        CloseHandle(errRd);
        *out_status = -1;
        *so = (char *)calloc(1, 1); *sol = 0;
        *se = strdup("process spawn failed"); *sel = strlen(*se);
        return;
    }

    RtPipeRead r_out = {outRd, NULL, 0};
    RtPipeRead r_err = {errRd, NULL, 0};
    HANDLE th_err = CreateThread(NULL, 0, rt_pipe_reader, &r_err, 0, NULL);
    rt_pipe_reader(&r_out);
    if (th_err) { WaitForSingleObject(th_err, INFINITE); CloseHandle(th_err); }
    CloseHandle(outRd);
    CloseHandle(errRd);

    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = (DWORD)-1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);

    *out_status = (int64_t)(int32_t)code;
    *so = r_out.buf; *sol = r_out.len;
    *se = r_err.buf; *sel = r_err.len;
}
#endif

LumenVal lumen_proc_run(LumenVal cmdv, LumenVal argsv) {
    if (!lumen_is_ptr(argsv) || ((LumenObj *)unbox_ptr(argsv))->kind != OBJ_LIST) {
        lumen_die("proc.run: second argument must be list<str>");
    }
    LumenList *args = (LumenList *)unbox_ptr(argsv);
    size_t cn = 0;
    const char *cmd = rt_str_ptr(cmdv, &cn);
#ifdef _WIN32
    size_t cap = cn + 128, len = 0;
    char *cmdline = (char *)malloc(cap);
    rt_win_quote_arg(cmd, cn, &cmdline, &len, &cap);
    for (size_t i = 0; i < args->len; i++) {
        if (len + 2 > cap) { cap *= 2; cmdline = (char *)realloc(cmdline, cap); }
        cmdline[len++] = ' ';
        size_t an = 0;
        const char *ap = rt_str_ptr(args->items[i], &an);
        rt_win_quote_arg(ap, an, &cmdline, &len, &cap);
    }
    cmdline[len] = '\0';
    int64_t st = -1;
    char *so = NULL, *se = NULL;
    size_t sol = 0, sel = 0;
    rt_win_spawn(cmdline, &st, &so, &sol, &se, &sel);
    free(cmdline);
    LumenVal m = rt_proc_map(st, so, sol, se, sel);
    free(so); free(se);
    return m;
#else
    int op[2], ep[2];
    if (pipe(op) != 0 || pipe(ep) != 0) return rt_proc_map(-1, "", 0, "pipe failed", 11);
    pid_t pid = fork();
    if (pid == 0) {
        dup2(op[1], STDOUT_FILENO);
        dup2(ep[1], STDERR_FILENO);
        close(op[0]); close(op[1]); close(ep[0]); close(ep[1]);
        char **argv = (char **)calloc(args->len + 2, sizeof(char *));
        argv[0] = (char *)cmd;
        for (size_t i = 0; i < args->len; i++) argv[i + 1] = (char *)lumen_cstr(args->items[i]);
        execvp(cmd, argv);
        _exit(127);
    }
    close(op[1]); close(ep[1]);
    size_t ocap=256, olen=0, ecap=256, elen=0;
    char *ob = (char *)malloc(ocap), *eb = (char *)malloc(ecap), tmp[4096];
    struct pollfd fds[2];
    fds[0].fd = op[0]; fds[0].events = POLLIN;
    fds[1].fd = ep[0]; fds[1].events = POLLIN;
    int open_cnt = 2;
    while (open_cnt > 0) {
        if (poll(fds, 2, -1) < 0) break;
        for (int k = 0; k < 2; k++) {
            if (fds[k].fd >= 0 && (fds[k].revents & (POLLIN | POLLHUP | POLLERR))) {
                ssize_t r = read(fds[k].fd, tmp, sizeof(tmp));
                if (r > 0) {
                    if (k == 0) {
                        if (olen + r + 1 > ocap) { while (ocap < olen + r + 1) ocap *= 2; ob = (char *)realloc(ob, ocap); }
                        memcpy(ob + olen, tmp, (size_t)r); olen += (size_t)r;
                    } else {
                        if (elen + r + 1 > ecap) { while (ecap < elen + r + 1) ecap *= 2; eb = (char *)realloc(eb, ecap); }
                        memcpy(eb + elen, tmp, (size_t)r); elen += (size_t)r;
                    }
                } else {
                    close(fds[k].fd);
                    fds[k].fd = -1;
                    open_cnt--;
                }
            }
        }
    }
    int wst = 0; waitpid(pid, &wst, 0);
    int64_t code = WIFEXITED(wst) ? WEXITSTATUS(wst) : -1;
    LumenVal m = rt_proc_map(code, ob, olen, eb, elen);
    free(ob); free(eb);
    return m;
#endif
}

LumenVal lumen_proc_shell(LumenVal cmdv) {
    size_t cn = 0;
    const char *cmd = rt_str_ptr(cmdv, &cn);
#ifdef _WIN32
    size_t total = cn + 16;
    char *cmdline = (char *)malloc(total);
    snprintf(cmdline, total, "cmd.exe /C %s", cmd);
    int64_t st = -1;
    char *so = NULL, *se = NULL;
    size_t sol = 0, sel = 0;
    rt_win_spawn(cmdline, &st, &so, &sol, &se, &sel);
    free(cmdline);
    LumenVal m = rt_proc_map(st, so, sol, se, sel);
    free(so); free(se);
    return m;
#else
    LumenVal lst = lumen_list_new(2);
    lumen_list_push(lst, lumen_str_new("-c"));
    lumen_list_push(lst, cmdv);
    return lumen_proc_run(lumen_str_new("/bin/sh"), lst);
#endif
}

LumenVal lumen_proc_output(LumenVal cmdv, LumenVal argsv) {
    LumenVal m = lumen_proc_run(cmdv, argsv);
    LumenVal st = lumen_map_get(m, lumen_str_new("status"));
    if (is_int(st) && lumen_to_int(st) == 0) return lumen_map_get(m, lumen_str_new("stdout"));
    return lumen_nil();
}

LumenVal lumen_proc_which(LumenVal nv) {
    size_t nn = 0;
    const char *name = rt_str_ptr(nv, &nn);
    if (nn == 0) return lumen_nil();
    for (size_t i = 0; i < nn; i++) {
        if (name[i] == '/' || name[i] == '\\') {
            struct stat st;
            if (stat(name, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG) return lumen_path_normalize(nv);
            return lumen_nil();
        }
    }
    const char *path = getenv("PATH");
    if (!path) return lumen_nil();
    char *pcopy = strdup(path);
#ifdef _WIN32
    const char *sep = ";";
    const char *exts[4] = {"", ".exe", ".cmd", ".bat"};
    int nexts = 4;
#else
    const char *sep = ":";
    const char *exts[1] = {""};
    int nexts = 1;
#endif
    char *ctx_tok = NULL;
#ifdef _WIN32
    char *dir = strtok(pcopy, sep);
#else
    char *dir = strtok_r(pcopy, sep, &ctx_tok);
#endif
    (void)ctx_tok;
    while (dir) {
        size_t dl = strlen(dir);
        for (int ei = 0; ei < nexts; ei++) {
            size_t el = strlen(exts[ei]);
            char *cand = (char *)malloc(dl + nn + el + 4);
            snprintf(cand, dl + nn + el + 4, "%s/%s%s", dir, name, exts[ei]);
            struct stat st;
            if (stat(cand, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG) {
                size_t on = 0;
                char *norm = rt_path_normalize_cstr(cand, strlen(cand), &on);
                LumenVal out = lumen_str_new_len(norm, on);
                free(norm); free(cand); free(pcopy);
                return out;
            }
            free(cand);
        }
#ifdef _WIN32
        dir = strtok(NULL, sep);
#else
        dir = strtok_r(NULL, sep, &ctx_tok);
#endif
    }
    free(pcopy);
    return lumen_nil();
}

/* ---- http.* ------------------------------------------------------------- */

LumenVal lumen_http_url_encode(LumenVal sv) {
    static const char HEX[] = "0123456789ABCDEF";
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    char *out = (char *)malloc(n * 3 + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i++) {
        uint8_t c = (uint8_t)s[i];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') ||
            c == '-' || c == '_' || c == '.' || c == '~') {
            out[j++] = (char)c;
        } else {
            out[j++] = '%';
            out[j++] = HEX[(c >> 4) & 0xF];
            out[j++] = HEX[c & 0xF];
        }
    }
    out[j] = '\0';
    LumenVal v = lumen_str_new_len(out, j);
    free(out);
    return v;
}

LumenVal lumen_http_url_decode(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    char *out = (char *)malloc(n + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i++) {
        if (s[i] == '%' && i + 2 < n) {
            int hi = rt_hex_nibble(s[i + 1]);
            int lo = rt_hex_nibble(s[i + 2]);
            if (hi >= 0 && lo >= 0) {
                out[j++] = (char)((hi << 4) | lo);
                i += 2;
                continue;
            }
        } else if (s[i] == '+') {
            out[j++] = ' ';
            continue;
        }
        out[j++] = s[i];
    }
    out[j] = '\0';
    LumenVal v = lumen_str_new_len(out, j);
    free(out);
    return v;
}

#ifdef _WIN32
typedef void *LumenHInternet;
typedef struct {
    DWORD dwStructSize;
    wchar_t *lpszScheme; DWORD dwSchemeLength;
    int nScheme;
    wchar_t *lpszHostName; DWORD dwHostNameLength;
    WORD nPort;
    wchar_t *lpszUserName; DWORD dwUserNameLength;
    wchar_t *lpszPassword; DWORD dwPasswordLength;
    wchar_t *lpszUrlPath; DWORD dwUrlPathLength;
    wchar_t *lpszExtraInfo; DWORD dwExtraInfoLength;
} RtUrlComponents;

static wchar_t *rt_to_wide(const char *s, size_t len, size_t *wlen) {
    if (!s || len == 0) {
        wchar_t *w = (wchar_t *)calloc(1, sizeof(wchar_t));
        if (wlen) *wlen = 0;
        return w;
    }
    int need = MultiByteToWideChar(CP_UTF8, 0, s, (int)len, NULL, 0);
    if (need <= 0) need = (int)len;
    wchar_t *w = (wchar_t *)calloc((size_t)need + 1, sizeof(wchar_t));
    int got = MultiByteToWideChar(CP_UTF8, 0, s, (int)len, w, need);
    w[got > 0 ? got : 0] = 0;
    if (wlen) *wlen = (size_t)(got > 0 ? got : 0);
    return w;
}

static LumenVal rt_winhttp_request(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len) {
    HMODULE hm = LoadLibraryA("winhttp.dll");
    if (!hm) return lumen_nil();
    typedef LumenHInternet (WINAPI *F_Open)(const wchar_t*, DWORD, const wchar_t*, const wchar_t*, DWORD);
    typedef LumenHInternet (WINAPI *F_Connect)(LumenHInternet, const wchar_t*, WORD, DWORD);
    typedef LumenHInternet (WINAPI *F_OpenReq)(LumenHInternet, const wchar_t*, const wchar_t*, const wchar_t*, const wchar_t*, const wchar_t**, DWORD);
    typedef BOOL (WINAPI *F_SetOpt)(LumenHInternet, DWORD, void*, DWORD);
    typedef BOOL (WINAPI *F_Send)(LumenHInternet, const wchar_t*, DWORD, void*, DWORD, DWORD, DWORD_PTR);
    typedef BOOL (WINAPI *F_Recv)(LumenHInternet, void*);
    typedef BOOL (WINAPI *F_QryHdr)(LumenHInternet, DWORD, const wchar_t*, void*, DWORD*, DWORD*);
    typedef BOOL (WINAPI *F_QryAvail)(LumenHInternet, DWORD*);
    typedef BOOL (WINAPI *F_Read)(LumenHInternet, void*, DWORD, DWORD*);
    typedef BOOL (WINAPI *F_Close)(LumenHInternet);
    typedef BOOL (WINAPI *F_Crack)(const wchar_t*, DWORD, DWORD, RtUrlComponents*);

    F_Open pOpen = (F_Open)(void *)GetProcAddress(hm, "WinHttpOpen");
    F_Connect pConnect = (F_Connect)(void *)GetProcAddress(hm, "WinHttpConnect");
    F_OpenReq pOpenReq = (F_OpenReq)(void *)GetProcAddress(hm, "WinHttpOpenRequest");
    F_SetOpt pSetOpt = (F_SetOpt)(void *)GetProcAddress(hm, "WinHttpSetOption");
    F_Send pSend = (F_Send)(void *)GetProcAddress(hm, "WinHttpSendRequest");
    F_Recv pRecv = (F_Recv)(void *)GetProcAddress(hm, "WinHttpReceiveResponse");
    F_QryHdr pQryHdr = (F_QryHdr)(void *)GetProcAddress(hm, "WinHttpQueryHeaders");
    F_QryAvail pQryAvail = (F_QryAvail)(void *)GetProcAddress(hm, "WinHttpQueryDataAvailable");
    F_Read pRead = (F_Read)(void *)GetProcAddress(hm, "WinHttpReadData");
    F_Close pClose = (F_Close)(void *)GetProcAddress(hm, "WinHttpCloseHandle");
    F_Crack pCrack = (F_Crack)(void *)GetProcAddress(hm, "WinHttpCrackUrl");
    if (!pOpen || !pConnect || !pOpenReq || !pSetOpt || !pSend || !pRecv || !pQryHdr || !pQryAvail || !pRead || !pClose || !pCrack) {
        return lumen_nil();
    }

    size_t ulen = strlen(url), mlen = strlen(method);
    wchar_t *wurl = rt_to_wide(url, ulen, NULL);
    wchar_t *wmethod = rt_to_wide(method, mlen, NULL);
    wchar_t host[256] = {0}, path[4096] = {0};
    RtUrlComponents uc;
    memset(&uc, 0, sizeof(uc));
    uc.dwStructSize = sizeof(uc);
    uc.lpszHostName = host; uc.dwHostNameLength = 255;
    uc.lpszUrlPath = path; uc.dwUrlPathLength = 4095;
    if (!pCrack(wurl, 0, 0, &uc)) { free(wurl); free(wmethod); return lumen_nil(); }

    const wchar_t wagent[] = { 'l','u','m','e','n', 0 };
    LumenHInternet ses = pOpen(wagent, 4, NULL, NULL, 0);
    if (!ses) { free(wurl); free(wmethod); return lumen_nil(); }
    LumenHInternet con = pConnect(ses, host, uc.nPort, 0);
    if (!con) { pClose(ses); free(wurl); free(wmethod); return lumen_nil(); }
    DWORD sec = (uc.nScheme == 2) ? 0x00800000U : 0;
    LumenHInternet req = pOpenReq(con, wmethod, path, NULL, NULL, NULL, sec);
    free(wurl); free(wmethod);
    if (!req) { pClose(con); pClose(ses); return lumen_nil(); }

    DWORD tmo = 30000U;
    pSetOpt(req, 2, &tmo, sizeof(tmo));
    pSetOpt(req, 5, &tmo, sizeof(tmo));
    pSetOpt(req, 6, &tmo, sizeof(tmo));
    DWORD redir = 1U;
    pSetOpt(req, 88, &redir, sizeof(redir));

    /* Format headers if map provided */
    size_t hcap = 64, hlen_str = 0;
    char *hdrs = (char *)calloc(1, hcap);
    if (lumen_is_ptr(headers_val) && ((LumenObj *)unbox_ptr(headers_val))->kind == OBJ_MAP) {
        LumenMap *mp = (LumenMap *)unbox_ptr(headers_val);
        size_t cur = 0;
        const LumenMapEntry *ent;
        while ((ent = map_next_entry(mp, &cur)) != NULL) {
            size_t kn = 0, vn = 0;
            const char *ks = rt_str_ptr(ent->key, &kn);
            const char *vs = rt_str_ptr(ent->val, &vn);
            size_t need = hlen_str + kn + vn + 8;
            if (need > hcap) { while (hcap < need) hcap *= 2; hdrs = (char *)realloc(hdrs, hcap); }
            if (kn) memcpy(hdrs + hlen_str, ks, kn); hlen_str += kn;
            hdrs[hlen_str++] = ':'; hdrs[hlen_str++] = ' ';
            if (vn) memcpy(hdrs + hlen_str, vs, vn); hlen_str += vn;
            hdrs[hlen_str++] = '\r'; hdrs[hlen_str++] = '\n';
        }
    }
    size_t whlen = 0;
    wchar_t *whdrs = hlen_str ? rt_to_wide(hdrs, hlen_str, &whlen) : NULL;
    free(hdrs);

    BOOL ok = pSend(req, whdrs, (DWORD)whlen, (void *)body, (DWORD)body_len, (DWORD)body_len, 0) && pRecv(req, NULL);
    free(whdrs);
    if (!ok) { pClose(req); pClose(con); pClose(ses); return lumen_nil(); }

    DWORD status = 0, slen = sizeof(status);
    if (!pQryHdr(req, 19U | 0x20000000U, NULL, &status, &slen, NULL)) {
        pClose(req); pClose(con); pClose(ses);
        return lumen_nil();
    }

    LumenVal resp_hdrs = lumen_map_new();
    DWORD rhl = 0;
    pQryHdr(req, 22U, NULL, NULL, &rhl, NULL);
    if (rhl > 2) {
        wchar_t *rhw = (wchar_t *)calloc((size_t)(rhl / 2) + 2, sizeof(wchar_t));
        if (pQryHdr(req, 22U, NULL, rhw, &rhl, NULL)) {
            int utf8l = WideCharToMultiByte(CP_UTF8, 0, rhw, (int)(rhl / 2), NULL, 0, NULL, NULL);
            if (utf8l > 0) {
                char *u8 = (char *)malloc((size_t)utf8l + 1);
                WideCharToMultiByte(CP_UTF8, 0, rhw, (int)(rhl / 2), u8, utf8l, NULL, NULL);
                u8[utf8l] = '\0';
                char *line = strtok(u8, "\r\n");
                int first = 1;
                while (line) {
                    if (!first) {
                        char *col = strchr(line, ':');
                        if (col) {
                            *col = '\0';
                            char *val = col + 1;
                            while (*val == ' ' || *val == '\t') val++;
                            for (char *q = line; *q; q++) if (*q >= 'A' && *q <= 'Z') *q = (char)(*q - 'A' + 'a');
                            lumen_map_set(resp_hdrs, lumen_str_new(line), lumen_str_new(val));
                        }
                    }
                    first = 0;
                    line = strtok(NULL, "\r\n");
                }
                free(u8);
            }
        }
        free(rhw);
    }

    size_t dcap = 4096, dlen = 0;
    char *dbuf = (char *)malloc(dcap);
    for (;;) {
        DWORD avail = 0;
        if (!pQryAvail(req, &avail)) { free(dbuf); pClose(req); pClose(con); pClose(ses); return lumen_nil(); }
        if (avail == 0) break;
        if (dlen + avail + 1 > (8U * 1024U * 1024U)) { free(dbuf); pClose(req); pClose(con); pClose(ses); return lumen_nil(); }
        if (dlen + avail + 1 > dcap) { while (dcap < dlen + avail + 1) dcap *= 2; dbuf = (char *)realloc(dbuf, dcap); }
        DWORD got = 0;
        if (!pRead(req, dbuf + dlen, avail, &got) || got == 0) { free(dbuf); pClose(req); pClose(con); pClose(ses); return lumen_nil(); }
        dlen += got;
    }
    pClose(req); pClose(con); pClose(ses);

    LumenVal res = lumen_map_new();
    lumen_map_set(res, lumen_str_new("status"), lumen_from_int((int64_t)status));
    lumen_map_set(res, lumen_str_new("body"), lumen_str_new_len(dbuf, dlen));
    lumen_map_set(res, lumen_str_new("headers"), resp_hdrs);
    lumen_map_set(res, lumen_str_new("ok"), lumen_bool(status >= 200 && status < 300));
    free(dbuf);
    return res;
}
#endif

LumenVal lumen_http_request(LumenVal mv, LumenVal uv, LumenVal hv, LumenVal bv) {
#ifdef _WIN32
    size_t bn = 0;
    const char *method = lumen_cstr(mv);
    const char *url = lumen_cstr(uv);
    const char *body = rt_str_ptr(bv, &bn);
    return rt_winhttp_request(method, url, hv, body, bn);
#else
    (void)mv; (void)uv; (void)hv; (void)bv;
    return lumen_nil();
#endif
}

LumenVal lumen_http_get(LumenVal uv) {
    return lumen_http_request(lumen_str_new("GET"), uv, lumen_nil(), lumen_str_new(""));
}

LumenVal lumen_http_post(LumenVal uv, LumenVal bv, LumenVal ctv) {
    size_t ctn = 0;
    rt_str_ptr(ctv, &ctn);
    LumenVal hm = lumen_nil();
    if (ctn > 0) {
        hm = lumen_map_new();
        lumen_map_set(hm, lumen_str_new("Content-Type"), ctv);
    }
    return lumen_http_request(lumen_str_new("POST"), uv, hm, bv);
}

/* ---- Wave D: tensor.* aligned f32 tensor engine ------------------------- */

typedef struct {
    size_t rows;
    size_t cols;
    float *data;
} LumenTensor;

static LumenTensor *rt_alloc_tensor(size_t rows, size_t cols) {
    LumenTensor *t = (LumenTensor *)malloc(sizeof(LumenTensor));
    if (!t) lumen_die("tensor: out of memory");
    size_t n = rows * cols;
    size_t bytes = (n ? n : 1) * sizeof(float);
#ifdef _WIN32
    t->data = (float *)_aligned_malloc(bytes, 32);
#else
    size_t ab = (bytes + 31U) & ~(size_t)31U;
    t->data = (float *)aligned_alloc(32, ab);
#endif
    if (!t->data) lumen_die("tensor: aligned alloc failed");
    t->rows = rows;
    t->cols = cols;
    return t;
}

static LumenTensor *rt_req_tensor(LumenVal tv, const char *who) {
    LumenTensor *t = (LumenTensor *)(uintptr_t)lumen_mem_addr(tv, who);
    if (!t) lumen_die(who);
    return t;
}

LumenVal lumen_tensor_zeros(LumenVal rv, LumenVal cv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    memset(t->data, 0, t->rows * t->cols * sizeof(float));
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_ones(LumenVal rv, LumenVal cv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    size_t n = t->rows * t->cols;
    for (size_t i = 0; i < n; i++) t->data[i] = 1.0f;
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_full(LumenVal rv, LumenVal cv, LumenVal vv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    float f = (float)lumen_export_f64(vv);
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    size_t n = t->rows * t->cols;
    for (size_t i = 0; i < n; i++) t->data[i] = f;
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_from_list(LumenVal rv, LumenVal cv, LumenVal lv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("tensor.from_list: expected list");
    LumenList *lst = (LumenList *)unbox_ptr(lv);
    size_t n = (size_t)r * (size_t)c;
    if (lst->len != n) lumen_die("tensor.from_list: element count mismatch");
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    for (size_t i = 0; i < n; i++) t->data[i] = (float)lumen_export_f64(lst->items[i]);
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_to_list(LumenVal tv) {
    LumenTensor *t = rt_req_tensor(tv, "tensor.to_list");
    size_t n = t->rows * t->cols;
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_double((double)t->data[i]));
    return lst;
}

LumenVal lumen_tensor_free(LumenVal tv) {
    uint64_t addr = (uint64_t)lumen_to_int(tv);
    if (addr) {
        LumenTensor *t = (LumenTensor *)(uintptr_t)addr;
#ifdef _WIN32
        _aligned_free(t->data);
#else
        free(t->data);
#endif
        free(t);
    }
    return lumen_nil();
}

LumenVal lumen_tensor_rows(LumenVal tv) { return lumen_from_int((int64_t)rt_req_tensor(tv, "tensor.rows")->rows); }
LumenVal lumen_tensor_cols(LumenVal tv) { return lumen_from_int((int64_t)rt_req_tensor(tv, "tensor.cols")->cols); }
LumenVal lumen_tensor_numel(LumenVal tv) {
    LumenTensor *t = rt_req_tensor(tv, "tensor.numel");
    return lumen_from_int((int64_t)(t->rows * t->cols));
}
LumenVal lumen_tensor_data_ptr(LumenVal tv) {
    LumenTensor *t = rt_req_tensor(tv, "tensor.data_ptr");
    return lumen_from_int((int64_t)(uintptr_t)t->data);
}

LumenVal lumen_tensor_get(LumenVal tv, LumenVal rv, LumenVal cv) {
    LumenTensor *t = rt_req_tensor(tv, "tensor.get");
    int64_t r = lumen_to_int(rv), c = lumen_to_int(cv);
    if (r < 0 || c < 0 || (size_t)r >= t->rows || (size_t)c >= t->cols) lumen_die("tensor.get: index out of bounds");
    return lumen_from_double((double)t->data[(size_t)r * t->cols + (size_t)c]);
}

LumenVal lumen_tensor_set(LumenVal tv, LumenVal rv, LumenVal cv, LumenVal vv) {
    LumenTensor *t = rt_req_tensor(tv, "tensor.set");
    int64_t r = lumen_to_int(rv), c = lumen_to_int(cv);
    if (r < 0 || c < 0 || (size_t)r >= t->rows || (size_t)c >= t->cols) lumen_die("tensor.set: index out of bounds");
    t->data[(size_t)r * t->cols + (size_t)c] = (float)lumen_export_f64(vv);
    return lumen_nil();
}

LumenVal lumen_tensor_add(LumenVal av, LumenVal bv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.add"), *b = rt_req_tensor(bv, "tensor.add");
    if (a->rows != b->rows || a->cols != b->cols) lumen_die("tensor.add: shape mismatch");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = a->data[i] + b->data[i];
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_sub(LumenVal av, LumenVal bv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.sub"), *b = rt_req_tensor(bv, "tensor.sub");
    if (a->rows != b->rows || a->cols != b->cols) lumen_die("tensor.sub: shape mismatch");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = a->data[i] - b->data[i];
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_mul(LumenVal av, LumenVal bv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.mul"), *b = rt_req_tensor(bv, "tensor.mul");
    if (a->rows != b->rows || a->cols != b->cols) lumen_die("tensor.mul: shape mismatch");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = a->data[i] * b->data[i];
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_scale(LumenVal av, LumenVal sv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.scale");
    float s = (float)lumen_export_f64(sv);
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = a->data[i] * s;
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_matmul(LumenVal av, LumenVal bv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.matmul"), *b = rt_req_tensor(bv, "tensor.matmul");
    if (a->cols != b->rows) lumen_die("tensor.matmul: shape mismatch");
    size_t m = a->rows, k = a->cols, n = b->cols;
    LumenTensor *c = rt_alloc_tensor(m, n);
    memset(c->data, 0, m * n * sizeof(float));
    for (size_t i = 0; i < m; i++) {
        float *ci = c->data + i * n;
        const float *ai = a->data + i * k;
        for (size_t p = 0; p < k; p++) {
            float aip = ai[p];
            const float *bp = b->data + p * n;
            size_t j = 0;
#if defined(__AVX2__) && defined(__FMA__)
            __m256 va = _mm256_set1_ps(aip);
            for (; j + 8 <= n; j += 8) {
                __m256 vc = _mm256_loadu_ps(ci + j);
                __m256 vb = _mm256_loadu_ps(bp + j);
                _mm256_storeu_ps(ci + j, _mm256_fmadd_ps(va, vb, vc));
            }
#endif
            for (; j < n; j++) ci[j] += aip * bp[j];
        }
    }
    return lumen_from_int((int64_t)(uintptr_t)c);
}

LumenVal lumen_tensor_transpose(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.transpose");
    LumenTensor *o = rt_alloc_tensor(a->cols, a->rows);
    for (size_t i = 0; i < a->rows; i++) {
        for (size_t j = 0; j < a->cols; j++) o->data[j * a->rows + i] = a->data[i * a->cols + j];
    }
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_relu(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.relu");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = (a->data[i] > 0.0f) ? a->data[i] : 0.0f;
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_sigmoid(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.sigmoid");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    size_t n = a->rows * a->cols;
    for (size_t i = 0; i < n; i++) o->data[i] = 1.0f / (1.0f + expf(-a->data[i]));
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_softmax(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.softmax");
    LumenTensor *o = rt_alloc_tensor(a->rows, a->cols);
    for (size_t r = 0; r < a->rows; r++) {
        const float *row = a->data + r * a->cols;
        float *orow = o->data + r * a->cols;
        float mx = a->cols > 0 ? row[0] : 0.0f;
        for (size_t j = 1; j < a->cols; j++) if (row[j] > mx) mx = row[j];
        float sum = 0.0f;
        for (size_t j = 0; j < a->cols; j++) { orow[j] = expf(row[j] - mx); sum += orow[j]; }
        if (sum != 0.0f) for (size_t j = 0; j < a->cols; j++) orow[j] /= sum;
    }
    return lumen_from_int((int64_t)(uintptr_t)o);
}

LumenVal lumen_tensor_sum(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.sum");
    size_t n = a->rows * a->cols;
    double s = 0.0;
    for (size_t i = 0; i < n; i++) s += (double)a->data[i];
    return lumen_from_double(s);
}

LumenVal lumen_tensor_mean(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.mean");
    size_t n = a->rows * a->cols;
    if (n == 0) return lumen_from_double(0.0);
    double s = 0.0;
    for (size_t i = 0; i < n; i++) s += (double)a->data[i];
    return lumen_from_double(s / (double)n);
}

LumenVal lumen_tensor_dot(LumenVal av, LumenVal bv) {
    LumenTensor *a = rt_req_tensor(av, "tensor.dot"), *b = rt_req_tensor(bv, "tensor.dot");
    size_t n = a->rows * a->cols;
    if (n != b->rows * b->cols) lumen_die("tensor.dot: length mismatch");
    double s = 0.0;
    for (size_t i = 0; i < n; i++) s += (double)a->data[i] * (double)b->data[i];
    return lumen_from_double(s);
}

LumenVal lumen_tensor_argmax(LumenVal av) {
    LumenTensor *a = rt_req_tensor(av, "tensor.argmax");
    size_t n = a->rows * a->cols;
    if (n == 0) return lumen_from_int(0);
    size_t bi = 0; float bv = a->data[0];
    for (size_t i = 1; i < n; i++) if (a->data[i] > bv) { bv = a->data[i]; bi = i; }
    return lumen_from_int((int64_t)bi);
}

// ---- Wave E: Dynamic DLL loading & raw C function invocation --------------
static LUMEN_TLS char lumen_dl_err_buf[256] = {0};

LumenVal lumen_cffi_dlopen(LumenVal path_v) {
    const char *p = as_str(path_v)->data;
    if (!p || !*p) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "dlopen: empty path");
        return lumen_from_int(0);
    }
#ifdef _WIN32
    HMODULE h = LoadLibraryA(p);
    if (!h) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf),
                 "LoadLibraryA('%s') failed (err %lu)", p, (unsigned long)GetLastError());
        return lumen_from_int(0);
    }
    lumen_dl_err_buf[0] = '\0';
    return lumen_from_int((int64_t)(uintptr_t)h);
#else
    (void)p;
    snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "dlopen unsupported");
    return lumen_from_int(0);
#endif
}

LumenVal lumen_cffi_dlsym(LumenVal lib_v, LumenVal sym_v) {
    uintptr_t h = (uintptr_t)lumen_mem_addr(lib_v, "cffi.dlsym: lib must be ptr");
    const char *s = as_str(sym_v)->data;
    if (!h || !s || !*s) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "dlsym: null handle or symbol");
        return lumen_from_int(0);
    }
#ifdef _WIN32
    FARPROC p = GetProcAddress((HMODULE)h, s);
    if (!p) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf),
                 "GetProcAddress('%s') failed (err %lu)", s, (unsigned long)GetLastError());
        return lumen_from_int(0);
    }
    lumen_dl_err_buf[0] = '\0';
    return lumen_from_int((int64_t)(uintptr_t)p);
#else
    (void)s;
    return lumen_from_int(0);
#endif
}

LumenVal lumen_cffi_dlclose(LumenVal lib_v) {
    uintptr_t h = (uintptr_t)lumen_mem_addr(lib_v, "cffi.dlclose: lib must be ptr");
    if (!h) return lumen_bool(0);
#ifdef _WIN32
    return lumen_bool(FreeLibrary((HMODULE)h) != 0);
#else
    return lumen_bool(0);
#endif
}

LumenVal lumen_cffi_dlerror(void) {
    return lumen_str_new(lumen_dl_err_buf);
}

LumenVal lumen_cffi_cstr_read(LumenVal ptr_v) {
    int64_t a = lumen_mem_addr(ptr_v, "cffi.cstr_read: pointer must be int");
    if (!a) return lumen_str_new("");
    return lumen_str_new((const char *)(uintptr_t)a);
}

LumenVal lumen_cffi_bytes_read(LumenVal ptr_v, LumenVal len_v) {
    int64_t a = lumen_mem_addr(ptr_v, "cffi.bytes_read: pointer must be int");
    int64_t n = lumen_require_int(len_v, "cffi.bytes_read: len must be int");
    if (!a || n <= 0) return lumen_str_new("");
    return lumen_str_new_len((const char *)(uintptr_t)a, (size_t)n);
}

#if defined(__x86_64__) && defined(_WIN32)
extern int64_t rt_raw_win64_call(void *fn, const int64_t *args, int64_t argc, int64_t *out_xmm);
__asm__(
    ".text\n"
    ".globl rt_raw_win64_call\n"
    "rt_raw_win64_call:\n"
    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rsi\n"
    "    pushq %rdi\n"
    "    pushq %rbx\n"
    "    movq %rcx, %rax\n"
    "    movq %rdx, %rdi\n"
    "    movq %r8, %rbx\n"
    "    pushq %r9\n"
    "    movq %rbx, %r11\n"
    "    subq $4, %r11\n"
    "    jg 1f\n"
    "    xorq %r11, %r11\n"
    "1:  leaq 32(,%r11,8), %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    andq $-16, %rsp\n"
    "    movq $4, %r10\n"
    "2:  cmpq %rbx, %r10\n"
    "    jge 3f\n"
    "    movq (%rdi,%r10,8), %r11\n"
    "    leaq -4(%r10), %rcx\n"
    "    movq %r11, 32(%rsp,%rcx,8)\n"
    "    incq %r10\n"
    "    jmp 2b\n"
    "3:  cmpq $1, %rbx\n"
    "    jl 9f\n"
    "    movq (%rdi), %rcx\n"
    "    movq (%rdi), %xmm0\n"
    "    cmpq $2, %rbx\n"
    "    jl 9f\n"
    "    movq 8(%rdi), %rdx\n"
    "    movq 8(%rdi), %xmm1\n"
    "    cmpq $3, %rbx\n"
    "    jl 9f\n"
    "    movq 16(%rdi), %r8\n"
    "    movq 16(%rdi), %xmm2\n"
    "    cmpq $4, %rbx\n"
    "    jl 9f\n"
    "    movq 24(%rdi), %r9\n"
    "    movq 24(%rdi), %xmm3\n"
    "9:  callq *%rax\n"
    "    leaq -32(%rbp), %rsp\n"
    "    popq %r10\n"
    "    movq %xmm0, (%r10)\n"
    "    popq %rbx\n"
    "    popq %rdi\n"
    "    popq %rsi\n"
    "    popq %rbp\n"
    "    retq\n"
);
#endif

LumenVal lumen_cffi_call_raw(LumenVal fn_v, LumenVal buf_v, LumenVal argc_v, LumenVal ret_kind_v) {
    uintptr_t f = (uintptr_t)lumen_mem_addr(fn_v, "cffi.call_raw: fn_ptr must be int");
    if (!f) lumen_die("cffi.call_raw: null function pointer");
    int64_t argc = lumen_require_int(argc_v, "cffi.call_raw: argc must be int");
    int64_t rk = lumen_require_int(ret_kind_v, "cffi.call_raw: ret_kind must be int");
    if (argc < 0 || argc > 16) lumen_die("cffi.call_raw: argc must be 0..16");
    int64_t words[16] = {0};
    if (argc > 0) {
        const int64_t *src = NULL;
        if (lumen_is_ptr(buf_v) && obj_kind(buf_v) == OBJ_CBUF) {
            LumenCBuf *b = (LumenCBuf *)unbox_ptr(buf_v);
            if ((int64_t)b->len < argc * 8) lumen_die("cffi.call_raw: cbuf too small for argc");
            src = (const int64_t *)b->data;
        } else {
            uintptr_t p = (uintptr_t)lumen_mem_addr(buf_v, "cffi.call_raw: args_buf must be ptr or cbuf");
            if (!p) lumen_die("cffi.call_raw: null args_buf");
            src = (const int64_t *)p;
        }
        for (int64_t i = 0; i < argc; i++) words[i] = src[i];
    }
    int64_t out_xmm = 0;
#if defined(__x86_64__) && defined(_WIN32)
    int64_t rax = rt_raw_win64_call((void *)f, words, argc, &out_xmm);
#else
    typedef int64_t (*RawFn16)(int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t);
    int64_t rax = ((RawFn16)f)(words[0],words[1],words[2],words[3],words[4],words[5],words[6],words[7],words[8],words[9],words[10],words[11],words[12],words[13],words[14],words[15]);
#endif
    if (rk == 1) { double d; memcpy(&d, &out_xmm, 8); return lumen_from_double(d); }
    if (rk == 2) { float fl; uint32_t u = (uint32_t)out_xmm; memcpy(&fl, &u, 4); return lumen_from_double((double)fl); }
    if (rk == 3) return lumen_nil();
    return lumen_from_int(rax);
}

/* ============================================================================
 * Wave L.1: Collections, Arbitrary Numerics, Combinators, IO/FS/OS/Proc
 * ========================================================================== */

static LumenLock lumen_l1_lock = LUMEN_LOCK_INIT;

/* ---- Collection order compare (uses num_cmp / __lt__) ---------------------- */
static int l1_val_cmp(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LT);
        if (fn) {
            if (lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b))) return -1;
            if (lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(b, a))) return 1;
            return 0;
        }
    }
    return num_cmp(a, b);
}

/* ---- set.* (backed by LumenMap mapping key -> true) ---------------------- */
LumenVal lumen_set_new(void) { return lumen_map_new(); }
LumenVal lumen_set_from_list(LumenVal lv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("set.from_list: expected list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal m = lumen_map_new();
    for (size_t i = 0; i < l->len; i++) lumen_map_set(m, l->items[i], lumen_true());
    return m;
}
LumenVal lumen_set_add(LumenVal sv, LumenVal xv) { lumen_map_set(sv, xv, lumen_true()); return lumen_nil(); }
LumenVal lumen_set_has(LumenVal sv, LumenVal xv) { return lumen_map_has(sv, xv); }
LumenVal lumen_set_remove(LumenVal sv, LumenVal xv) {
    LumenVal prev = lumen_map_remove(sv, xv);
    return lumen_bool(!lumen_is_nil(prev));
}
LumenVal lumen_set_len(LumenVal sv) { return lumen_from_int((int64_t)as_map(sv)->len); }
LumenVal lumen_set_to_list(LumenVal sv) { return lumen_map_keys(sv); }
LumenVal lumen_set_union(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av), *b = as_map(bv);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) lumen_map_set(out, e->key, lumen_true());
    c = 0;
    while ((e = map_next_entry(b, &c))) lumen_map_set(out, e->key, lumen_true());
    return out;
}
LumenVal lumen_set_intersect(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) {
        if (lumen_truthy(lumen_map_has(bv, e->key))) lumen_map_set(out, e->key, lumen_true());
    }
    return out;
}
LumenVal lumen_set_diff(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) {
        if (!lumen_truthy(lumen_map_has(bv, e->key))) lumen_map_set(out, e->key, lumen_true());
    }
    return out;
}
LumenVal lumen_set_clear(LumenVal sv) {
    LumenMap *m = as_map(sv);
    for (size_t i = 0; i < m->used; i++) m->entries[i] = (LumenMapEntry){MAP_VACANT_KEY, lumen_nil()};
    if (m->buckets && m->idx_cap > 0) memset(m->buckets, 0, m->idx_cap * sizeof(LumenMapBucket));
    m->len = 0;
    m->used = 0;
    return lumen_nil();
}

/* ---- deque.* & heap.* (GC-root-traced ring buffers & binary min-heaps) ---- */
typedef struct {
    int active;
    size_t cap;
    size_t head;
    size_t len;
    LumenVal *items;
} LumenDequeSlot;

typedef struct {
    int active;
    size_t cap;
    size_t len;
    LumenVal *items;
} LumenHeapSlot;

static LumenDequeSlot *lumen_deques = NULL;
static size_t lumen_deques_cap = 0;
static LumenHeapSlot *lumen_heaps = NULL;
static size_t lumen_heaps_cap = 0;

static void gc_mark_collection_roots(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 0; i < lumen_deques_cap; i++) {
        LumenDequeSlot *d = &lumen_deques[i];
        if (!d->active) continue;
        for (size_t k = 0; k < d->len; k++) gc_markval(d->items[(d->head + k) % d->cap]);
    }
    for (size_t i = 0; i < lumen_heaps_cap; i++) {
        LumenHeapSlot *h = &lumen_heaps[i];
        if (!h->active) continue;
        for (size_t k = 0; k < h->len; k++) gc_markval(h->items[k]);
    }
    lumen_lock_rel(&lumen_l1_lock);
}

LumenVal lumen_deque_new(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 1; i < lumen_deques_cap; i++) {
        if (!lumen_deques[i].active) {
            lumen_deques[i].active = 1; lumen_deques[i].cap = 16; lumen_deques[i].head = 0; lumen_deques[i].len = 0;
            lumen_deques[i].items = (LumenVal *)malloc(16 * sizeof(LumenVal));
            lumen_lock_rel(&lumen_l1_lock);
            return lumen_from_int((int64_t)i);
        }
    }
    size_t old = lumen_deques_cap;
    size_t ncap = old == 0 ? 16 : old * 2;
    lumen_deques = (LumenDequeSlot *)realloc(lumen_deques, ncap * sizeof(LumenDequeSlot));
    memset(lumen_deques + old, 0, (ncap - old) * sizeof(LumenDequeSlot));
    lumen_deques_cap = ncap;
    size_t id = old == 0 ? 1 : old;
    lumen_deques[id].active = 1; lumen_deques[id].cap = 16; lumen_deques[id].head = 0; lumen_deques[id].len = 0;
    lumen_deques[id].items = (LumenVal *)malloc(16 * sizeof(LumenVal));
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenDequeSlot *dq_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "deque: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_deques_cap || !lumen_deques[id].active) lumen_die("deque: invalid handle");
    return &lumen_deques[id];
}
static void dq_grow(LumenDequeSlot *d) {
    size_t ncap = d->cap * 2;
    LumenVal *nb = (LumenVal *)malloc(ncap * sizeof(LumenVal));
    for (size_t i = 0; i < d->len; i++) nb[i] = d->items[(d->head + i) % d->cap];
    free(d->items);
    d->items = nb; d->cap = ncap; d->head = 0;
}
LumenVal lumen_deque_push_back(LumenVal hv, LumenVal v) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == d->cap) dq_grow(d);
    d->items[(d->head + d->len) % d->cap] = v;
    d->len++;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_push_front(LumenVal hv, LumenVal v) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == d->cap) dq_grow(d);
    d->head = (d->head + d->cap - 1) % d->cap;
    d->items[d->head] = v;
    d->len++;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_pop_front(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == 0) { lumen_lock_rel(&lumen_l1_lock); return lumen_nil(); }
    LumenVal v = d->items[d->head];
    d->head = (d->head + 1) % d->cap;
    d->len--;
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_pop_back(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == 0) { lumen_lock_rel(&lumen_l1_lock); return lumen_nil(); }
    LumenVal v = d->items[(d->head + d->len - 1) % d->cap];
    d->len--;
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_peek_front(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    LumenVal v = d->len ? d->items[d->head] : lumen_nil();
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_peek_back(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    LumenVal v = d->len ? d->items[(d->head + d->len - 1) % d->cap] : lumen_nil();
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_len(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    size_t n = dq_get(hv)->len;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)n);
}
LumenVal lumen_deque_to_list(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    size_t n = d->len;
    LumenVal *tmp = n ? (LumenVal *)malloc(n * sizeof(LumenVal)) : NULL;
    for (size_t i = 0; i < n; i++) tmp[i] = d->items[(d->head + i) % d->cap];
    lumen_lock_rel(&lumen_l1_lock);
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, tmp[i]);
    free(tmp);
    return lst;
}
LumenVal lumen_deque_clear(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    d->head = 0; d->len = 0;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_free(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    int64_t id = lumen_require_int(hv, "deque.free: handle");
    if (id > 0 && (size_t)id < lumen_deques_cap && lumen_deques[id].active) {
        free(lumen_deques[id].items);
        lumen_deques[id].items = NULL; lumen_deques[id].active = 0;
    }
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}

LumenVal lumen_heap_new(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 1; i < lumen_heaps_cap; i++) {
        if (!lumen_heaps[i].active) {
            lumen_heaps[i].active = 1; lumen_heaps[i].cap = 16; lumen_heaps[i].len = 0;
            lumen_heaps[i].items = (LumenVal *)malloc(16 * sizeof(LumenVal));
            lumen_lock_rel(&lumen_l1_lock);
            return lumen_from_int((int64_t)i);
        }
    }
    size_t old = lumen_heaps_cap;
    size_t ncap = old == 0 ? 16 : old * 2;
    lumen_heaps = (LumenHeapSlot *)realloc(lumen_heaps, ncap * sizeof(LumenHeapSlot));
    memset(lumen_heaps + old, 0, (ncap - old) * sizeof(LumenHeapSlot));
    lumen_heaps_cap = ncap;
    size_t id = old == 0 ? 1 : old;
    lumen_heaps[id].active = 1; lumen_heaps[id].cap = 16; lumen_heaps[id].len = 0;
    lumen_heaps[id].items = (LumenVal *)malloc(16 * sizeof(LumenVal));
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenHeapSlot *hp_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "heap: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_heaps_cap || !lumen_heaps[id].active) lumen_die("heap: invalid handle");
    return &lumen_heaps[id];
}
LumenVal lumen_heap_push(LumenVal hv, LumenVal v) {
    LumenHeapSlot *h = hp_get(hv);
    if (h->len == h->cap) { h->cap *= 2; h->items = (LumenVal *)realloc(h->items, h->cap * sizeof(LumenVal)); }
    size_t i = h->len++;
    h->items[i] = v;
    while (i > 0) {
        size_t p = (i - 1) / 2;
        if (l1_val_cmp(h->items[i], h->items[p]) < 0) {
            LumenVal t = h->items[i]; h->items[i] = h->items[p]; h->items[p] = t;
            i = p;
        } else break;
    }
    return lumen_nil();
}
LumenVal lumen_heap_pop(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    if (h->len == 0) return lumen_nil();
    LumenVal top = h->items[0];
    h->len--;
    if (h->len > 0) {
        h->items[0] = h->items[h->len];
        size_t i = 0;
        for (;;) {
            size_t l = 2 * i + 1, r = 2 * i + 2, best = i;
            if (l < h->len && l1_val_cmp(h->items[l], h->items[best]) < 0) best = l;
            if (r < h->len && l1_val_cmp(h->items[r], h->items[best]) < 0) best = r;
            if (best == i) break;
            LumenVal t = h->items[i]; h->items[i] = h->items[best]; h->items[best] = t;
            i = best;
        }
    }
    return top;
}
LumenVal lumen_heap_peek(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    return h->len ? h->items[0] : lumen_nil();
}
LumenVal lumen_heap_len(LumenVal hv) { return lumen_from_int((int64_t)hp_get(hv)->len); }
LumenVal lumen_heap_to_list(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    LumenVal lst = lumen_list_new((int64_t)h->len);
    for (size_t i = 0; i < h->len; i++) lumen_list_push(lst, h->items[i]);
    lumen_list_sort(lst);
    return lst;
}
LumenVal lumen_heap_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "heap.free: handle");
    if (id > 0 && (size_t)id < lumen_heaps_cap && lumen_heaps[id].active) {
        free(lumen_heaps[id].items);
        lumen_heaps[id].items = NULL; lumen_heaps[id].active = 0;
    }
    return lumen_nil();
}

/* ---- bytes.buf_* (1B/element growable ByteBuf) --------------------------- */
typedef struct { int active; size_t len, cap; uint8_t *data; } LumenByteBuf;
static LumenByteBuf *lumen_bbufs = NULL;
static size_t lumen_bbufs_cap = 0;

static LumenVal bb_alloc_slot(const uint8_t *init, size_t n) {
    size_t cap = n > 16 ? n : 16;
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_bbufs_cap; i++) {
        if (!lumen_bbufs[i].active) { id = i; break; }
    }
    if (id == 0) {
        size_t old = lumen_bbufs_cap;
        size_t ncap = old == 0 ? 16 : old * 2;
        lumen_bbufs = (LumenByteBuf *)realloc(lumen_bbufs, ncap * sizeof(LumenByteBuf));
        memset(lumen_bbufs + old, 0, (ncap - old) * sizeof(LumenByteBuf));
        lumen_bbufs_cap = ncap;
        id = old == 0 ? 1 : old;
    }
    lumen_bbufs[id].active = 1; lumen_bbufs[id].len = n; lumen_bbufs[id].cap = cap;
    lumen_bbufs[id].data = (uint8_t *)malloc(cap);
    if (init && n) memcpy(lumen_bbufs[id].data, init, n);
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenByteBuf *bb_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "bytes.buf: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_bbufs_cap || !lumen_bbufs[id].active) lumen_die("bytes.buf: invalid handle");
    return &lumen_bbufs[id];
}
LumenVal lumen_bytes_buf_new(void) { return bb_alloc_slot(NULL, 0); }
LumenVal lumen_bytes_buf_from(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal h = bb_alloc_slot(d, n);
    free(d);
    return h;
}
LumenVal lumen_bytes_buf_push(LumenVal hv, LumenVal bv) {
    LumenByteBuf *b = bb_get(hv);
    if (b->len == b->cap) { b->cap *= 2; b->data = (uint8_t *)realloc(b->data, b->cap); }
    b->data[b->len++] = (uint8_t)(lumen_require_int(bv, "bytes.buf_push") & 0xFF);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_push_bytes(LumenVal hv, LumenVal xv) {
    LumenByteBuf *b = bb_get(hv);
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    if (b->len + n > b->cap) {
        while (b->cap < b->len + n) b->cap *= 2;
        b->data = (uint8_t *)realloc(b->data, b->cap);
    }
    if (n) memcpy(b->data + b->len, d, n);
    b->len += n;
    free(d);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_get(LumenVal hv, LumenVal iv) {
    LumenByteBuf *b = bb_get(hv);
    int64_t idx = lumen_require_int(iv, "bytes.buf_get: idx");
    if (idx < 0 || (size_t)idx >= b->len) lumen_die("bytes.buf_get: index out of range");
    return lumen_from_int(b->data[idx]);
}
LumenVal lumen_bytes_buf_set(LumenVal hv, LumenVal iv, LumenVal vv) {
    LumenByteBuf *b = bb_get(hv);
    int64_t idx = lumen_require_int(iv, "bytes.buf_set: idx");
    if (idx < 0 || (size_t)idx >= b->len) lumen_die("bytes.buf_set: index out of range");
    b->data[idx] = (uint8_t)(lumen_require_int(vv, "bytes.buf_set: byte") & 0xFF);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_len(LumenVal hv) { return lumen_from_int((int64_t)bb_get(hv)->len); }
LumenVal lumen_bytes_buf_to_bytes(LumenVal hv) {
    LumenByteBuf *b = bb_get(hv);
    LumenVal lst = lumen_list_new((int64_t)b->len);
    for (size_t i = 0; i < b->len; i++) lumen_list_push(lst, lumen_from_int(b->data[i]));
    return lst;
}
LumenVal lumen_bytes_buf_to_str(LumenVal hv) {
    LumenByteBuf *b = bb_get(hv);
    return lumen_str_new_len((const char *)b->data, b->len);
}
LumenVal lumen_bytes_buf_clear(LumenVal hv) { bb_get(hv)->len = 0; return lumen_nil(); }
LumenVal lumen_bytes_buf_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "bytes.buf_free");
    if (id > 0 && (size_t)id < lumen_bbufs_cap && lumen_bbufs[id].active) {
        free(lumen_bbufs[id].data); lumen_bbufs[id].data = NULL; lumen_bbufs[id].active = 0;
    }
    return lumen_nil();
}

/* ---- bigint.* & decimal.* (arbitrary-precision decimal string math) ------ */
typedef struct { int sign; char *dig; size_t len; } RtBig;
static RtBig rt_big_parse(const char *s, size_t n) {
    RtBig r = {1, NULL, 0};
    size_t i = 0;
    while (i < n && (s[i] == ' ' || s[i] == '\t')) i++;
    if (i < n && (s[i] == '-' || s[i] == '+')) { if (s[i] == '-') r.sign = -1; i++; }
    while (i < n && s[i] == '0') i++;
    size_t rem = (i < n) ? (n - i) : 0;
    r.dig = (char *)malloc(rem + 2);
    size_t k = 0;
    for (; i < n && s[i] >= '0' && s[i] <= '9'; i++) r.dig[k++] = s[i];
    if (k == 0) { r.dig[0] = '0'; r.len = 1; r.sign = 1; } else { r.len = k; }
    r.dig[r.len] = '\0';
    return r;
}
static int rt_mag_cmp(const char *a, size_t la, const char *b, size_t lb) {
    if (la != lb) return la < lb ? -1 : 1;
    for (size_t i = 0; i < la; i++) if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    return 0;
}
static char *rt_mag_add(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    size_t mx = (la > lb ? la : lb) + 1;
    char *res = (char *)malloc(mx + 1);
    size_t ia = la, ib = lb, k = mx;
    int carry = 0;
    while (ia > 0 || ib > 0 || carry) {
        int sum = carry + (ia > 0 ? a[--ia] - '0' : 0) + (ib > 0 ? b[--ib] - '0' : 0);
        res[--k] = (char)('0' + (sum % 10));
        carry = sum / 10;
    }
    size_t len = mx - k;
    memmove(res, res + k, len);
    res[len] = '\0';
    *out_len = len;
    return res;
}
static char *rt_mag_sub(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    char *res = (char *)malloc(la + 1);
    size_t ia = la, ib = lb, k = la;
    int borrow = 0;
    while (ia > 0) {
        int d = (a[--ia] - '0') - borrow - (ib > 0 ? b[--ib] - '0' : 0);
        if (d < 0) { d += 10; borrow = 1; } else borrow = 0;
        res[--k] = (char)('0' + d);
    }
    size_t z = 0;
    while (z + 1 < la && res[z] == '0') z++;
    size_t len = la - z;
    memmove(res, res + z, len);
    res[len] = '\0';
    *out_len = len;
    return res;
}
static char *rt_mag_mul(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    if ((la == 1 && a[0] == '0') || (lb == 1 && b[0] == '0')) {
        *out_len = 1; char *z = (char *)malloc(2); z[0] = '0'; z[1] = '\0'; return z;
    }
    size_t tot = la + lb;
    int *acc = (int *)calloc(tot, sizeof(int));
    for (size_t i = la; i-- > 0;) {
        for (size_t j = lb; j-- > 0;) acc[i + j + 1] += (a[i] - '0') * (b[j] - '0');
    }
    for (size_t i = tot; i-- > 1;) { acc[i - 1] += acc[i] / 10; acc[i] %= 10; }
    size_t z = 0;
    while (z + 1 < tot && acc[z] == 0) z++;
    size_t len = tot - z;
    char *res = (char *)malloc(len + 1);
    for (size_t i = 0; i < len; i++) res[i] = (char)('0' + acc[z + i]);
    res[len] = '\0';
    free(acc);
    *out_len = len;
    return res;
}
static void rt_mag_divmod(const char *a, size_t la, const char *b, size_t lb, char **q_out, size_t *ql_out, char **r_out, size_t *rl_out) {
    if (lb == 1 && b[0] == '0') lumen_die("bigint: division by zero");
    char *rem = (char *)calloc(la + 2, 1); size_t rlen = 0;
    char *q = (char *)malloc(la + 2); size_t qlen = 0;
    for (size_t i = 0; i < la; i++) {
        if (!(rlen == 1 && rem[0] == '0')) { rem[rlen++] = a[i]; rem[rlen] = '\0'; }
        else { rem[0] = a[i]; rlen = 1; rem[1] = '\0'; }
        int digit = 0;
        while (rt_mag_cmp(rem, rlen, b, lb) >= 0) {
            size_t nrl = 0;
            char *nr = rt_mag_sub(rem, rlen, b, lb, &nrl);
            free(rem); rem = nr; rlen = nrl;
            digit++;
        }
        if (qlen > 0 || digit > 0) q[qlen++] = (char)('0' + digit);
    }
    if (qlen == 0) q[qlen++] = '0';
    q[qlen] = '\0';
    if (rlen == 0) { rem[0] = '0'; rlen = 1; rem[1] = '\0'; }
    *q_out = q; *ql_out = qlen; *r_out = rem; *rl_out = rlen;
}
static LumenVal rt_big_finish(int sign, const char *dig, size_t len) {
    if (len == 1 && dig[0] == '0') return lumen_str_new("0");
    if (sign > 0) return lumen_str_new_len(dig, len);
    char *s = (char *)malloc(len + 2);
    s[0] = '-'; memcpy(s + 1, dig, len); s[len + 1] = '\0';
    LumenVal v = lumen_str_new_len(s, len + 1);
    free(s);
    return v;
}
static LumenVal rt_big_add_signed(RtBig a, RtBig b) {
    LumenVal out;
    if (a.sign == b.sign) {
        size_t nl = 0; char *nd = rt_mag_add(a.dig, a.len, b.dig, b.len, &nl);
        out = rt_big_finish(a.sign, nd, nl); free(nd);
    } else {
        int c = rt_mag_cmp(a.dig, a.len, b.dig, b.len);
        if (c == 0) out = lumen_str_new("0");
        else if (c > 0) {
            size_t nl = 0; char *nd = rt_mag_sub(a.dig, a.len, b.dig, b.len, &nl);
            out = rt_big_finish(a.sign, nd, nl); free(nd);
        } else {
            size_t nl = 0; char *nd = rt_mag_sub(b.dig, b.len, a.dig, a.len, &nl);
            out = rt_big_finish(b.sign, nd, nl); free(nd);
        }
    }
    return out;
}
static RtBig rt_big_parse_val(LumenVal v) {
    size_t n = 0;
    const char *s = rt_str_ptr(v, &n);
    return rt_big_parse(s, n);
}
LumenVal lumen_bigint_from_int(LumenVal nv) {
    char buf[32]; snprintf(buf, sizeof(buf), "%" PRId64, lumen_require_int(nv, "bigint.from_int"));
    return lumen_str_new(buf);
}
LumenVal lumen_bigint_to_int(LumenVal sv) {
    RtBig a = rt_big_parse_val(sv);
    int64_t val = 0;
    for (size_t i = 0; i < a.len; i++) val = val * 10 + (a.dig[i] - '0');
    val *= a.sign; free(a.dig);
    return lumen_from_int(val);
}
LumenVal lumen_bigint_add(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    LumenVal o = rt_big_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_sub(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    b.sign = -b.sign; LumenVal o = rt_big_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_mul(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    size_t nl = 0; char *nd = rt_mag_mul(a.dig, a.len, b.dig, b.len, &nl);
    LumenVal o = rt_big_finish(a.sign * b.sign, nd, nl);
    free(nd); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_div(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    rt_mag_divmod(a.dig, a.len, b.dig, b.len, &q, &ql, &r, &rl);
    LumenVal o = rt_big_finish(a.sign * b.sign, q, ql);
    free(q); free(r); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_mod(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    rt_mag_divmod(a.dig, a.len, b.dig, b.len, &q, &ql, &r, &rl);
    LumenVal o = rt_big_finish(a.sign, r, rl);
    free(q); free(r); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_pow(LumenVal av, LumenVal ev) {
    int64_t e = lumen_require_int(ev, "bigint.pow: exp must be int");
    if (e < 0) return lumen_str_new("0");
    if (e == 0) return lumen_str_new("1");
    RtBig base = rt_big_parse_val(av);
    int rsign = (base.sign < 0 && (e & 1)) ? -1 : 1;
    char *res = (char *)malloc(2); res[0] = '1'; res[1] = '\0'; size_t rlen = 1;
    char *cur = base.dig; size_t clen = base.len; base.dig = NULL;
    uint64_t ue = (uint64_t)e;
    while (ue > 0) {
        if (ue & 1) { size_t nl = 0; char *nr = rt_mag_mul(res, rlen, cur, clen, &nl); free(res); res = nr; rlen = nl; }
        ue >>= 1;
        if (ue > 0) { size_t nl = 0; char *nc = rt_mag_mul(cur, clen, cur, clen, &nl); free(cur); cur = nc; clen = nl; }
    }
    LumenVal o = rt_big_finish(rsign, res, rlen);
    free(res); free(cur); return o;
}
LumenVal lumen_bigint_cmp(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    int r = 0;
    int az = (a.len == 1 && a.dig[0] == '0'), bz = (b.len == 1 && b.dig[0] == '0');
    if (az && bz) r = 0;
    else if (a.sign != b.sign) r = a.sign < b.sign ? -1 : 1;
    else r = a.sign * rt_mag_cmp(a.dig, a.len, b.dig, b.len);
    free(a.dig); free(b.dig);
    return lumen_from_int(r);
}
LumenVal lumen_bigint_abs(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    LumenVal o = rt_big_finish(1, a.dig, a.len); free(a.dig); return o;
}
LumenVal lumen_bigint_neg(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    LumenVal o = rt_big_finish(-a.sign, a.dig, a.len); free(a.dig); return o;
}
LumenVal lumen_bigint_from_hex(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    int sign = 1; size_t i = 0;
    if (i < n && s[i] == '-') { sign = -1; i++; }
    if (i + 1 < n && s[i] == '0' && (s[i + 1] == 'x' || s[i + 1] == 'X')) i += 2;
    char *acc = (char *)malloc(2); acc[0] = '0'; acc[1] = '\0'; size_t alen = 1;
    const char *sixteen = "16";
    for (; i < n; i++) {
        int d = rt_hex_nibble(s[i]);
        if (d < 0) continue;
        size_t nl = 0; char *m = rt_mag_mul(acc, alen, sixteen, 2, &nl); free(acc); acc = m; alen = nl;
        char ds[4]; snprintf(ds, sizeof(ds), "%d", d);
        char *ad = rt_mag_add(acc, alen, ds, strlen(ds), &nl); free(acc); acc = ad; alen = nl;
    }
    LumenVal o = rt_big_finish(sign, acc, alen); free(acc); return o;
}
LumenVal lumen_bigint_to_hex(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    if (a.len == 1 && a.dig[0] == '0') { free(a.dig); return lumen_str_new("0"); }
    size_t cap = a.len + 4, hlen = 0;
    char *hex = (char *)malloc(cap);
    char *cur = a.dig; size_t clen = a.len;
    while (!(clen == 1 && cur[0] == '0')) {
        char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
        rt_mag_divmod(cur, clen, "16", 2, &q, &ql, &r, &rl);
        int rv = atoi(r);
        hex[hlen++] = "0123456789abcdef"[rv & 15];
        free(r); free(cur); cur = q; clen = ql;
    }
    free(cur);
    char *out = (char *)malloc(hlen + 4);
    size_t p = 0;
    if (a.sign < 0) out[p++] = '-';
    for (size_t k = hlen; k-- > 0;) out[p++] = hex[k];
    out[p] = '\0';
    LumenVal v = lumen_str_new_len(out, p);
    free(out); free(hex);
    return v;
}

/* ---- decimal.* ----------------------------------------------------------- */
typedef struct { int sign; char *dig; size_t len; size_t scale; } RtDec;
static RtDec rt_dec_parse(const char *s, size_t n) {
    RtDec d = {1, NULL, 0, 0};
    size_t i = 0;
    if (i < n && (s[i] == '-' || s[i] == '+')) { if (s[i] == '-') d.sign = -1; i++; }
    char *buf = (char *)malloc(n + 2);
    size_t k = 0; int seen_dot = 0;
    for (; i < n; i++) {
        if (s[i] == '.' && !seen_dot) { seen_dot = 1; continue; }
        if (s[i] >= '0' && s[i] <= '9') { buf[k++] = s[i]; if (seen_dot) d.scale++; }
    }
    buf[k] = '\0';
    RtBig b = rt_big_parse(buf, k);
    free(buf);
    d.dig = b.dig; d.len = b.len;
    if (d.len == 1 && d.dig[0] == '0') { d.sign = 1; d.scale = 0; }
    return d;
}
static char *rt_scale_up(const char *dig, size_t len, size_t add_z, size_t *out_len) {
    if (len == 1 && dig[0] == '0') { char *z = (char *)malloc(2); z[0] = '0'; z[1] = '\0'; *out_len = 1; return z; }
    char *out = (char *)malloc(len + add_z + 1);
    memcpy(out, dig, len);
    memset(out + len, '0', add_z);
    out[len + add_z] = '\0';
    *out_len = len + add_z;
    return out;
}
static LumenVal rt_dec_format(int sign, const char *dig, size_t len, size_t scale) {
    if (len == 1 && dig[0] == '0') return lumen_str_new("0");
    size_t eff_len = len, eff_scale = scale;
    while (eff_scale > 0 && eff_len > 0 && dig[eff_len - 1] == '0') { eff_len--; eff_scale--; }
    if (eff_len == 0) return lumen_str_new("0");
    char *out = (char *)malloc(eff_len + eff_scale + 8);
    size_t p = 0;
    if (sign < 0) out[p++] = '-';
    if (eff_scale == 0) {
        memcpy(out + p, dig, eff_len); p += eff_len;
    } else if (eff_len <= eff_scale) {
        out[p++] = '0'; out[p++] = '.';
        for (size_t z = 0; z < eff_scale - eff_len; z++) out[p++] = '0';
        memcpy(out + p, dig, eff_len); p += eff_len;
    } else {
        size_t int_part = eff_len - eff_scale;
        memcpy(out + p, dig, int_part); p += int_part;
        out[p++] = '.';
        memcpy(out + p, dig + int_part, eff_scale); p += eff_scale;
    }
    out[p] = '\0';
    LumenVal v = lumen_str_new_len(out, p);
    free(out);
    return v;
}
static LumenVal rt_dec_add_signed(RtDec a, RtDec b) {
    size_t s = a.scale > b.scale ? a.scale : b.scale;
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, s - a.scale, &al);
    char *bd = rt_scale_up(b.dig, b.len, s - b.scale, &bl);
    LumenVal out;
    if (a.sign == b.sign) {
        size_t nl = 0; char *nd = rt_mag_add(ad, al, bd, bl, &nl);
        out = rt_dec_format(a.sign, nd, nl, s); free(nd);
    } else {
        int c = rt_mag_cmp(ad, al, bd, bl);
        if (c == 0) out = lumen_str_new("0");
        else if (c > 0) {
            size_t nl = 0; char *nd = rt_mag_sub(ad, al, bd, bl, &nl);
            out = rt_dec_format(a.sign, nd, nl, s); free(nd);
        } else {
            size_t nl = 0; char *nd = rt_mag_sub(bd, bl, ad, al, &nl);
            out = rt_dec_format(b.sign, nd, nl, s); free(nd);
        }
    }
    free(ad); free(bd);
    return out;
}
static RtDec rt_dec_parse_val(LumenVal v) {
    size_t n = 0;
    const char *s = rt_str_ptr(v, &n);
    return rt_dec_parse(s, n);
}
LumenVal lumen_decimal_add(LumenVal av, LumenVal bv) {
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    LumenVal o = rt_dec_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_sub(LumenVal av, LumenVal bv) {
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    b.sign = -b.sign; LumenVal o = rt_dec_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_mul(LumenVal av, LumenVal bv) {
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t nl = 0; char *nd = rt_mag_mul(a.dig, a.len, b.dig, b.len, &nl);
    LumenVal o = rt_dec_format(a.sign * b.sign, nd, nl, a.scale + b.scale);
    free(nd); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_div_scale(LumenVal av, LumenVal bv, LumenVal sv) {
    int64_t sc = lumen_require_int(sv, "decimal.div_scale: scale");
    if (sc < 0) sc = 0;
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, b.scale + (size_t)sc, &al);
    char *bd = rt_scale_up(b.dig, b.len, a.scale, &bl);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    rt_mag_divmod(ad, al, bd, bl, &q, &ql, &r, &rl);
    LumenVal o = rt_dec_format(a.sign * b.sign, q, ql, (size_t)sc);
    free(q); free(r); free(ad); free(bd); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_div(LumenVal av, LumenVal bv) {
    return lumen_decimal_div_scale(av, bv, lumen_from_int(28));
}
LumenVal lumen_decimal_round(LumenVal av, LumenVal sv) {
    int64_t sc = lumen_require_int(sv, "decimal.round: scale");
    if (sc < 0) sc = 0;
    RtDec a = rt_dec_parse_val(av);
    if (a.scale <= (size_t)sc) {
        LumenVal o = rt_dec_format(a.sign, a.dig, a.len, a.scale); free(a.dig); return o;
    }
    size_t drop = a.scale - (size_t)sc;
    size_t ql = a.len > drop ? a.len - drop : 0;
    int round_up = (a.len >= drop && a.dig[a.len - drop] >= '5');
    char *q = (char *)malloc(ql + 2);
    if (ql == 0) { q[0] = '0'; ql = 1; } else memcpy(q, a.dig, ql);
    q[ql] = '\0';
    if (round_up) {
        size_t nl = 0; char *nq = rt_mag_add(q, ql, "1", 1, &nl); free(q); q = nq; ql = nl;
    }
    LumenVal o = rt_dec_format(a.sign, q, ql, (size_t)sc);
    free(q); free(a.dig); return o;
}
LumenVal lumen_decimal_cmp(LumenVal av, LumenVal bv) {
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t s = a.scale > b.scale ? a.scale : b.scale;
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, s - a.scale, &al);
    char *bd = rt_scale_up(b.dig, b.len, s - b.scale, &bl);
    int az = (al == 1 && ad[0] == '0'), bz = (bl == 1 && bd[0] == '0');
    int r = (az && bz) ? 0 : (a.sign != b.sign) ? (a.sign < b.sign ? -1 : 1) : (a.sign * rt_mag_cmp(ad, al, bd, bl));
    free(ad); free(bd); free(a.dig); free(b.dig); return lumen_from_int(r);
}
LumenVal lumen_decimal_abs(LumenVal av) {
    RtDec a = rt_dec_parse_val(av);
    LumenVal o = rt_dec_format(1, a.dig, a.len, a.scale); free(a.dig); return o;
}
LumenVal lumen_decimal_neg(LumenVal av) {
    RtDec a = rt_dec_parse_val(av);
    LumenVal o = rt_dec_format(-a.sign, a.dig, a.len, a.scale); free(a.dig); return o;
}
LumenVal lumen_decimal_to_float(LumenVal av) {
    const char *s = lumen_cstr(av);
    return lumen_from_double(s ? strtod(s, NULL) : 0.0);
}

/* ---- 3-arg range + list combinators -------------------------------------- */
void lumen_range_step_check(int64_t st) {
    if (st == 0) lumen_die("range(): step must not be zero");
}
LumenVal lumen_range_step(LumenVal lov, LumenVal hiv, LumenVal stv) {
    int64_t lo = lumen_require_int(lov, "range: lo must be int");
    int64_t hi = lumen_require_int(hiv, "range: hi must be int");
    int64_t st = lumen_require_int(stv, "range: step must be int");
    if (st == 0) lumen_die("range(): step must not be zero");
    uint64_t span = 0;
    if (st > 0 && lo < hi) span = ((uint64_t)(hi - lo) - 1) / (uint64_t)st + 1;
    else if (st < 0 && lo > hi) span = ((uint64_t)(lo - hi) - 1) / (uint64_t)(-st) + 1;
    if (span > 100000000ULL) lumen_die("range() is too large");
    LumenVal lst = lumen_list_new(0);
    if (st > 0) { for (int64_t i = lo; i < hi; i += st) lumen_list_push(lst, lumen_from_int(i)); }
    else        { for (int64_t i = lo; i > hi; i += st) lumen_list_push(lst, lumen_from_int(i)); }
    return lst;
}
static LumenList *l1_snapshot_list(LumenVal lv, const char *who, LumenVal *snap_out) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die(who);
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) { memcpy(s->items, l->items, l->len * sizeof(LumenVal)); s->len = l->len; }
    *snap_out = snap;
    return s;
}
LumenVal lumen_list_reduce(LumenVal lv, LumenVal init, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "reduce() on non-list", (LumenVal *)&snap_keep);
    LumenVal acc = init;
    for (size_t i = 0; i < s->len; i++) acc = lumen_call2(f, acc, s->items[i]);
    (void)snap_keep;
    return acc;
}
LumenVal lumen_list_flat_map(LumenVal lv, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "flat_map() on non-list", (LumenVal *)&snap_keep);
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal r = lumen_call1(f, s->items[i]);
        if (lumen_is_ptr(r) && obj_kind(r) == OBJ_LIST) {
            LumenList *sub = (LumenList *)unbox_ptr(r);
            for (size_t j = 0; j < sub->len; j++) lumen_list_push(out, sub->items[j]);
        } else {
            lumen_list_push(out, r);
        }
    }
    (void)snap_keep;
    return out;
}
LumenVal lumen_list_any(LumenVal lv, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "any() on non-list", (LumenVal *)&snap_keep);
    for (size_t i = 0; i < s->len; i++) {
        if (lumen_truthy(lumen_call1(f, s->items[i]))) { (void)snap_keep; return lumen_true(); }
    }
    (void)snap_keep;
    return lumen_false();
}
LumenVal lumen_list_all(LumenVal lv, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "all() on non-list", (LumenVal *)&snap_keep);
    for (size_t i = 0; i < s->len; i++) {
        if (!lumen_truthy(lumen_call1(f, s->items[i]))) { (void)snap_keep; return lumen_false(); }
    }
    (void)snap_keep;
    return lumen_true();
}
LumenVal lumen_list_sort_by(LumenVal lv, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "sort_by() on non-list", (LumenVal *)&snap_keep);
    if (s->len < 2) { (void)snap_keep; return lumen_nil(); }
    LumenVal keys_val = lumen_list_new((int64_t)s->len);
    LumenList *keys = (LumenList *)unbox_ptr(keys_val);
    for (size_t i = 0; i < s->len; i++) lumen_list_push(keys_val, lumen_call1(f, s->items[i]));
    /* Stable insertion-merge / insertion sort by precomputed keys. */
    for (size_t i = 1; i < s->len; i++) {
        LumenVal item = s->items[i], key = keys->items[i];
        size_t j = i;
        while (j > 0 && l1_val_cmp(keys->items[j - 1], key) > 0) {
            s->items[j] = s->items[j - 1];
            keys->items[j] = keys->items[j - 1];
            j--;
        }
        s->items[j] = item;
        keys->items[j] = key;
    }
    LumenList *orig = (LumenList *)unbox_ptr(lv);
    size_t copy_n = orig->len < s->len ? orig->len : s->len;
    if (copy_n > 0) memcpy(orig->items, s->items, copy_n * sizeof(LumenVal));
    (void)snap_keep;
    return lumen_nil();
}
LumenVal lumen_list_chunk(LumenVal lv, LumenVal nv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("chunk() on non-list");
    int64_t sz = lumen_require_int(nv, "chunk: size must be int");
    if (sz <= 0) lumen_die("chunk(): size must be > 0");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < l->len; i += (size_t)sz) {
        size_t end = i + (size_t)sz; if (end > l->len) end = l->len;
        LumenVal sub = lumen_list_new((int64_t)(end - i));
        for (size_t k = i; k < end; k++) lumen_list_push(sub, l->items[k]);
        lumen_list_push(out, sub);
    }
    return out;
}
LumenVal lumen_list_group_by(LumenVal lv, LumenVal f) {
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "group_by() on non-list", (LumenVal *)&snap_keep);
    LumenVal mp = lumen_map_new();
    for (size_t i = 0; i < s->len; i++) {
        LumenVal k = lumen_call1(f, s->items[i]);
        LumenVal grp = lumen_map_get(mp, k);
        if (lumen_is_nil(grp)) { grp = lumen_list_new(4); lumen_map_set(mp, k, grp); }
        lumen_list_push(grp, s->items[i]);
    }
    (void)snap_keep;
    return mp;
}
LumenVal lumen_list_zip(LumenVal av, LumenVal bv) {
    if (!lumen_is_ptr(av) || obj_kind(av) != OBJ_LIST) lumen_die("zip() arg 1 must be list");
    if (!lumen_is_ptr(bv) || obj_kind(bv) != OBJ_LIST) lumen_die("zip() arg 2 must be list");
    LumenList *a = (LumenList *)unbox_ptr(av), *b = (LumenList *)unbox_ptr(bv);
    size_t n = a->len < b->len ? a->len : b->len;
    LumenVal out = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, a->items[i]); lumen_list_push(pair, b->items[i]);
        lumen_list_push(out, pair);
    }
    return out;
}
LumenVal lumen_list_enumerate(LumenVal lv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("enumerate() requires a list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal out = lumen_list_new((int64_t)l->len);
    for (size_t i = 0; i < l->len; i++) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, lumen_from_int((int64_t)i)); lumen_list_push(pair, l->items[i]);
        lumen_list_push(out, pair);
    }
    return out;
}

/* ---- streaming io.*, fs.* extras, os.* extras, proc.spawn --------------- */
typedef struct { int active; FILE *fp; } LumenIoSlot;
static LumenIoSlot *lumen_io_files = NULL;
static size_t lumen_io_cap = 0;
static volatile uint32_t lumen_sig_flags[64] = {0};
static void lumen_sig_handler(int sig) {
    if (sig >= 0 && sig < 64) lumen_sig_flags[sig] = 1;
}

LumenVal lumen_io_open(LumenVal pv, LumenVal mv) {
    const char *p = lumen_cstr(pv), *m = lumen_cstr(mv);
    if (!p || !m) return lumen_from_int(0);
    char mode[8];
    snprintf(mode, sizeof(mode), "%.5s%s", m, strchr(m, 'b') ? "" : "b");
    FILE *fp = fopen(p, mode);
    if (!fp) return lumen_from_int(0);
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_io_cap; i++) { if (!lumen_io_files[i].active) { id = i; break; } }
    if (id == 0) {
        size_t old = lumen_io_cap, ncap = old == 0 ? 16 : old * 2;
        lumen_io_files = (LumenIoSlot *)realloc(lumen_io_files, ncap * sizeof(LumenIoSlot));
        memset(lumen_io_files + old, 0, (ncap - old) * sizeof(LumenIoSlot));
        lumen_io_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_io_files[id].active = 1; lumen_io_files[id].fp = fp;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static FILE *io_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "io: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_io_cap || !lumen_io_files[id].active) lumen_die("io: invalid file handle");
    return lumen_io_files[id].fp;
}
LumenVal lumen_io_read(LumenVal hv, LumenVal nv) {
    FILE *fp = io_get(hv);
    int64_t n = lumen_require_int(nv, "io.read: count must be int");
    if (n <= 0) return lumen_str_new("");
    char *buf = (char *)malloc((size_t)n + 1);
    size_t got = fread(buf, 1, (size_t)n, fp);
    LumenVal v = lumen_str_new_len(buf, got);
    free(buf); return v;
}
LumenVal lumen_io_read_bytes(LumenVal hv, LumenVal nv) {
    FILE *fp = io_get(hv);
    int64_t n = lumen_require_int(nv, "io.read_bytes: count must be int");
    LumenVal lst = lumen_list_new(0);
    if (n <= 0) return lst;
    uint8_t *buf = (uint8_t *)malloc((size_t)n);
    size_t got = fread(buf, 1, (size_t)n, fp);
    for (size_t i = 0; i < got; i++) lumen_list_push(lst, lumen_from_int(buf[i]));
    free(buf); return lst;
}
LumenVal lumen_io_read_line(LumenVal hv) {
    FILE *fp = io_get(hv);
    size_t cap = 128, len = 0; char *buf = (char *)malloc(cap);
    int c;
    while ((c = fgetc(fp)) != EOF) {
        if (len + 1 >= cap) { cap *= 2; buf = (char *)realloc(buf, cap); }
        buf[len++] = (char)c;
        if (c == '\n') break;
    }
    if (len == 0 && c == EOF) { free(buf); return lumen_nil(); }
    LumenVal v = lumen_str_new_len(buf, len); free(buf); return v;
}
LumenVal lumen_io_read_all(LumenVal hv) {
    FILE *fp = io_get(hv);
    size_t cap = 4096, len = 0; char *buf = (char *)malloc(cap);
    for (;;) {
        if (len + 4096 > cap) { cap *= 2; buf = (char *)realloc(buf, cap); }
        size_t got = fread(buf + len, 1, 4096, fp);
        len += got;
        if (got < 4096) break;
    }
    LumenVal v = lumen_str_new_len(buf, len); free(buf); return v;
}
LumenVal lumen_io_write(LumenVal hv, LumenVal dv) {
    FILE *fp = io_get(hv);
    size_t n = 0; uint8_t *d = rt_extract_bytes(dv, &n);
    size_t wr = n ? fwrite(d, 1, n, fp) : 0;
    free(d);
    return lumen_from_int((int64_t)wr);
}
LumenVal lumen_io_seek(LumenVal hv, LumenVal ov, LumenVal wv) {
    FILE *fp = io_get(hv);
    int64_t off = lumen_require_int(ov, "io.seek: offset");
    int w = (int)lumen_require_int(wv, "io.seek: whence");
    int whence = (w == 1) ? SEEK_CUR : (w == 2) ? SEEK_END : SEEK_SET;
    return lumen_bool(fseek(fp, (long)off, whence) == 0);
}
LumenVal lumen_io_tell(LumenVal hv) { return lumen_from_int((int64_t)ftell(io_get(hv))); }
LumenVal lumen_io_flush(LumenVal hv) { return lumen_bool(fflush(io_get(hv)) == 0); }
LumenVal lumen_io_close(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "io.close");
    if (id > 0 && (size_t)id < lumen_io_cap && lumen_io_files[id].active) {
        fclose(lumen_io_files[id].fp); lumen_io_files[id].fp = NULL; lumen_io_files[id].active = 0;
    }
    return lumen_nil();
}
LumenVal lumen_io_eprint(LumenVal v) {
    LumenVal s = lumen_to_str(v);
    size_t n = 0; const char *p = rt_str_ptr(s, &n);
    if (n) fwrite(p, 1, n, stderr);
    return lumen_nil();
}
LumenVal lumen_io_eprintln(LumenVal v) {
    lumen_io_eprint(v);
    fputc('\n', stderr);
    return lumen_nil();
}
LumenVal lumen_io_stdin_read(LumenVal nv) {
    int64_t n = lumen_require_int(nv, "io.stdin_read");
    if (n <= 0) return lumen_str_new("");
    char *buf = (char *)malloc((size_t)n);
    size_t got = fread(buf, 1, (size_t)n, stdin);
    LumenVal v = lumen_str_new_len(buf, got); free(buf); return v;
}
LumenVal lumen_io_isatty(LumenVal fdv) {
    int fd = (int)lumen_require_int(fdv, "io.isatty");
#ifdef _WIN32
    return lumen_bool(_isatty(fd) != 0);
#else
    return lumen_bool(isatty(fd) != 0);
#endif
}
LumenVal lumen_io_signal_trap(LumenVal sv) {
    int s = (int)lumen_require_int(sv, "io.signal_trap");
    if (s <= 0 || s >= 64) return lumen_bool(0);
    lumen_sig_flags[s] = 0;
    return lumen_bool(signal(s, lumen_sig_handler) != SIG_ERR);
}
LumenVal lumen_io_signal_poll(LumenVal sv) {
    int s = (int)lumen_require_int(sv, "io.signal_poll");
    if (s <= 0 || s >= 64) return lumen_bool(0);
    uint32_t f = lumen_sig_flags[s];
    if (f) lumen_sig_flags[s] = 0;
    return lumen_bool(f != 0);
}

/* ---- fs.* extras (glob, symlink, readlink, stat, chmod, mkstemp, flock) -- */
static int rt_glob_match(const char *pat, const char *txt) {
    while (*pat) {
        if (*pat == '*') {
            while (*pat == '*') pat++;
            if (!*pat) return 1;
            for (; *txt; txt++) if (rt_glob_match(pat, txt)) return 1;
            return rt_glob_match(pat, txt);
        } else if (*pat == '?' && *txt) {
            pat++; txt++;
        } else if (*pat == *txt) {
            pat++; txt++;
        } else return 0;
    }
    return *txt == '\0';
}
LumenVal lumen_fs_glob(LumenVal pv) {
    const char *pat = lumen_cstr(pv);
    LumenVal out = lumen_list_new(0);
    if (!pat) return out;
    const char *slash = strrchr(pat, '/');
    const char *bslash = strrchr(pat, '\\');
    if (bslash && (!slash || bslash > slash)) slash = bslash;
    char *dir = NULL;
    const char *file_pat = pat;
    if (slash) {
        size_t dl = (size_t)(slash - pat);
        dir = (char *)malloc(dl + 2);
        memcpy(dir, pat, dl ? dl : 1);
        dir[dl ? dl : 1] = '\0';
        file_pat = slash + 1;
    } else {
        dir = strdup(".");
    }
    DIR *dp = opendir(dir);
    if (dp) {
        struct dirent *ent;
        while ((ent = readdir(dp)) != NULL) {
            if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
            if (rt_glob_match(file_pat, ent->d_name)) {
                size_t pl = strlen(dir) + strlen(ent->d_name) + 4;
                char *full = (char *)malloc(pl);
                if (strcmp(dir, ".") == 0 && !slash) snprintf(full, pl, "%s", ent->d_name);
                else snprintf(full, pl, "%s/%s", dir, ent->d_name);
                lumen_list_push(out, lumen_str_new(full));
                free(full);
            }
        }
        closedir(dp);
    }
    free(dir);
    lumen_list_sort(out);
    return out;
}
LumenVal lumen_fs_symlink(LumenVal tv, LumenVal lv) {
    const char *t = lumen_cstr(tv), *l = lumen_cstr(lv);
    if (!t || !l) return lumen_bool(0);
#ifdef _WIN32
    DWORD attr = GetFileAttributesA(t);
    DWORD flags = (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY)) ? 1u : 0u;
    return lumen_bool(CreateSymbolicLinkA(l, t, flags | 2u) != 0 || CreateSymbolicLinkA(l, t, flags) != 0);
#else
    return lumen_bool(symlink(t, l) == 0);
#endif
}
LumenVal lumen_fs_readlink(LumenVal pv) {
    const char *p = lumen_cstr(pv);
    if (!p) return lumen_nil();
#ifdef _WIN32
    HANDLE h = CreateFileA(p, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) return lumen_nil();
    char buf[1024];
    DWORD n = GetFinalPathNameByHandleA(h, buf, (DWORD)sizeof(buf) - 1, 0);
    CloseHandle(h);
    if (n == 0 || n >= sizeof(buf)) return lumen_nil();
    const char *res = (strncmp(buf, "\\\\?\\", 4) == 0) ? buf + 4 : buf;
    return lumen_str_new(res);
#else
    char buf[4096]; ssize_t n = readlink(p, buf, sizeof(buf) - 1);
    if (n < 0) return lumen_nil();
    return lumen_str_new_len(buf, (size_t)n);
#endif
}
LumenVal lumen_fs_stat(LumenVal pv) {
    const char *p = lumen_cstr(pv);
    if (!p) return lumen_nil();
#ifdef _WIN32
    struct _stat64 st;
    if (_stat64(p, &st) != 0) return lumen_nil();
    DWORD attr = GetFileAttributesA(p);
    int is_sym = (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_REPARSE_POINT)) != 0;
#else
    struct stat st;
    if (lstat(p, &st) != 0) return lumen_nil();
    int is_sym = S_ISLNK(st.st_mode);
#endif
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("size"), lumen_from_int((int64_t)st.st_size));
    lumen_map_set(m, lumen_str_new("is_file"), lumen_bool((st.st_mode & S_IFMT) == S_IFREG));
    lumen_map_set(m, lumen_str_new("is_dir"), lumen_bool((st.st_mode & S_IFMT) == S_IFDIR));
    lumen_map_set(m, lumen_str_new("is_symlink"), lumen_bool(is_sym));
    lumen_map_set(m, lumen_str_new("mtime"), lumen_from_int((int64_t)st.st_mtime));
    lumen_map_set(m, lumen_str_new("mode"), lumen_from_int((int64_t)(st.st_mode & 07777)));
    return m;
}
LumenVal lumen_fs_chmod(LumenVal pv, LumenVal mv) {
    const char *p = lumen_cstr(pv);
    int m = (int)lumen_require_int(mv, "fs.chmod: mode");
    if (!p) return lumen_bool(0);
#ifdef _WIN32
    return lumen_bool(_chmod(p, (m & 0200) ? (_S_IREAD | _S_IWRITE) : _S_IREAD) == 0);
#else
    return lumen_bool(chmod(p, (mode_t)m) == 0);
#endif
}
LumenVal lumen_fs_mkstemp(LumenVal prefv) {
    const char *pref = lumen_cstr(prefv);
    if (!pref) pref = "lumen_";
    int is_abs = (pref[0] == '/' || pref[0] == '\\' ||
                  (isalpha((unsigned char)pref[0]) && pref[1] == ':'));
    LumenVal td = is_abs ? lumen_nil() : lumen_fs_temp_dir();
    const char *tdir = is_abs ? NULL : lumen_cstr(td);
    static uint64_t tmp_seq = 0;
    for (int attempt = 0; attempt < 64; attempt++) {
        uint64_t seq = ++tmp_seq;
        char path[1024];
        if (is_abs) {
            snprintf(path, sizeof(path), "%s%llu_%d.tmp", pref, (unsigned long long)seq, (int)getpid());
        } else {
            snprintf(path, sizeof(path), "%s/%s%llu_%d.tmp", tdir ? tdir : ".", pref, (unsigned long long)seq, (int)getpid());
        }
#ifdef _WIN32
        int fd = _open(path, _O_CREAT | _O_EXCL | _O_RDWR | _O_BINARY, _S_IREAD | _S_IWRITE);
        if (fd >= 0) { _close(fd); return lumen_str_new(path); }
#else
        int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
        if (fd >= 0) { close(fd); return lumen_str_new(path); }
#endif
    }
    return lumen_nil();
}
LumenVal lumen_fs_flock(LumenVal hv, LumenVal exv) {
    FILE *fp = io_get(hv);
    int excl = lumen_truthy(exv);
#ifdef _WIN32
    HANDLE h = (HANDLE)_get_osfhandle(_fileno(fp));
    OVERLAPPED ov; memset(&ov, 0, sizeof(ov));
    return lumen_bool(LockFileEx(h, excl ? LOCKFILE_EXCLUSIVE_LOCK : 0, 0, MAXDWORD, MAXDWORD, &ov) != 0);
#else
    return lumen_bool(flock(fileno(fp), excl ? LOCK_EX : LOCK_SH) == 0);
#endif
}
LumenVal lumen_fs_funlock(LumenVal hv) {
    FILE *fp = io_get(hv);
#ifdef _WIN32
    HANDLE h = (HANDLE)_get_osfhandle(_fileno(fp));
    OVERLAPPED ov; memset(&ov, 0, sizeof(ov));
    return lumen_bool(UnlockFileEx(h, 0, MAXDWORD, MAXDWORD, &ov) != 0);
#else
    return lumen_bool(flock(fileno(fp), LOCK_UN) == 0);
#endif
}

/* ---- os.* extras (chdir, environ, homedir) ------------------------------- */
LumenVal lumen_os_chdir(LumenVal pv) {
    const char *p = lumen_cstr(pv);
    if (!p) return lumen_bool(0);
#ifdef _WIN32
    return lumen_bool(SetCurrentDirectoryA(p) != 0);
#else
    return lumen_bool(chdir(p) == 0);
#endif
}
LumenVal lumen_os_environ(void) {
    LumenVal m = lumen_map_new();
#ifdef _WIN32
    char **env = _environ;
#else
    extern char **environ;
    char **env = environ;
#endif
    if (env) {
        for (size_t i = 0; env[i]; i++) {
            const char *eq = strchr(env[i], '=');
            if (!eq || eq == env[i]) continue;
            LumenVal k = lumen_str_new_len(env[i], (size_t)(eq - env[i]));
            LumenVal v = lumen_str_new(eq + 1);
            lumen_map_set(m, k, v);
        }
    }
    return m;
}
LumenVal lumen_os_homedir(void) {
#ifdef _WIN32
    const char *h = getenv("USERPROFILE");
    if (!h || !h[0]) h = getenv("HOME");
#else
    const char *h = getenv("HOME");
#endif
    return lumen_str_new(h ? h : "");
}

/* ---- proc.spawn / pipe control ------------------------------------------- */
typedef struct {
    int active;
    int done;
    int exit_code;
#ifdef _WIN32
    HANDLE proc;
    HANDLE in_w;
    HANDLE out_r;
    HANDLE err_r;
#else
    pid_t pid;
    int in_w;
    int out_r;
    int err_r;
#endif
} LumenSpawnSlot;
static LumenSpawnSlot *lumen_spawns = NULL;
static size_t lumen_spawns_cap = 0;

LumenVal lumen_proc_spawn(LumenVal cmdv, LumenVal argsv) {
    const char *cmd = lumen_cstr(cmdv);
    if (!cmd) return lumen_from_int(0);
    if (!lumen_is_ptr(argsv) || obj_kind(argsv) != OBJ_LIST) return lumen_from_int(0);
    LumenList *al = (LumenList *)unbox_ptr(argsv);
#ifdef _WIN32
    SECURITY_ATTRIBUTES sa; sa.nLength = sizeof(sa); sa.bInheritHandle = TRUE; sa.lpSecurityDescriptor = NULL;
    HANDLE in_r = NULL, in_w = NULL, out_r = NULL, out_w = NULL, err_r = NULL, err_w = NULL;
    if (!CreatePipe(&in_r, &in_w, &sa, 0)) return lumen_from_int(0);
    if (!CreatePipe(&out_r, &out_w, &sa, 0)) { CloseHandle(in_r); CloseHandle(in_w); return lumen_from_int(0); }
    if (!CreatePipe(&err_r, &err_w, &sa, 0)) { CloseHandle(in_r); CloseHandle(in_w); CloseHandle(out_r); CloseHandle(out_w); return lumen_from_int(0); }
    SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
    size_t cn = 0;
    const char *cmd_p = rt_str_ptr(cmdv, &cn);
    size_t cap = cn + 128, len = 0;
    char *cmdline = (char *)malloc(cap);
    rt_win_quote_arg(cmd_p, cn, &cmdline, &len, &cap);
    for (size_t i = 0; i < al->len; i++) {
        if (len + 2 > cap) { cap *= 2; cmdline = (char *)realloc(cmdline, cap); }
        cmdline[len++] = ' ';
        size_t an = 0;
        const char *ap = rt_str_ptr(al->items[i], &an);
        rt_win_quote_arg(ap, an, &cmdline, &len, &cap);
    }
    cmdline[len] = '\0';
    STARTUPINFOA si; memset(&si, 0, sizeof(si)); si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES; si.hStdInput = in_r; si.hStdOutput = out_w; si.hStdError = err_w;
    PROCESS_INFORMATION pi; memset(&pi, 0, sizeof(pi));
    BOOL ok = CreateProcessA(NULL, cmdline, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    free(cmdline);
    CloseHandle(in_r); CloseHandle(out_w); CloseHandle(err_w);
    if (!ok) { CloseHandle(in_w); CloseHandle(out_r); CloseHandle(err_r); return lumen_from_int(0); }
    CloseHandle(pi.hThread);
#else
    int p_in[2], p_out[2], p_err[2];
    if (pipe(p_in) != 0 || pipe(p_out) != 0 || pipe(p_err) != 0) return lumen_from_int(0);
    pid_t pid = fork();
    if (pid == 0) {
        dup2(p_in[0], STDIN_FILENO); dup2(p_out[1], STDOUT_FILENO); dup2(p_err[1], STDERR_FILENO);
        close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); close(p_err[0]); close(p_err[1]);
        char **argv = (char **)malloc((al->len + 2) * sizeof(char *));
        argv[0] = (char *)cmd;
        for (size_t i = 0; i < al->len; i++) argv[i + 1] = (char *)lumen_cstr(al->items[i]);
        argv[al->len + 1] = NULL;
        execvp(cmd, argv);
        _exit(127);
    }
    close(p_in[0]); close(p_out[1]); close(p_err[1]);
    if (pid < 0) { close(p_in[1]); close(p_out[0]); close(p_err[0]); return lumen_from_int(0); }
#endif
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_spawns_cap; i++) { if (!lumen_spawns[i].active) { id = i; break; } }
    if (id == 0) {
        size_t old = lumen_spawns_cap, ncap = old == 0 ? 16 : old * 2;
        lumen_spawns = (LumenSpawnSlot *)realloc(lumen_spawns, ncap * sizeof(LumenSpawnSlot));
        memset(lumen_spawns + old, 0, (ncap - old) * sizeof(LumenSpawnSlot));
        lumen_spawns_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_spawns[id].active = 1; lumen_spawns[id].done = 0; lumen_spawns[id].exit_code = -1;
#ifdef _WIN32
    lumen_spawns[id].proc = pi.hProcess; lumen_spawns[id].in_w = in_w; lumen_spawns[id].out_r = out_r; lumen_spawns[id].err_r = err_r;
#else
    lumen_spawns[id].pid = pid; lumen_spawns[id].in_w = p_in[1]; lumen_spawns[id].out_r = p_out[0]; lumen_spawns[id].err_r = p_err[0];
#endif
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenSpawnSlot *sp_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "proc: invalid spawn handle");
    if (id <= 0 || (size_t)id >= lumen_spawns_cap || !lumen_spawns[id].active) lumen_die("proc: invalid spawn handle");
    return &lumen_spawns[id];
}
LumenVal lumen_proc_write_stdin(LumenVal hv, LumenVal dv) {
    LumenSpawnSlot *s = sp_get(hv);
    size_t n = 0; const char *p = rt_str_ptr(dv, &n);
    if (!n) return lumen_from_int(0);
#ifdef _WIN32
    if (!s->in_w) return lumen_from_int(0);
    DWORD wr = 0; WriteFile(s->in_w, p, (DWORD)n, &wr, NULL); return lumen_from_int((int64_t)wr);
#else
    if (s->in_w < 0) return lumen_from_int(0);
    ssize_t wr = write(s->in_w, p, n); return lumen_from_int(wr < 0 ? 0 : (int64_t)wr);
#endif
}
LumenVal lumen_proc_close_stdin(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
#ifdef _WIN32
    if (s->in_w) { CloseHandle(s->in_w); s->in_w = NULL; }
#else
    if (s->in_w >= 0) { close(s->in_w); s->in_w = -1; }
#endif
    return lumen_nil();
}
static LumenVal sp_read_pipe(
#ifdef _WIN32
    HANDLE h,
#else
    int h,
#endif
    LumenVal nv) {
    int64_t n = lumen_require_int(nv, "proc: read size");
    if (n <= 0) return lumen_str_new("");
    char *buf = (char *)malloc((size_t)n);
#ifdef _WIN32
    DWORD rd = 0;
    if (!h || !ReadFile(h, buf, (DWORD)n, &rd, NULL)) { free(buf); return lumen_str_new(""); }
    LumenVal v = lumen_str_new_len(buf, (size_t)rd);
#else
    if (h < 0) { free(buf); return lumen_str_new(""); }
    ssize_t rd = read(h, buf, (size_t)n);
    LumenVal v = lumen_str_new_len(buf, rd > 0 ? (size_t)rd : 0);
#endif
    free(buf); return v;
}
LumenVal lumen_proc_read_stdout(LumenVal hv, LumenVal nv) { return sp_read_pipe(sp_get(hv)->out_r, nv); }
LumenVal lumen_proc_read_stderr(LumenVal hv, LumenVal nv) { return sp_read_pipe(sp_get(hv)->err_r, nv); }
LumenVal lumen_proc_try_wait(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
    if (s->done) return lumen_from_int(s->exit_code);
#ifdef _WIN32
    DWORD wr = WaitForSingleObject(s->proc, 0);
    if (wr == WAIT_OBJECT_0) {
        DWORD ec = 0; GetExitCodeProcess(s->proc, &ec);
        s->done = 1; s->exit_code = (int)ec;
        return lumen_from_int(s->exit_code);
    }
#else
    int st = 0;
    if (waitpid(s->pid, &st, WNOHANG) > 0) {
        s->done = 1; s->exit_code = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
        return lumen_from_int(s->exit_code);
    }
#endif
    return lumen_from_int(-1);
}
LumenVal lumen_proc_wait(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
    if (!s->done) {
#ifdef _WIN32
        WaitForSingleObject(s->proc, INFINITE);
        DWORD ec = 0; GetExitCodeProcess(s->proc, &ec);
        s->done = 1; s->exit_code = (int)ec;
#else
        int st = 0; waitpid(s->pid, &st, 0);
        s->done = 1; s->exit_code = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
#endif
    }
#ifdef _WIN32
    if (s->in_w) CloseHandle(s->in_w);
    if (s->out_r) CloseHandle(s->out_r);
    if (s->err_r) CloseHandle(s->err_r);
    if (s->proc) CloseHandle(s->proc);
#else
    if (s->in_w >= 0) close(s->in_w);
    if (s->out_r >= 0) close(s->out_r);
    if (s->err_r >= 0) close(s->err_r);
#endif
    int ec = s->exit_code; s->active = 0;
    return lumen_from_int(ec);
}
LumenVal lumen_proc_kill(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
#ifdef _WIN32
    return lumen_bool(s->proc && TerminateProcess(s->proc, 1) != 0);
#else
    return lumen_bool(kill(s->pid, SIGKILL) == 0);
#endif
}

