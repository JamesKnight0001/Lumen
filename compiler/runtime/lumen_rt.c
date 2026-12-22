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

#if !defined(_WIN32) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif

#include <stdint.h>
#include <ctype.h>
#include <inttypes.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <sys/stat.h>
#include <time.h>
#include <signal.h>
#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#elif defined(__aarch64__) || defined(_M_ARM64)
#include <arm_neon.h>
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
#include <direct.h>
#include <wchar.h>
#include <wctype.h>
#define getpid _getpid

/* Lumen text is UTF-8, but the narrow C library and Win32 functions read it in
 * the ANSI code page, which loses characters and gives files and variables
 * names that other programs do not see. The adapters below convert to UTF-16
 * and call the wide functions. Each one releases its conversion buffer before
 * it returns and none of them raises, so a caught error cannot leak one. */

/* `len` bytes of UTF-8 as NUL-terminated UTF-16. Release with free; NULL when
 * out of memory. */
static wchar_t *rt_to_wide(const char *s, size_t len, size_t *wlen) {
    if (wlen) *wlen = 0;
    if (!s || len == 0) return (wchar_t *)calloc(1, sizeof(wchar_t));
    int need = MultiByteToWideChar(CP_UTF8, 0, s, (int)len, NULL, 0);
    if (need <= 0) need = (int)len;
    wchar_t *w = (wchar_t *)calloc((size_t)need + 1, sizeof(wchar_t));
    if (!w) return NULL;
    int got = MultiByteToWideChar(CP_UTF8, 0, s, (int)len, w, need);
    w[got > 0 ? got : 0] = 0;
    if (wlen) *wlen = (size_t)(got > 0 ? got : 0);
    return w;
}
static wchar_t *lumen_wide(const char *s) { return rt_to_wide(s, s ? strlen(s) : 0, NULL); }

/* NUL-terminated UTF-16 as UTF-8. An unpaired surrogate becomes U+FFFD, or
 * fails the conversion when flags is WC_ERR_INVALID_CHARS. Release with free;
 * NULL on failure. */
static char *lumen_narrow(const wchar_t *w, DWORD flags) {
    int need = WideCharToMultiByte(CP_UTF8, flags, w, -1, NULL, 0, NULL, NULL);
    char *s = need > 0 ? (char *)malloc((size_t)need) : NULL;
    if (s) WideCharToMultiByte(CP_UTF8, flags, w, -1, s, need, NULL, NULL);
    return s;
}

#define LUMEN_WIN_PATH_FN(name, call) \
    static int name(const char *path) { \
        wchar_t *w = lumen_wide(path); \
        int rc = w ? (call) : -1; \
        free(w); \
        return rc; \
    }
LUMEN_WIN_PATH_FN(lumen_win_mkdir, _wmkdir(w))
LUMEN_WIN_PATH_FN(lumen_win_rmdir, _wrmdir(w))
LUMEN_WIN_PATH_FN(lumen_win_remove, _wremove(w))
LUMEN_WIN_PATH_FN(lumen_win_unlink, _wunlink(w))
LUMEN_WIN_PATH_FN(lumen_win_system, _wsystem(w))
LUMEN_WIN_PATH_FN(lumen_win_chdir, SetCurrentDirectoryW(w) ? 0 : -1)

static int lumen_win_chmod(const char *path, int mode) {
    wchar_t *w = lumen_wide(path);
    int rc = w ? _wchmod(w, mode) : -1;
    free(w);
    return rc;
}
static int lumen_win_open(const char *path, int flags, int mode) {
    wchar_t *w = lumen_wide(path);
    int fd = w ? _wopen(w, flags, mode) : -1;
    free(w);
    return fd;
}
static int lumen_win_rename(const char *from, const char *to) {
    wchar_t *wf = lumen_wide(from), *wt = lumen_wide(to);
    int rc = (wf && wt) ? _wrename(wf, wt) : -1;
    free(wf);
    free(wt);
    return rc;
}
static FILE *lumen_win_fopen(const char *path, const char *mode) {
    wchar_t *wp = lumen_wide(path), *wm = lumen_wide(mode);
    FILE *f = (wp && wm) ? _wfopen(wp, wm) : NULL;
    free(wp);
    free(wm);
    return f;
}
static FILE *lumen_win_popen(const char *cmd, const char *mode) {
    wchar_t *wc = lumen_wide(cmd), *wm = lumen_wide(mode);
    FILE *f = (wc && wm) ? _wpopen(wc, wm) : NULL;
    free(wc);
    free(wm);
    return f;
}
static char *lumen_win_getcwd(char *buf, int size) {
    wchar_t *w = _wgetcwd(NULL, 0);
    int n = w ? WideCharToMultiByte(CP_UTF8, 0, w, -1, buf, size, NULL, NULL) : 0;
    free(w);
    return n > 0 ? buf : NULL;
}
static HANDLE lumen_win_create_file(const char *path, DWORD access, DWORD share,
                                    DWORD disposition, DWORD flags) {
    wchar_t *w = lumen_wide(path);
    HANDLE h = w ? CreateFileW(w, access, share, NULL, disposition, flags, NULL)
                 : INVALID_HANDLE_VALUE;
    free(w);
    return h;
}
static DWORD lumen_win_file_attributes(const char *path) {
    wchar_t *w = lumen_wide(path);
    DWORD attr = w ? GetFileAttributesW(w) : INVALID_FILE_ATTRIBUTES;
    DWORD err = w ? GetLastError() : ERROR_NOT_ENOUGH_MEMORY;
    free(w);
    SetLastError(err); /* free may change it */
    return attr;
}

/* The fields of `struct stat` this file reads, with 64-bit sizes and times. */
struct lumen_win_stat { unsigned short st_mode; int64_t st_size; int64_t st_mtime; };
static int lumen_win_stat(const char *path, struct lumen_win_stat *out) {
    struct _stat64 st;
    wchar_t *w = lumen_wide(path);
    int rc = w ? _wstat64(w, &st) : -1;
    free(w);
    if (rc != 0) return -1;
    out->st_mode = st.st_mode;
    out->st_size = st.st_size;
    out->st_mtime = st.st_mtime;
    return 0;
}

#define stat lumen_win_stat
#define mkdir lumen_win_mkdir
#define rmdir lumen_win_rmdir
#define getcwd lumen_win_getcwd
#undef popen /* MinGW maps these to the narrow functions */
#undef pclose
#define popen lumen_win_popen
#define pclose _pclose
#define fopen(path, mode) lumen_win_fopen(path, mode)
#define remove(path) lumen_win_remove(path)
#define rename(from, to) lumen_win_rename(from, to)
#define system(cmd) lumen_win_system(cmd)

/* The shared directory walkers use this private Win32 adapter. A UTF-16 unit
   takes at most three bytes of UTF-8. */
struct dirent { char d_name[MAX_PATH * 3]; unsigned char d_type; };
typedef struct {
    HANDLE handle;
    WIN32_FIND_DATAW data;
    struct dirent entry;
    int first;
} DIR;
#define DT_DIR 4
#define DT_REG 8
static DIR *lumen_opendir(const char *path) {
    if (!path || !*path) return NULL;
    size_t n = strlen(path);
    char *pattern = (char *)malloc(n + 3);
    if (!pattern) return NULL;
    memcpy(pattern, path, n);
    if (path[n - 1] != '/' && path[n - 1] != 0x5c) pattern[n++] = 0x5c;
    pattern[n++] = '*'; pattern[n] = 0;
    DIR *dir = (DIR *)malloc(sizeof(DIR));
    if (!dir) { free(pattern); return NULL; }
    wchar_t *wide = lumen_wide(pattern);
    dir->handle = wide ? FindFirstFileW(wide, &dir->data) : INVALID_HANDLE_VALUE;
    free(wide);
    free(pattern);
    if (dir->handle == INVALID_HANDLE_VALUE) { free(dir); return NULL; }
    dir->first = 1;
    return dir;
}
static struct dirent *lumen_readdir(DIR *dir) {
    if (!dir) return NULL;
    if (!dir->first && !FindNextFileW(dir->handle, &dir->data)) return NULL;
    dir->first = 0;
    if (!WideCharToMultiByte(CP_UTF8, 0, dir->data.cFileName, -1, dir->entry.d_name,
                             (int)sizeof(dir->entry.d_name), NULL, NULL))
        dir->entry.d_name[0] = 0;
    dir->entry.d_type = (dir->data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ? DT_DIR : DT_REG;
    return &dir->entry;
}
static int lumen_closedir(DIR *dir) {
    if (!dir) return -1;
    int ok = FindClose(dir->handle);
    free(dir);
    return ok ? 0 : -1;
}
#define opendir lumen_opendir
#define readdir lumen_readdir
#define closedir lumen_closedir
typedef SOCKET LumenSock;
#define LUMEN_BAD_SOCK INVALID_SOCKET
#define lumen_sock_close(s) closesocket(s)
#define LUMEN_SEND_FLAGS 0
static inline int64_t lumen_sock_errno(void) { return (int64_t)WSAGetLastError(); }
#else
#include <errno.h>
#include <fcntl.h>
#include <dirent.h>
#include <unistd.h>
#include <sys/wait.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <pthread.h>
#include <sched.h>
#include <poll.h>
#include <dlfcn.h>
#include <sys/file.h>
#ifdef __linux__
#include <sys/syscall.h>
#endif
typedef int LumenSock;
#define LUMEN_BAD_SOCK (-1)
#define lumen_sock_close(s) close(s)
#ifdef MSG_NOSIGNAL
#define LUMEN_SEND_FLAGS MSG_NOSIGNAL
#else
#define LUMEN_SEND_FLAGS 0
#endif
static inline int64_t lumen_sock_errno(void) { return (int64_t)errno; }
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
static void *xrealloc(void *p, size_t n);
static void xfree(void *p);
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

/* Base address of a typed C access (`p.field`, `p[i]`, `*p`). An integer is
   the address itself; a cbuf, which is how a repr(C) struct passed or
   returned by value is held, yields its storage. Anything else is 0, so the
   access faults at address 0 like any other null pointer. */
int64_t lumen_caddr(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_CBUF) return (int64_t)(intptr_t)((LumenCBuf *)o)->data;
    }
    return lumen_to_int(v);
}

int is_int(LumenVal v);

/* Whether a variable annotated with a repr(C) struct or array holds C memory
   (an address or a cbuf) rather than an ordinary Lumen value. */
int lumen_is_c_memory(LumenVal v) {
    if (is_int(v)) return 1;
    LumenObj *o = lumen_is_ptr(v) ? (LumenObj *)unbox_ptr(v) : NULL;
    return o && o->kind == OBJ_CBUF;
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
/* Set on threads started by thread.spawn. Only they report lumen_tls_line:
   on the main thread, functions without `try` update lumen_current_line
   alone, so the thread-local copy would name a stale line. */
static LUMEN_TLS int lumen_tls_worker = 0;
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_set_line(uint32_t n) {
    lumen_tls_line = n;
    lumen_current_line = n;
}

#include <stdint.h>
#include <stddef.h>
// Win64 callee-saved state that a longjmp must restore: rbx, rbp, r12-r15,
// rdi, rsi, the caller's rsp, and the return address (8 bytes each), then
// xmm6-15 (16 bytes each). lumen_die and other callees clobber rsi/rdi/xmm,
// and the resume path (a second "return" of returns_twice setjmp) may use any
// callee-saved register — so all of them must round-trip.
typedef struct {
    void *slot[10];   // 0:rbx 1:rbp 2:r12 3:r13 4:r14 5:r15 6:rdi 7:rsi 8:rsp 9:ret
    char xmm[10][16]; // xmm6..xmm15
} LumenJmp;
#ifdef _WIN32
_Static_assert(offsetof(LumenJmp, xmm) == 80, "Win64 jump buffer XMM offset must match assembly");
_Static_assert(sizeof(LumenJmp) == 240, "Win64 jump buffer size must match saved registers");
#endif
static LUMEN_TLS LumenJmp *lumen_try_stack = NULL;
static LUMEN_TLS int lumen_try_depth = 0;
static LUMEN_TLS int *lumen_try_arena = NULL; // arena frame depth at each try entry
/* Scratch buffers that runtime functions allocate and free themselves
   (rt_extract_bytes, L2BBuf, SBuf, JBuf). A raise longjmps past their
   release, so each one is recorded here, and a catch frees those recorded
   inside its try. An entry with its low bit set came from xalloc and is
   released with xfree (which keeps the live count right); the others came
   from malloc. */
static LUMEN_TLS void **lumen_scratch = NULL;
static LUMEN_TLS int lumen_scratch_n = 0;
static LUMEN_TLS int lumen_scratch_cap = 0;
static LUMEN_TLS int *lumen_try_scratch = NULL; // scratch count at each try entry
static LUMEN_TLS uint8_t *lumen_try_cleanup = NULL; // 1 for the try of a defer
static LUMEN_TLS int lumen_try_cap = 0;
static LUMEN_TLS int arena_depth = 0;                // current arena frame depth
static LUMEN_TLS char lumen_err_buf[512];
static LUMEN_TLS LumenVal async_spawn_q = 0;
static LUMEN_TLS char lumen_callback_err_buf[512];
static LUMEN_TLS int lumen_callback_err_pending = 0;

static void lumen_die(const char *msg);

LumenVal lumen_str_new(const char *cstr);           /* NUL-terminated (FFI) */
LumenVal lumen_str_new_len(const char *p, size_t n); /* exact bytes, NUL-safe */
LumenVal lumen_str_lit(const char *p, size_t n, LumenVal *slot); /* cached literal */
const char *lumen_cstr(LumenVal v);                  /* FFI boundary: NUL-terminated */
int64_t lumen_ffi_argint(LumenVal v);
int64_t lumen_ffi_argdouble(LumenVal v);
int64_t lumen_ffi_argf32(LumenVal v);
int64_t lumen_ffi_argvar(LumenVal v);
LumenVal lumen_cbuf_new_copy(const void *src, int64_t len);
void lumen_export_struct_copy(LumenVal v, void *dst, int64_t len);
LumenVal lumen_list_from_cbytes(const void *src, int64_t count, int64_t elem_size, int64_t elem_kind);
LumenVal lumen_export_cb_wrap(void *c_fnptr, int64_t arity, int64_t float_mask, int64_t ret_kind);
LumenVal lumen_cb_register_f64(LumenVal fn);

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
#elif !defined(_WIN32) && defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
// System V AMD64 ABI: buf arrives in rdi, val in esi; callee-saved regs are rbx, rbp, r12-r15.
__attribute__((naked, noinline, returns_twice)) int lumen_setjmp(LumenJmp *buf __attribute__((unused))) {
    __asm__ volatile(
        "movq %rbx, 0(%rdi)\n\t"
        "movq %rbp, 8(%rdi)\n\t"
        "movq %r12, 16(%rdi)\n\t"
        "movq %r13, 24(%rdi)\n\t"
        "movq %r14, 32(%rdi)\n\t"
        "movq %r15, 40(%rdi)\n\t"
        "leaq 8(%rsp), %rax\n\t"
        "movq %rax, 64(%rdi)\n\t"
        "movq (%rsp), %rax\n\t"
        "movq %rax, 72(%rdi)\n\t"
        "xorl %eax, %eax\n\t"
        "ret\n\t");
}

__attribute__((naked, noinline, noreturn)) void lumen_longjmp(LumenJmp *buf __attribute__((unused)), int val __attribute__((unused))) {
    __asm__ volatile(
        "movq 72(%rdi), %r11\n\t"
        "movq 0(%rdi), %rbx\n\t"
        "movq 8(%rdi), %rbp\n\t"
        "movq 16(%rdi), %r12\n\t"
        "movq 24(%rdi), %r13\n\t"
        "movq 32(%rdi), %r14\n\t"
        "movq 40(%rdi), %r15\n\t"
        "movq 64(%rdi), %rsp\n\t"
        "movl %esi, %eax\n\t"
        "testl %eax, %eax\n\t"
        "jnz 1f\n\t"
        "movl $1, %eax\n\t"
        "1:\n\t"
        "jmp *%r11\n\t");
}
#elif !defined(_WIN32) && defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
// AAPCS64 ABI: buf in x0, val in w1; callee-saved x19-x30, sp, d8-d15 (all within 248B LumenJmp).
__attribute__((naked, noinline, returns_twice)) int lumen_setjmp(LumenJmp *buf __attribute__((unused))) {
    __asm__ volatile(
        "stp x19, x20, [x0, #0]\n\t"
        "stp x21, x22, [x0, #16]\n\t"
        "stp x23, x24, [x0, #32]\n\t"
        "stp x25, x26, [x0, #48]\n\t"
        "stp x27, x28, [x0, #64]\n\t"
        "stp x29, x30, [x0, #80]\n\t"
        "mov x2, sp\n\t"
        "str x2, [x0, #96]\n\t"
        "stp d8, d9, [x0, #104]\n\t"
        "stp d10, d11, [x0, #120]\n\t"
        "stp d12, d13, [x0, #136]\n\t"
        "stp d14, d15, [x0, #152]\n\t"
        "mov w0, #0\n\t"
        "ret\n\t");
}

__attribute__((naked, noinline, noreturn)) void lumen_longjmp(LumenJmp *buf __attribute__((unused)), int val __attribute__((unused))) {
    __asm__ volatile(
        "ldp x19, x20, [x0, #0]\n\t"
        "ldp x21, x22, [x0, #16]\n\t"
        "ldp x23, x24, [x0, #32]\n\t"
        "ldp x25, x26, [x0, #48]\n\t"
        "ldp x27, x28, [x0, #64]\n\t"
        "ldp x29, x30, [x0, #80]\n\t"
        "ldr x2, [x0, #96]\n\t"
        "mov sp, x2\n\t"
        "ldp d8, d9, [x0, #104]\n\t"
        "ldp d10, d11, [x0, #120]\n\t"
        "ldp d12, d13, [x0, #136]\n\t"
        "ldp d14, d15, [x0, #152]\n\t"
        "cmp w1, #0\n\t"
        "csinc w0, w1, wzr, ne\n\t"
        "ret\n\t");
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
        int *nsc = realloc(lumen_try_scratch, (size_t)ncap * sizeof(int));
        if (!nsc) {
            fprintf(stderr, "lumen: out of memory growing try stack\n");
            exit(1);
        }
        lumen_try_scratch = nsc;
        uint8_t *ncl = realloc(lumen_try_cleanup, (size_t)ncap);
        if (!ncl) {
            fprintf(stderr, "lumen: out of memory growing try stack\n");
            exit(1);
        }
        lumen_try_cleanup = ncl;
        lumen_try_cap = ncap;
    }
    lumen_try_arena[lumen_try_depth] = arena_depth; // remember arena frame for unwind
    lumen_try_scratch[lumen_try_depth] = lumen_scratch_n;
    lumen_try_cleanup[lumen_try_depth] = 0;
    return &lumen_try_stack[lumen_try_depth++];
}

/* lumen_try_push for the catch of a `defer` or `errdefer`, which runs the
   cleanup and raises the error again: an error that lands here records where
   it was raised (LumenErrOrigin). */
LUMEN_NOINLINE LumenJmp *lumen_try_push_cleanup(void) {
    LumenJmp *buf = lumen_try_push();
    lumen_try_cleanup[lumen_try_depth - 1] = 1;
    return buf;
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
        int keep = lumen_try_scratch[lumen_try_depth];
        while (lumen_scratch_n > keep) {
            uintptr_t e = (uintptr_t)lumen_scratch[--lumen_scratch_n];
            if (e & 1) xfree((void *)(e & ~(uintptr_t)1));
            else free((void *)e);
        }
    }
}

/* Record a malloc'd scratch buffer; release it with rt_scratch_free. */
static void *rt_scratch_add(void *p) {
    if (!p) return p;
    if ((uintptr_t)p & 1) { fprintf(stderr, "lumen: misaligned scratch buffer\n"); abort(); }
    if (lumen_scratch_n == lumen_scratch_cap) {
        int ncap = lumen_scratch_cap ? lumen_scratch_cap * 2 : 16;
        void **ns = realloc(lumen_scratch, (size_t)ncap * sizeof(void *));
        if (!ns) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
        lumen_scratch = ns;
        lumen_scratch_cap = ncap;
    }
    lumen_scratch[lumen_scratch_n++] = p;
    return p;
}

/* Find p in the scratch registry; -1 if it is not recorded. */
static int rt_scratch_find(const void *p) {
    for (int i = lumen_scratch_n - 1; i >= 0; i--)
        if (((uintptr_t)lumen_scratch[i] & ~(uintptr_t)1) == (uintptr_t)p) return i;
    return -1;
}

/* p was realloc'd to q: keep the record pointing at the live block. */
static void rt_scratch_moved(void *p, void *q) {
    int i = p ? rt_scratch_find(p) : -1;
    if (i >= 0) lumen_scratch[i] = (void *)((uintptr_t)q | ((uintptr_t)lumen_scratch[i] & 1));
}

/* Record an xalloc'd scratch buffer; release it with rt_scratch_xfree. */
static void *rt_scratch_add_counted(void *p) {
    if (!p) return p;
    rt_scratch_add(p);
    lumen_scratch[lumen_scratch_n - 1] = (void *)((uintptr_t)p | 1);
    return p;
}

/* xrealloc a recorded xalloc'd buffer (or start one from NULL). */
static void *rt_scratch_xrealloc(void *p, size_t n) {
    void *q = xrealloc(p, n);
    if (!p) rt_scratch_add_counted(q);
    else rt_scratch_moved(p, q);
    return q;
}

/* Ownership of p leaves the runtime function (returned to a caller that
   frees it, or stored in a longer-lived object): stop tracking it. */
static void *rt_scratch_forget(void *p) {
    int i = p ? rt_scratch_find(p) : -1;
    if (i >= 0) {
        memmove(&lumen_scratch[i], &lumen_scratch[i + 1],
                (size_t)(lumen_scratch_n - i - 1) * sizeof(void *));
        lumen_scratch_n--;
    }
    return p;
}

static void rt_scratch_free(void *p) {
    if (!p) return;
    free(rt_scratch_forget(p));
}

static void rt_scratch_xfree(void *p) {
    if (!p) return;
    xfree(rt_scratch_forget(p));
}

LumenVal lumen_caught_msg(void) { return lumen_str_new(lumen_err_buf); }

// Native stack trace for an uncaught runtime error. Lumen functions are named
// from the record before their entry point; other frames are left out, as
// `lumen run` shows only Lumen functions. LUMEN_BACKTRACE=full prints every
// frame as module+offset (and the name where known). With no named frame (a
// fault in top-level code) nothing is printed, as on `lumen run`. Only kernel32 is used (no dbghelp dependency).
// Set LUMEN_NO_STACKTRACE=1 to suppress.
#ifdef _WIN32
typedef USHORT(WINAPI *LumenCaptureStackBackTrace)(ULONG, ULONG, PVOID *, PULONG);
typedef PRUNTIME_FUNCTION(WINAPI *LumenLookupFunctionEntry)(DWORD64, PDWORD64, PVOID);

/* The bytes "LUMENFN1" that end the name record codegen.rs (fn_name_record)
   and llvmgen.rs (fn_name_prefix) place before a function's entry:
   [zero padding][name][u16 length][u64 magic]. */
#define LUMEN_FN_NAME_MAGIC 0x314E464E454D554CULL

static int lumen_frame_name(LumenLookupFunctionEntry lookup, void *ret, const char **name,
                            unsigned *len) {
    static HMODULE self;
    if (!self && !GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                         GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                     (LPCSTR)(void *)&lumen_frame_name, &self))
        return 0;
    DWORD64 base = 0;
    /* ret - 1: a call that ends a function returns past its last byte. */
    PRUNTIME_FUNCTION fe = lookup((DWORD64)(uintptr_t)ret - 1, &base, NULL);
    /* Read only this module's code. Code starts at least a page into the
       image, so the record bytes before an entry are mapped. */
    if (!fe || base != (DWORD64)(uintptr_t)self || fe->BeginAddress < 4096) return 0;
    const unsigned char *entry = (const unsigned char *)(uintptr_t)(base + fe->BeginAddress);
    uint64_t magic;
    memcpy(&magic, entry - 8, 8);
    if (magic != LUMEN_FN_NAME_MAGIC) return 0;
    uint16_t n;
    memcpy(&n, entry - 10, 2);
    if (n == 0 || n > 200) return 0;
    *name = (const char *)(entry - 10 - n);
    *len = n;
    return 1;
}

#define LUMEN_TRACE_FRAMES 64
/* Return addresses of the active calls, innermost first; returns how many. */
static int lumen_capture_frames(void **frames) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    if (!k32) return 0;
    LumenCaptureStackBackTrace capture =
        (LumenCaptureStackBackTrace)(void *)GetProcAddress(k32, "RtlCaptureStackBackTrace");
    return capture ? capture(0, LUMEN_TRACE_FRAMES, frames, NULL) : 0;
}

static void lumen_print_stack_trace(void **frames, int n) {
    const char *off = getenv("LUMEN_NO_STACKTRACE");
    if (off && off[0] == '1') return;
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    if (!k32 || n <= 0) return;
    LumenLookupFunctionEntry lookup =
        (LumenLookupFunctionEntry)(void *)GetProcAddress(k32, "RtlLookupFunctionEntry");
    const char *bt = getenv("LUMEN_BACKTRACE");
    int full = bt && strcmp(bt, "full") == 0;
    const char *name;
    unsigned len;
    if (!full && lookup) {
        unsigned named = 0;
        for (int i = 0; i < n && named < 16; i++) {
            if (!lumen_frame_name(lookup, frames[i], &name, &len)) continue;
            if (named == 0) fprintf(stderr, "stack trace:\n");
            fprintf(stderr, "  #%u %.*s\n", named++, (int)len, name);
        }
        return;
    }
    fprintf(stderr, "stack trace:\n");
    for (int i = 0; i < n && (full || i < 24); i++) {
        HMODULE mod = NULL;
        wchar_t wide[MAX_PATH];
        char path[MAX_PATH * 3];
        path[0] = '\0';
        int has_name = lookup && lumen_frame_name(lookup, frames[i], &name, &len);
        if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                   GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                               (LPCSTR)(uintptr_t)frames[i], &mod) &&
            mod) {
            /* Stack buffers: this can run while the heap is damaged. */
            DWORD plen = GetModuleFileNameW(mod, wide, MAX_PATH);
            wide[plen < MAX_PATH ? plen : MAX_PATH - 1] = 0;
            if (!WideCharToMultiByte(CP_UTF8, 0, wide, -1, path, (int)sizeof path, NULL, NULL))
                path[0] = '\0';
            const char *base = strrchr(path, '\\');
            base = base ? base + 1 : path;
            unsigned long long rel =
                (unsigned long long)((uintptr_t)frames[i] - (uintptr_t)mod);
            fprintf(stderr, "  #%u %p  %s+0x%llx", (unsigned)i, frames[i],
                    base[0] ? base : "?", rel);
        } else {
            fprintf(stderr, "  #%u %p", (unsigned)i, frames[i]);
        }
        if (has_name) fprintf(stderr, "  %.*s", (int)len, name);
        fputc('\n', stderr);
    }
}
#else
#if defined(__GLIBC__) || defined(__APPLE__)
#include <execinfo.h>
#define LUMEN_TRACE_FRAMES 32
static int lumen_capture_frames(void **frames) {
    return backtrace(frames, LUMEN_TRACE_FRAMES);
}
static void lumen_print_stack_trace(void **frames, int n) {
    const char *off = getenv("LUMEN_NO_STACKTRACE");
    if (off && off[0] == '1') return;
    if (n <= 0) return;
    fprintf(stderr, "stack trace:\n");
    backtrace_symbols_fd(frames, n, 2);
}
#else
#define LUMEN_TRACE_FRAMES 1
static int lumen_capture_frames(void **frames) { (void)frames; return 0; }
static void lumen_print_stack_trace(void **frames, int n) { (void)frames; (void)n; }
#endif
#endif

/* Where an error was raised. */
typedef struct {
    uint32_t line;
    int nframes;
    void *frames[LUMEN_TRACE_FRAMES];
} LumenErrOrigin;
/* Origin of the error in lumen_err_buf, when a cleanup try caught it. */
static LUMEN_TLS LumenErrOrigin lumen_err_origin;
/* Errors whose cleanup is running, newest overwriting oldest. The message
   value finds the entry: the cleanup holds it until it raises it again, so no
   newer entry can have the same value. An error pushed out by cleanups nested
   deeper than this reports the cleanup's line instead of its own. */
#define LUMEN_CLEANUP_ERRORS 8
static LUMEN_TLS struct {
    LumenVal msg;
    LumenErrOrigin origin;
} lumen_cleanup_errors[LUMEN_CLEANUP_ERRORS];
static LUMEN_TLS unsigned lumen_cleanup_next;

/* lumen_caught_msg for the catch of a `defer` or `errdefer`. */
LumenVal lumen_cleanup_msg(void) {
    LumenVal msg = lumen_str_new(lumen_err_buf);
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
    {"index out of range", 0, "valid indexes run from 0 to len(xs) - 1; compare the index with len(xs) first"},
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
static uint32_t lumen_error_line(void) {
    return (lumen_tls_worker && lumen_tls_line) ? lumen_tls_line : lumen_current_line;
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
    if (c == '\n') { s->line++; return; }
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

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn, noinline))
#endif
static void lumen_die_from(const char *msg, const LumenErrOrigin *origin) {
    // origin is where an error raised again after a cleanup came from; NULL
    // for a new error, which comes from here.
    // If we are inside a try, stash the message and longjmp back to the nearest
    // catch instead of aborting. With no active try this is a fatal error: print
    // the message (with source line if known) and exit.
    if (lumen_try_depth > 0) {

        snprintf(lumen_err_buf, sizeof(lumen_err_buf), "%s", msg);
        lumen_try_depth--;
        if (lumen_try_cleanup[lumen_try_depth]) {
            if (origin) {
                lumen_err_origin = *origin;
            } else {
                lumen_err_origin.line = lumen_error_line();
                lumen_err_origin.nframes = lumen_capture_frames(lumen_err_origin.frames);
            }
        }
        lumen_longjmp(&lumen_try_stack[lumen_try_depth], 1);
    }
    // Output printed before the fault comes first even when stdout is a pipe
    // (fully buffered) and stderr is not, as on the interpreter and VM.
    fflush(stdout);
    LumenErrOrigin here;
    if (!origin) {
        here.line = lumen_error_line();
        here.nframes = lumen_capture_frames(here.frames);
        origin = &here;
    }
    lumen_print_err_line(msg, origin->line);
    lumen_print_stack_trace((void **)origin->frames, origin->nframes);
    exit(1);
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn, noinline))
#endif
static void lumen_die(const char *msg) {
    lumen_die_from(msg, NULL);
}

LumenVal lumen_to_str(LumenVal v);

LumenVal lumen_raise(LumenVal msg) {
    LumenVal sv = lumen_to_str(msg);
    lumen_die(lumen_cstr(sv));
    return lumen_nil();
}

/* Raise the error a cleanup caught again, as it was first raised. */
LumenVal lumen_reraise(LumenVal msg) {
    const LumenErrOrigin *origin = NULL;
    for (unsigned k = 1; k <= LUMEN_CLEANUP_ERRORS && !origin; k++) {
        unsigned i = (lumen_cleanup_next - k) % LUMEN_CLEANUP_ERRORS;
        if (lumen_cleanup_errors[i].msg == msg) origin = &lumen_cleanup_errors[i].origin;
    }
    lumen_die_from(lumen_cstr(msg), origin);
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

static int lumen_double_to_int(double d, const char *what) {
    return lumen_i64_to_int(lumen_double_to_i64(d, what), what);
}

static int64_t lumen_live_allocs = 0;
static int64_t lumen_total_allocs = 0;

int64_t lumen_allocs_since_gc = 0;
static LUMEN_TLS int64_t tls_allocs_since_gc = 0;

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

/* xalloc without zeroing, for objects whose every byte the caller writes. A
   custom allocator is used as-is (it may or may not zero). */
static void *xalloc_uninit(size_t n) {
    void *p = lumen_allocator_set
                  ? lumen_allocator.alloc(lumen_allocator.ctx, n)
                  : malloc(n);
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
    if (!p) {
        /* realloc(NULL, n) allocates: count it like xalloc, so the xfree
           that releases it balances and lumen_set_allocator sees that the
           runtime has allocated. */
        __atomic_add_fetch(&lumen_live_allocs, 1, __ATOMIC_RELAXED);
        __atomic_add_fetch(&lumen_total_allocs, 1, __ATOMIC_RELAXED);
        __atomic_add_fetch(&lumen_allocs_since_gc, 1, __ATOMIC_RELAXED);
        tls_allocs_since_gc++;
    }
    return q;
}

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
    n = lumen_fmt_location(lumen_fault_msg, cap, n, lumen_error_line());
    lumen_err_put(lumen_fault_msg, n);
    lumen_print_source_line(lumen_error_line());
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

// Shared runtime initialization. `standalone` means the runtime owns the
// process (an .exe): it may put stdout in binary mode and register its exit
// reporter. A DLL must not mutate its host's stdout mode or install host-wide
// exit hooks, so it passes 0 and skips both.
static void lumen_runtime_init(void *stack_bottom, int standalone) {
    gc_is_main_thread = 1;
    gc_stack_bottom = stack_bottom;
    gc_enabled = 1;
    if (standalone) {
        lumen_install_fault_handlers();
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
    lumen_try_cleanup = NULL;
    lumen_try_depth = 0;
    lumen_try_cap = 0;
    arena_depth = 0;
    tls_allocs_since_gc = 0;
    lumen_tls_line = 0;
    lumen_tls_worker = 1;
    async_spawn_q = 0;
}

static void lumen_tls_thread_cleanup(void) {
    gc_adopt_donate_tls();
    xfree(gc_objects);
    gc_objects = NULL;
    gc_count = 0;
    gc_old = 0;
    gc_cap = 0;
    free(gc_cand);
    gc_cand = NULL;
    gc_cand_cap = 0;
    gc_cand_len = 0;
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
    free(lumen_try_cleanup);
    lumen_try_cleanup = NULL;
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

/* Every generated export wrapper brackets its work with these two calls.
   The outermost export frame on a thread is that thread's scanned stack
   bottom for the length of the call: keeping the first call's frame would
   leave a later call made from a shallower host frame unscanned, so the
   collector could free objects that call still uses. After the result has
   been converted to its C form, no Lumen value of the call is live, and the
   runtime collects if enough has been allocated; otherwise an export
   without loops never reaches a safepoint and its garbage accumulates.
   Nested exports (Lumen calls C, which calls another export) leave both
   steps to the outer call. Keying on the frame instead of a depth counter
   stays correct when an error unwinds an inner export with longjmp. */
static LUMEN_TLS void *lumen_export_outer = NULL;
static LUMEN_TLS void *lumen_export_saved_bottom = NULL;
int lumen_export_enter(void *frame) {
    int first = lumen_dll_begin(frame);
    if (!lumen_export_outer) {
        lumen_export_outer = frame;
        lumen_export_saved_bottom = gc_stack_bottom;
        // A thread that never attached has no bottom: it does not collect.
        if (gc_stack_bottom) gc_stack_bottom = frame;
    }
    return first;
}
void lumen_export_leave(void *frame) {
    if (frame != lumen_export_outer) return;
    if (gc_stack_bottom) lumen_gc_collect();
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
    LumenStr *r = str_alloc(total);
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
        if (!(o->gc_mark & 1) && o->kind == OBJ_STRUCT) {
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
/* Levenshtein distance over bytes, for "did you mean" hints. */
static size_t lumen_edit_distance(const char *a, const char *b) {
    size_t la = strlen(a), lb = strlen(b);
    if (lb > 63) return (size_t)-1;
    size_t prev[64], cur[64];
    for (size_t j = 0; j <= lb; j++) prev[j] = j;
    for (size_t i = 1; i <= la; i++) {
        cur[0] = i;
        for (size_t j = 1; j <= lb; j++) {
            size_t sub = prev[j - 1] + (a[i - 1] != b[j - 1]);
            size_t del = prev[j] + 1, ins = cur[j - 1] + 1;
            cur[j] = sub < del ? (sub < ins ? sub : ins) : (del < ins ? del : ins);
        }
        memcpy(prev, cur, (lb + 1) * sizeof(size_t));
    }
    return prev[lb];
}

/* Missing-field error worded as the interpreter and VM word it:
   struct 'P' has no field 'y'; did you mean 'x'? */
static void lumen_die_no_field(LumenStruct *s, const char *fname) {
    size_t limit = strlen(fname) <= 4 ? 1 : 2, best_d = (size_t)-1;
    const char *best = NULL;
    for (size_t i = 0; i < s->nfields; i++) {
        size_t d = lumen_edit_distance(fname, s->field_names[i]);
        if (d <= limit && (d < best_d || (d == best_d && strcmp(s->field_names[i], best) < 0))) {
            best_d = d;
            best = s->field_names[i];
        }
    }
    char b[256];
    const char *sn = s->name ? s->name : "?";
    if (best) snprintf(b, sizeof b, "struct '%s' has no field '%s'; did you mean '%s'?", sn, fname, best);
    else snprintf(b, sizeof b, "struct '%s' has no field '%s'", sn, fname);
    lumen_die(b);
}
/* `.field` on a value that is not a struct: worded as the interpreter and
   VM word it. Reading the value as a struct would follow garbage. */
static void lumen_die_not_struct(const char *verb, LumenVal sv, const char *fname) {
    char msg[200];
    const char *r = lumen_cstr(lumen_to_str(sv));
    snprintf(msg, sizeof msg, "cannot %s field '%s' on %.120s", verb, fname, r);
    lumen_die(msg);
}
static inline LumenStruct *lumen_as_struct(const char *verb, LumenVal sv, const char *fname) {
    if (!lumen_is_ptr(sv) || ((LumenObj *)unbox_ptr(sv))->kind != OBJ_STRUCT)
        lumen_die_not_struct(verb, sv, fname);
    return unbox_ptr(sv);
}
void lumen_struct_set(LumenVal sv, const char *fname, LumenVal v) {
    LumenStruct *s = lumen_as_struct("set", sv, fname);
    int i = field_index(s, fname);
    if (i < 0) lumen_die_no_field(s, fname);
    s->field_vals[i] = v;
}
LumenVal lumen_struct_get(LumenVal sv, const char *fname) {
    LumenStruct *s = lumen_as_struct("read", sv, fname);
    int i = field_index(s, fname);
    if (i < 0) lumen_die_no_field(s, fname);
    return s->field_vals[i];
}
/* Field access with the compiler's guess at the field's position (every
   struct declaring the field puts it there). A hit is one compare of the
   interned name pointer; anything else takes the general path. */
LumenVal lumen_struct_get_at(LumenVal sv, const char *fname, int64_t idx) {
    if (lumen_is_ptr(sv)) {
        LumenStruct *s = unbox_ptr(sv);
        if (s->kind == OBJ_STRUCT && (uint64_t)idx < s->nfields && s->field_names[idx] == fname)
            return s->field_vals[idx];
    }
    return lumen_struct_get(sv, fname);
}
void lumen_struct_set_at(LumenVal sv, const char *fname, int64_t idx, LumenVal v) {
    if (lumen_is_ptr(sv)) {
        LumenStruct *s = unbox_ptr(sv);
        if (s->kind == OBJ_STRUCT && (uint64_t)idx < s->nfields && s->field_names[idx] == fname) {
            s->field_vals[idx] = v;
            return;
        }
    }
    lumen_struct_set(sv, fname, v);
}

static double as_num(LumenVal v) {
    if (v == LUMEN_CANON_NAN) return lumen_to_double(v); // canonical NaN reads as a double
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v))    return (double)lumen_to_int(v);
    lumen_die("arithmetic on non-number");
}
/* An operand of binary operator `op` (named as the interpreter's BinOp
   prints it): the error text matches the VM and interpreter (LANG-38). */
static double as_num_op(LumenVal v, const char *op) {
    if (v == LUMEN_CANON_NAN || is_double(v)) return lumen_to_double(v);
    if (is_int(v)) return (double)lumen_to_int(v);
    char msg[64];
    snprintf(msg, sizeof msg, "unsupported operands for %s", op);
    lumen_die(msg);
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
    return lumen_from_double(as_num_op(a, "Add") + as_num_op(b, "Add"));
}
LumenVal lumen_sub(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SUB);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_sub(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num_op(a, "Sub") - as_num_op(b, "Sub"));
}
LumenVal lumen_mul(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MUL);
        if (fn) return ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_mul(lumen_to_int(a), lumen_to_int(b)));
    return lumen_from_double(as_num_op(a, "Mul") * as_num_op(b, "Mul"));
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
    return lumen_from_double(pow(as_num_op(a, "Pow"), as_num_op(b, "Pow")));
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
    return lumen_from_double(as_num_op(a, "Div") / as_num_op(b, "Div"));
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
    return lumen_from_double(floor(as_num_op(a, "FloorDiv") / as_num_op(b, "FloorDiv")));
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
    double bb = as_num_op(b, "Mod");
    return lumen_from_double(fmod(as_num_op(a, "Mod"), bb));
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

static int num_cmp_op(LumenVal a, LumenVal b, const char *op);
static int num_cmp(LumenVal a, LumenVal b) { return num_cmp_op(a, b, NULL); }
/* Three-way compare for `<`, `<=`, `>`, `>=`; `op` names the operator in
   the error (NULL keeps the generic message, as list sorting reports). */
static int num_cmp_op(LumenVal a, LumenVal b, const char *op) {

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
    double x = op ? as_num_op(a, op) : as_num(a), y = op ? as_num_op(b, op) : as_num(b);
    return x < y ? -1 : (x > y ? 1 : 0);
}
int lumen_truthy(LumenVal v);

LumenVal lumen_lt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LT);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
    }
    return lumen_bool(num_cmp_op(a, b, "Lt") < 0);
}
LumenVal lumen_le(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LE);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(b, a)));
    }
    return lumen_bool(num_cmp_op(a, b, "Le") <= 0);
}
LumenVal lumen_gt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GT);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(b, a)));
    }
    return lumen_bool(num_cmp_op(a, b, "Gt") > 0);
}
LumenVal lumen_ge(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GE);
        if (fn) return lumen_bool(lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))fn)(a, b)));
        void *lt_fn = lumen_find_op(a, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(((LumenVal (*)(LumenVal, LumenVal))lt_fn)(a, b)));
    }
    return lumen_bool(num_cmp_op(a, b, "Ge") >= 0);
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
    lumen_die("condition must be a bool (Lumen has strict truthiness)");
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
        // Lists, maps, structs, functions, and buffers compare by identity:
        // the same object matched the pointer check above, and distinct
        // objects are unequal. The interpreter's values_eq does the same.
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

#define LUMEN_FLOAT_BUF 400

/* Generated by gen_tables.py small: Ryu small power-of-5 tables. */
static const uint64_t LUMEN_POW5_TABLE[26] = {
  1u, 5u, 25u, 125u, 625u, 3125u, 15625u, 78125u, 390625u, 1953125u, 9765625u, 48828125u, 244140625u, 1220703125u, 6103515625u, 30517578125u, 152587890625u, 762939453125u, 3814697265625u, 19073486328125u, 95367431640625u, 476837158203125u, 2384185791015625u, 11920928955078125u, 59604644775390625u, 298023223876953125u
};
static const uint64_t LUMEN_POW5_SPLIT2[13][2] = {
  { 0u, 1152921504606846976u },
  { 0u, 1490116119384765625u },
  { 1032610780636961552u, 1925929944387235853u },
  { 7910200175544436838u, 1244603055572228341u },
  { 16941905809032713930u, 1608611746708759036u },
  { 13024893955298202172u, 2079081953128979843u },
  { 6607496772837067824u, 1343575221513417750u },
  { 17332926989895652603u, 1736530273035216783u },
  { 13037379183483547984u, 2244412773384604712u },
  { 1605989338741628675u, 1450417759929778918u },
  { 9630225068416591280u, 1874621017369538693u },
  { 665883850346957067u, 1211445438634777304u },
  { 14931890668723713708u, 1565756531257009982u },
};
static const uint64_t LUMEN_POW5_INV_SPLIT2[15][2] = {
  { 1u, 2305843009213693952u },
  { 5955668970331000884u, 1784059615882449851u },
  { 8982663654677661702u, 1380349269358112757u },
  { 7286864317269821294u, 2135987035920910082u },
  { 7005857020398200553u, 1652639921975621497u },
  { 17965325103354776697u, 1278668206209430417u },
  { 8928596168509315048u, 1978643211784836272u },
  { 10075671573058298858u, 1530901034580419511u },
  { 597001226353042382u, 1184477304306571148u },
  { 1527430471115325346u, 1832889850782397517u },
  { 12533209867169019542u, 1418129833677084982u },
  { 5577825024675947042u, 2194449627517475473u },
  { 11006974540203867551u, 1697873161311732311u },
  { 10313493231639821582u, 1313665730009899186u },
  { 12701016819766672773u, 2032799256770390445u },
};
static const uint32_t LUMEN_POW5_CORR[21] = {
  0u, 0u, 0u, 0u, 1073741824u, 1500076437u, 1431590229u, 1448432917u, 1091896580u, 1079333904u, 1146442053u, 1146111296u, 1163220304u, 1073758208u, 2521039936u, 1431721317u, 1413824581u, 1075134801u, 1431671125u, 1363170645u, 261u
};
static const uint32_t LUMEN_POW5_INV_CORR[22] = {
  2863307433u, 1431743066u, 626349397u, 1435851097u, 2590401881u, 2590681770u, 1430608294u, 1364874580u, 1431655764u, 1767201430u, 1432000937u, 2858768025u, 2791925161u, 2526385493u, 1448432998u, 1435916885u, 2863049045u, 1521134250u, 2845141334u, 2505659733u, 1448695141u, 1621u
};

/* ---- shortest digits (Ryu, Adams 2018), ties rounded up like Rust ---- */

static inline uint32_t lumen_pow5bits(int32_t e) { return (uint32_t)(((uint32_t)e * 1217359u) >> 19) + 1u; }
static inline uint32_t lumen_log10_pow2(int32_t e) { return ((uint32_t)e * 78913u) >> 18; }
static inline uint32_t lumen_log10_pow5(int32_t e) { return ((uint32_t)e * 732923u) >> 20; }

static inline uint32_t lumen_pow5_factor(uint64_t v) {
    uint32_t n = 0;
    while (v % 5 == 0) { v /= 5; n++; }
    return n;
}

static inline uint64_t lumen_mul_shift64(uint64_t m, const uint64_t *mul, int32_t j) {
    unsigned __int128 b0 = (unsigned __int128)m * mul[0];
    unsigned __int128 b2 = (unsigned __int128)m * mul[1];
    return (uint64_t)(((b0 >> 64) + b2) >> (j - 64));
}


/* Entry i of Ryu's 128-bit power-of-5 table (inverse != 0: the inverse
   table), from an anchor every 26 entries times a 64-bit power of 5 plus
   a stored correction, so the full 10.7 KB tables are not linked in. */
static inline void lumen_pow5_entry(uint32_t i, int inverse, uint64_t r[2]) {
    uint32_t base = inverse ? (i + 25) / 26 : i / 26;
    uint32_t off = inverse ? 26 * base - i : i - 26 * base;
    const uint64_t *a = inverse ? LUMEN_POW5_INV_SPLIT2[base] : LUMEN_POW5_SPLIT2[base];
    uint64_t m = LUMEN_POW5_TABLE[off];
    unsigned __int128 b0 = (unsigned __int128)m * a[0];
    unsigned __int128 b2 = (unsigned __int128)m * a[1];
    unsigned __int128 hi = b2 + (b0 >> 64);          /* product >> 64 */
    uint32_t delta = inverse ? lumen_pow5bits((int32_t)(26 * base)) - lumen_pow5bits((int32_t)i)
                             : lumen_pow5bits((int32_t)i) - lumen_pow5bits((int32_t)(26 * base));
    unsigned __int128 v = delta == 0 ? (hi << 64) | (uint64_t)b0
                                     : (hi << (64 - delta)) | ((uint64_t)b0 >> delta);
    const uint32_t *corr = inverse ? LUMEN_POW5_INV_CORR : LUMEN_POW5_CORR;
    uint32_t c = (corr[i / 16] >> (2 * (i % 16))) & 3;
    v += c;
    if (inverse) v -= 1;
    r[0] = (uint64_t)v;
    r[1] = (uint64_t)(v >> 64);
}

/* Writes the shortest decimal digits of a finite, nonzero |d| into dig
   (no terminator) and returns their count; *exp10 is the power of ten of
   the last digit. */
static int lumen_shortest_digits(double d, char *dig, int32_t *exp10) {
    uint64_t bits; memcpy(&bits, &d, 8);
    uint64_t ieee_m = bits & ((1ull << 52) - 1);
    uint32_t ieee_e = (uint32_t)((bits >> 52) & 0x7ff);
    int32_t e2; uint64_t m2;
    if (ieee_e == 0) { e2 = 1 - 1023 - 52 - 2; m2 = ieee_m; }
    else { e2 = (int32_t)ieee_e - 1023 - 52 - 2; m2 = (1ull << 52) | ieee_m; }
    int accept = (m2 & 1) == 0;
    uint64_t mv = 4 * m2;
    uint32_t mm_shift = ieee_m != 0 || ieee_e <= 1;
    uint64_t vr, vp, vm; int32_t e10;
    int vm_tz = 0, vr_tz = 0;
    uint64_t pw[2];
    if (e2 >= 0) {
        uint32_t q = lumen_log10_pow2(e2) - (e2 > 3);
        e10 = (int32_t)q;
        int32_t k = 125 + (int32_t)lumen_pow5bits((int32_t)q) - 1;
        int32_t i = -e2 + (int32_t)q + k;
        lumen_pow5_entry(q, 1, pw);
        vr = lumen_mul_shift64(4 * m2, pw, i);
        vp = lumen_mul_shift64(4 * m2 + 2, pw, i);
        vm = lumen_mul_shift64(4 * m2 - 1 - mm_shift, pw, i);
        if (q <= 21) {
            if (mv % 5 == 0) vr_tz = lumen_pow5_factor(mv) >= q;
            else if (accept) vm_tz = lumen_pow5_factor(mv - 1 - mm_shift) >= q;
            else vp -= lumen_pow5_factor(mv + 2) >= q;
        }
    } else {
        uint32_t q = lumen_log10_pow5(-e2) - (-e2 > 1);
        e10 = (int32_t)q + e2;
        int32_t i = -e2 - (int32_t)q;
        int32_t k = (int32_t)lumen_pow5bits(i) - 125;
        int32_t j = (int32_t)q - k;
        lumen_pow5_entry((uint32_t)i, 0, pw);
        vr = lumen_mul_shift64(4 * m2, pw, j);
        vp = lumen_mul_shift64(4 * m2 + 2, pw, j);
        vm = lumen_mul_shift64(4 * m2 - 1 - mm_shift, pw, j);
        if (q <= 1) {
            vr_tz = 1;
            if (accept) vm_tz = mm_shift == 1;
            else --vp;
        } else if (q < 63) {
            vr_tz = (mv & ((1ull << q) - 1)) == 0;
        }
    }
    int32_t removed = 0; uint32_t last = 0; uint64_t out;
    if (vm_tz || vr_tz) {
        for (;;) {
            uint64_t vpd = vp / 10, vmd = vm / 10;
            if (vpd <= vmd) break;
            vm_tz &= vm % 10 == 0;
            vr_tz &= last == 0;
            last = (uint32_t)(vr % 10);
            vr /= 10; vp = vpd; vm = vmd; removed++;
        }
        if (vm_tz) {
            for (;;) {
                if (vm % 10 != 0) break;
                vr_tz &= last == 0;
                last = (uint32_t)(vr % 10);
                vr /= 10; vp /= 10; vm /= 10; removed++;
            }
        }
        /* No round-half-even step: an exact tie rounds up, as Rust does. */
        out = vr + ((vr == vm && (!accept || !vm_tz)) || last >= 5);
    } else {
        int up = 0;
        uint64_t vpd = vp / 100, vmd = vm / 100;
        if (vpd > vmd) {
            uint64_t vrd = vr / 100;
            up = vr - 100 * vrd >= 50;
            vr = vrd; vp = vpd; vm = vmd; removed += 2;
        }
        for (;;) {
            vpd = vp / 10; vmd = vm / 10;
            if (vpd <= vmd) break;
            uint64_t vrd = vr / 10;
            up = vr - 10 * vrd >= 5;
            vr = vrd; vp = vpd; vm = vmd; removed++;
        }
        out = vr + (vr == vm || up);
    }
    char tmp[24]; int n = 0;
    do { tmp[n++] = (char)('0' + out % 10); out /= 10; } while (out);
    for (int i = 0; i < n; i++) dig[i] = tmp[n - 1 - i];
    *exp10 = e10 + removed;
    return n;
}

/* Rust's `{}`, which the interpreter and VM print: an integral value with
   ".0", otherwise the shortest digits that read back as the same double
   (a tie at the last digit rounds up), written out positionally and never
   with an exponent. `cap` must hold LUMEN_FLOAT_BUF bytes for the longest
   values (1.8e308 has 309 integer digits; 5e-324 has 324 decimals).

   The digits come from Ryu (Adams 2018) without its round-half-even step.
   The power-of-5 tables are the small form: an anchor every 26 entries,
   rebuilt exactly by lumen_pow5_entry. Generated by
   plan/workbench/investigations/language-gaps/fuzz/gen_tables.py, and
   checked against Rust on 2,000,028 doubles. */
static void fmt_double(double d, char *out, size_t cap) {
    if (d != d) { snprintf(out, cap, "NaN"); return; }
    if (isinf(d)) { snprintf(out, cap, d < 0 ? "-inf" : "inf"); return; }
    if (floor(d) == d) {
        if (fabs(d) < 9.2e18) { snprintf(out, cap, "%lld.0", (long long)d); if (d == 0 && signbit(d)) snprintf(out, cap, "-0.0"); }
        else snprintf(out, cap, "%.1f", d);
        return;
    }
    char dig[24]; int32_t e;
    int nd = lumen_shortest_digits(d, dig, &e);
    int ex = e + nd - 1;
    while (nd > 1 && dig[nd - 1] == '0') nd--;
    size_t o = 0;
#define LUMEN_PUT(ch) do { if (o + 1 < cap) out[o++] = (ch); } while (0)
    if (d < 0) LUMEN_PUT('-');
    if (ex < 0) {
        LUMEN_PUT('0'); LUMEN_PUT('.');
        for (int i = 0; i < -ex - 1; i++) LUMEN_PUT('0');
        for (int i = 0; i < nd; i++) LUMEN_PUT(dig[i]);
    } else {
        for (int i = 0; i <= ex; i++) LUMEN_PUT(i < nd ? dig[i] : '0');
        LUMEN_PUT('.');
        if (nd > ex + 1) { for (int i = ex + 1; i < nd; i++) LUMEN_PUT(dig[i]); }
        else LUMEN_PUT('0');
    }
#undef LUMEN_PUT
    out[o] = 0;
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
        char nb[LUMEN_FLOAT_BUF];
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
        b->p = rt_scratch_xrealloc(b->p, b->cap);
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
    char nb[LUMEN_FLOAT_BUF];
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
    rt_scratch_xfree(b.p);
    return r;
}

LumenVal lumen_to_str(LumenVal v) {
    char buf[512];
    if (is_double(v) || v == LUMEN_CANON_NAN) {
        fmt_double(lumen_to_double(v), buf, sizeof buf);
    } else if (is_int(v)) {
        /* Digits by hand: snprintf dominated int-to-string in f-strings
           (PERF-07). The unsigned magnitude also covers INT64_MIN. */
        int64_t n = lumen_to_int(v);
        uint64_t m = n < 0 ? (uint64_t)0 - (uint64_t)n : (uint64_t)n;
        char *end = buf + 24, *p = end;
        do { *--p = (char)('0' + (int)(m % 10)); m /= 10; } while (m);
        if (n < 0) *--p = '-';
        return lumen_str_new_len(p, (size_t)(end - p));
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

/* Text accepted by int() and float(), matching the interpreter and VM (Rust's
   str::trim then parse): surrounding whitespace is ignored and the rest must
   be a whole number, so "abc", "" and "12abc" raise instead of reading as 0
   or 12. */
static int rt_num_space(char c) { return c == ' ' || (c >= '\t' && c <= '\r'); }
static void rt_num_trim(const char *p, size_t n, const char **b, const char **e) {
    const char *x = p, *y = p + n;
    while (x < y && rt_num_space(*x)) x++;
    while (y > x && rt_num_space(y[-1])) y--;
    *b = x; *e = y;
}
static int rt_parse_i64(const char *p, size_t n, int64_t *out) {
    const char *b, *e;
    rt_num_trim(p, n, &b, &e);
    int neg = 0;
    if (b < e && (*b == '+' || *b == '-')) neg = (*b++ == '-');
    if (b == e) return 0;
    uint64_t limit = neg ? (uint64_t)INT64_MAX + 1 : (uint64_t)INT64_MAX, acc = 0;
    for (; b < e; b++) {
        if (*b < '0' || *b > '9') return 0;
        uint64_t d = (uint64_t)(*b - '0');
        if (acc > (limit - d) / 10) return 0; /* out of range */
        acc = acc * 10 + d;
    }
    *out = neg ? (int64_t)(0 - acc) : (int64_t)acc;
    return 1;
}
static int rt_word_ci(const char *b, const char *e, const char *w) {
    size_t n = strlen(w);
    if ((size_t)(e - b) != n) return 0;
    for (size_t i = 0; i < n; i++) {
        char c = b[i];
        if (c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
        if (c != w[i]) return 0;
    }
    return 1;
}
static int rt_parse_f64(const char *p, size_t n, double *out) {
    const char *b, *e;
    rt_num_trim(p, n, &b, &e);
    const char *s = b;
    int neg = 0;
    if (s < e && (*s == '+' || *s == '-')) neg = (*s++ == '-');
    if (rt_word_ci(s, e, "inf") || rt_word_ci(s, e, "infinity")) { *out = neg ? -INFINITY : INFINITY; return 1; }
    if (rt_word_ci(s, e, "nan")) { *out = NAN; return 1; }
    const char *q = s;
    size_t digits = 0;
    while (q < e && *q >= '0' && *q <= '9') { q++; digits++; }
    if (q < e && *q == '.') { q++; while (q < e && *q >= '0' && *q <= '9') { q++; digits++; } }
    if (!digits) return 0;
    if (q < e && (*q == 'e' || *q == 'E')) {
        q++;
        if (q < e && (*q == '+' || *q == '-')) q++;
        size_t ed = 0;
        while (q < e && *q >= '0' && *q <= '9') { q++; ed++; }
        if (!ed) return 0;
    }
    if (q != e) return 0;
    char small[64];
    size_t len = (size_t)(e - b);
    char *buf = len < sizeof small ? small : malloc(len + 1);
    if (!buf) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    memcpy(buf, b, len);
    buf[len] = 0;
    *out = strtod(buf, NULL);
    if (buf != small) free(buf);
    return 1;
}

LumenVal lumen_to_int_val(LumenVal v) {
    if (is_int(v)) return v;
    // is_double() excludes the canonical NaN (it shares the QNAN tag space),
    // so we accept it explicitly and route via the saturating helper (NaN→0).
    if (is_double(v) || v == LUMEN_CANON_NAN)
        return lumen_from_int(lumen_double_to_i64_sat(lumen_to_double(v)));
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            int64_t r;
            if (!rt_parse_i64(((LumenStr *)o)->data, ((LumenStr *)o)->len, &r)) lumen_die("int() parse error");
            return lumen_from_int(r);
        }
    }
    lumen_die("int() bad arg");
}
LumenVal lumen_to_float_val(LumenVal v) {
    if (is_double(v)) return v;
    if (is_int(v)) return lumen_from_double((double)lumen_to_int(v));
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            double r;
            if (!rt_parse_f64(((LumenStr *)o)->data, ((LumenStr *)o)->len, &r)) lumen_die("float() parse error");
            return lumen_from_double(r);
        }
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
    if ((((LumenObj *)unbox_ptr(v))->gc_mark & ~1) != gc_tag()) lumen_die("export: handle value is not a live managed object");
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

static uint32_t cffi_utf8_next(const uint8_t *bytes, size_t len, size_t *offset) {
    size_t i = *offset;
    if (i >= len) lumen_die("cffi.utf16_buf: truncated UTF-8");
    uint8_t a = bytes[i++];
    uint32_t cp;
    size_t tail;
    if (a < 0x80) { cp = a; tail = 0; }
    else if (a >= 0xC2 && a <= 0xDF) { cp = a & 0x1F; tail = 1; }
    else if (a >= 0xE0 && a <= 0xEF) { cp = a & 0x0F; tail = 2; }
    else if (a >= 0xF0 && a <= 0xF4) { cp = a & 0x07; tail = 3; }
    else lumen_die("cffi.utf16_buf: invalid UTF-8");
    if (tail > len - i) lumen_die("cffi.utf16_buf: truncated UTF-8");
    for (size_t n = 0; n < tail; n++) {
        uint8_t b = bytes[i++];
        if ((b & 0xC0) != 0x80) lumen_die("cffi.utf16_buf: invalid UTF-8");
        if (n == 0 && ((a == 0xE0 && b < 0xA0) || (a == 0xED && b >= 0xA0) ||
                       (a == 0xF0 && b < 0x90) || (a == 0xF4 && b >= 0x90)))
            lumen_die("cffi.utf16_buf: invalid UTF-8");
        cp = (cp << 6) | (b & 0x3F);
    }
    if (cp == 0) lumen_die("cffi.utf16_buf: string contains an interior NUL");
    *offset = i;
    return cp;
}

static void cffi_put_utf8(uint8_t *out, size_t *len, uint32_t cp) {
    if (cp < 0x80) out[(*len)++] = (uint8_t)cp;
    else if (cp < 0x800) {
        out[(*len)++] = (uint8_t)(0xC0 | (cp >> 6));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    } else if (cp < 0x10000) {
        out[(*len)++] = (uint8_t)(0xE0 | (cp >> 12));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    } else {
        out[(*len)++] = (uint8_t)(0xF0 | (cp >> 18));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    }
}

LumenVal lumen_cffi_utf16_buf(LumenVal value) {
    if (!lumen_is_ptr(value) || ((LumenObj *)unbox_ptr(value))->kind != OBJ_STR)
        lumen_die("cffi.utf16_buf: expected a string");
    LumenStr *string = (LumenStr *)unbox_ptr(value);
    size_t offset = 0, units = 0;
    while (offset < string->len) {
        uint32_t cp = cffi_utf8_next((const uint8_t *)string->data, string->len, &offset);
        size_t add = cp > 0xFFFF ? 2 : 1;
        if (units > (SIZE_MAX - 2) / 2 - add) lumen_die("cffi.utf16_buf: string is too large");
        units += add;
    }
    size_t byte_len = units * 2 + 2;
    LumenVal buffer_value = lumen_cbuf(lumen_from_int((int64_t)byte_len));
    LumenCBuf *buffer = as_cbuf(buffer_value, "utf16_buf");
    offset = 0;
    size_t write = 0;
    while (offset < string->len) {
        uint32_t cp = cffi_utf8_next((const uint8_t *)string->data, string->len, &offset);
        if (cp <= 0xFFFF) {
            uint16_t unit = (uint16_t)cp;
            buffer->data[write++] = (uint8_t)unit;
            buffer->data[write++] = (uint8_t)(unit >> 8);
        } else {
            cp -= 0x10000;
            uint16_t high = (uint16_t)(0xD800 | (cp >> 10));
            uint16_t low = (uint16_t)(0xDC00 | (cp & 0x3FF));
            buffer->data[write++] = (uint8_t)high;
            buffer->data[write++] = (uint8_t)(high >> 8);
            buffer->data[write++] = (uint8_t)low;
            buffer->data[write++] = (uint8_t)(low >> 8);
        }
    }
    buffer->data[write++] = 0;
    buffer->data[write] = 0;
    return buffer_value;
}

LumenVal lumen_cffi_utf16_read(LumenVal value) {
    LumenCBuf *buffer = as_cbuf(value, "cffi.utf16_read");
    if (buffer->len % 2 != 0) lumen_die("cffi.utf16_read: buffer size must be even");
    size_t units = buffer->len / 2, count = 0;
    int terminated = 0;
    while (count < units) {
        uint16_t u = (uint16_t)buffer->data[count * 2] | (uint16_t)((uint16_t)buffer->data[count * 2 + 1] << 8);
        if (u == 0) { terminated = 1; break; }
        count++;
    }
    if (!terminated) lumen_die("cffi.utf16_read: missing NUL terminator");
    if (count > (SIZE_MAX - 1) / 3) lumen_die("cffi.utf16_read: string is too large");
    size_t capacity = count * 3 + 1, output_len = 0;
    uint8_t *output = xalloc(capacity);
    for (size_t i = 0; i < count; i++) {
        uint16_t u = (uint16_t)buffer->data[i * 2] | (uint16_t)((uint16_t)buffer->data[i * 2 + 1] << 8);
        uint32_t cp;
        if (u >= 0xD800 && u <= 0xDBFF) {
            if (++i >= count) { xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence"); }
            uint16_t low = (uint16_t)buffer->data[i * 2] | (uint16_t)((uint16_t)buffer->data[i * 2 + 1] << 8);
            if (low < 0xDC00 || low > 0xDFFF) { xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence"); }
            cp = 0x10000 + (((uint32_t)u - 0xD800) << 10) + ((uint32_t)low - 0xDC00);
        } else if (u >= 0xDC00 && u <= 0xDFFF) {
            xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence");
        } else {
            cp = u;
        }
        cffi_put_utf8(output, &output_len, cp);
    }
    LumenVal result = lumen_str_new_len((const char *)output, output_len);
    xfree(output);
    return result;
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
LumenVal lumen_peek_i16(LumenVal addr_v) {
    int16_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint(addr_v), 2);
    return lumen_from_int((int64_t)x);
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
    xfree(names);
    return list;
}

/* A copy of an environment variable as UTF-8, or NULL when it is not set.
   Release with free. */
static char *rt_getenv_dup(const char *name) {
#ifdef _WIN32
    wchar_t *key = lumen_wide(name), *val = NULL;
    char *out = NULL;
    DWORD cap = 256;
    while (key) {
        wchar_t *grown = (wchar_t *)realloc(val, cap * sizeof(wchar_t));
        if (!grown) break;
        val = grown;
        SetLastError(ERROR_SUCCESS);
        DWORD n = GetEnvironmentVariableW(key, val, cap);
        if (n == 0 && GetLastError() != ERROR_SUCCESS) break;
        if (n < cap) {
            out = lumen_narrow(val, WC_ERR_INVALID_CHARS);
            break;
        }
        cap = n + 1; /* too small: n is the size it needs */
    }
    free(key);
    free(val);
    return out;
#else
    const char *v = getenv(name);
    return v ? strdup(v) : NULL;
#endif
}

/* A Lumen string from a malloc'd C string, which it releases, also when the
   allocation raises. */
static LumenVal rt_str_take(char *s) {
    rt_scratch_add(s);
    LumenVal v = lumen_str_new(s);
    rt_scratch_free(s);
    return v;
}

LumenVal lumen_os_getenv(LumenVal name) {
    char *v = rt_getenv_dup(lumen_cstr(name));
    return v ? rt_str_take(v) : lumen_nil();
}

LumenVal lumen_os_setenv(LumenVal name, LumenVal val) {
    const char *k = lumen_cstr(name);
    const char *v = lumen_cstr(val);
#ifdef _WIN32
    if (!*k || strchr(k, '=')) return lumen_false();
    wchar_t *wk = lumen_wide(k), *wv = lumen_wide(v);
    int ok = 0;
    if (wk && wv) {
        /* The C library keeps its own copy, which C code in this process reads.
           It takes an empty value as a removal, so the process environment is
           set last. */
        _wputenv_s(wk, wv);
        ok = SetEnvironmentVariableW(wk, wv) != 0;
    }
    free(wk);
    free(wv);
    return lumen_bool(ok);
#else
    return lumen_bool(setenv(k, v, 1) == 0);
#endif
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
#ifdef _WIN32
/* The CRT converts argv to the ANSI code page, which loses characters. Split
 * the UTF-16 command line instead, by the rules the CRT and
 * CommandLineToArgvW document, and convert each argument to UTF-8. Parsing it
 * here avoids linking shell32 into every executable. An unpaired surrogate
 * becomes U+FFFD. */
static void lumen_args_from_command_line(const wchar_t *p) {
    size_t units = wcslen(p);
    /* An argument takes at least one unit, except an empty argv[0]. */
    char **argv = xrealloc(NULL, lumen_size_mul(units + 2, sizeof(char *), "argument list too large"));
    wchar_t *arg = xrealloc(NULL, lumen_size_mul(units + 1, sizeof(wchar_t), "argument list too large"));
    int argc = 0;
    for (;;) {
        size_t n = 0;
        int quoted = 0;
        if (argc > 0) {
            while (*p == L' ' || *p == L'\t') p++;
            if (!*p) break;
        }
        for (; *p && (quoted || (*p != L' ' && *p != L'\t')); p++) {
            size_t slashes = 0;
            /* A backslash is ordinary in the program name. */
            while (argc > 0 && *p == L'\\') {
                slashes++;
                p++;
            }
            if (*p != L'"') {
                while (slashes > 0) {
                    arg[n++] = L'\\';
                    slashes--;
                }
                if (!*p || (!quoted && (*p == L' ' || *p == L'\t'))) break;
                arg[n++] = *p;
                continue;
            }
            for (size_t i = 0; i < slashes / 2; i++) arg[n++] = L'\\';
            if (slashes % 2) {
                arg[n++] = L'"';
            } else if (argc > 0 && quoted && p[1] == L'"') {
                arg[n++] = L'"';
                p++;
            } else {
                quoted = !quoted;
            }
        }
        int wide = lumen_i64_to_int((int64_t)n, "argument too long");
        int bytes = wide ? WideCharToMultiByte(CP_UTF8, 0, arg, wide, NULL, 0, NULL, NULL) : 0;
        char *text = xrealloc(NULL, (size_t)bytes + 1);
        if (bytes) WideCharToMultiByte(CP_UTF8, 0, arg, wide, text, bytes, NULL, NULL);
        text[bytes] = '\0';
        argv[argc++] = text;
    }
    xfree(arg);
    lumen_argc = argc;
    lumen_argv = argv;
}
#endif

void lumen_set_args(int argc, char **argv) {
#ifdef _WIN32
    (void)argc;
    (void)argv;
    lumen_args_from_command_line(GetCommandLineW());
#else
    lumen_argc = argc;
    lumen_argv = argv;
#endif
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
static int net_started = 0;
static void net_start(void) {
    if (!net_started) {
        WSADATA d;
        WSAStartup(MAKEWORD(2, 2), &d);
        net_started = 1;
    }
}
#else
static void net_start(void) {}
#endif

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

/* Pending-connection queue for listeners: the system maximum, which the kernel
   caps at its own limit, so a burst of new clients waits instead of being
   refused while the server is busy. Was 128. */
#ifndef LUMEN_LISTEN_BACKLOG
#define LUMEN_LISTEN_BACKLOG SOMAXCONN
#endif
LumenVal lumen_net_listen(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || bind(s, (struct sockaddr *)&sa, sizeof sa) != 0
        || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_accept(LumenVal sock) {
    LumenSock c = accept((LumenSock)lumen_to_int(sock), NULL, NULL);
    return lumen_from_int(c == LUMEN_BAD_SOCK ? -1 : (int64_t)c);
}

LumenVal lumen_net_connect(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || connect(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_udp(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    const char *h = lumen_cstr(host);
    int p = (int)lumen_to_int(port);
    struct sockaddr_in sa;
    if (!net_addr(h, p, &sa)) { lumen_sock_close(s); return lumen_from_int(-1); }
    if ((h[0] || p != 0) && bind(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s);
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
    int n = (int)send((LumenSock)lumen_to_int(sock), p, (size_t)chunk, LUMEN_SEND_FLAGS);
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
    int n = (int)recv((LumenSock)lumen_to_int(sock), buf, (size_t)m, 0);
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
    int n = (int)sendto((LumenSock)lumen_to_int(sock), p, (size_t)chunk, LUMEN_SEND_FLAGS,
                        (struct sockaddr *)&sa, sizeof sa);
    return lumen_from_int((int64_t)n);
}

LumenVal lumen_net_recvfrom(LumenVal sock, LumenVal max) {
    int m = net_recv_max(max);
    char *buf = xalloc(lumen_size_add((size_t)m, 1, "network buffer too large"));
    struct sockaddr_in from;
    socklen_t flen = (socklen_t)sizeof from;
    memset(&from, 0, sizeof from);
    int n = (int)recvfrom((LumenSock)lumen_to_int(sock), buf, (size_t)m, 0, (struct sockaddr *)&from, &flen);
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
    lumen_sock_close((LumenSock)lumen_to_int(sock));
    return lumen_nil();
}

LumenVal lumen_net_shutdown(LumenVal sock, LumenVal how) {
    int h = (int)lumen_to_int(how);
#ifndef _WIN32
    if (h == 0) h = SHUT_RD;
    else if (h == 1) h = SHUT_WR;
    else if (h == 2) h = SHUT_RDWR;
#endif
    return lumen_from_int((int64_t)shutdown((LumenSock)lumen_to_int(sock), h));
}

LumenVal lumen_net_set_timeout(LumenVal sock, LumenVal ms) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
    int64_t raw_ms = lumen_to_int(ms);
    if (raw_ms < 0) raw_ms = 0;
#ifdef _WIN32
    DWORD t = (DWORD)raw_ms;
    int r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&t, sizeof t);
    int r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (char *)&t, sizeof t);
#else
    struct timeval tv;
    tv.tv_sec = (long)(raw_ms / 1000);
    tv.tv_usec = (long)((raw_ms % 1000) * 1000);
    int r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    int r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
#endif
    return lumen_from_int((r1 == 0 && r2 == 0) ? 0 : -1);
}

LumenVal lumen_net_set_blocking(LumenVal sock, LumenVal blocking) {
#ifdef _WIN32
    u_long mode = lumen_to_int(blocking) ? 0 : 1;
    return lumen_from_int((int64_t)ioctlsocket((SOCKET)lumen_to_int(sock), (long)FIONBIO, &mode));
#else
    int fd = (int)lumen_to_int(sock);
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return lumen_from_int(-1);
    if (lumen_to_int(blocking)) flags &= ~O_NONBLOCK; else flags |= O_NONBLOCK;
    return lumen_from_int(fcntl(fd, F_SETFL, flags) == 0 ? 0 : -1);
#endif
}

LumenVal lumen_net_set_opt(LumenVal sock, LumenVal name, LumenVal val) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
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
    return lumen_from_int((int64_t)setsockopt(s, level, opt, (const char *)&v, sizeof v));
}

LumenVal lumen_net_poll(LumenVal sock, LumenVal ms) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
    int64_t t = lumen_to_int(ms);
#ifdef _WIN32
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
#else
    struct pollfd pfd;
    pfd.fd = s;
    pfd.events = POLLIN | POLLOUT;
    pfd.revents = 0;
    int r = poll(&pfd, 1, t < 0 ? -1 : (t > INT_MAX ? INT_MAX : (int)t));
    if (r < 0) return lumen_from_int(-1);
    int64_t mask = 0;
    if (pfd.revents & (POLLIN | POLLHUP | POLLERR)) mask |= 1;
    if (pfd.revents & POLLOUT) mask |= 2;
    return lumen_from_int(mask);
#endif
}

LumenVal lumen_net_resolve(LumenVal host) {
    net_start();
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), 0, &sa) || sa.sin_addr.s_addr == 0) return lumen_nil();
    return net_ipstr(sa.sin_addr);
}

LumenVal lumen_net_local_port(LumenVal sock) {
    struct sockaddr_storage ss;
    socklen_t len = (socklen_t)sizeof ss;
    memset(&ss, 0, sizeof ss);
    if (getsockname((LumenSock)lumen_to_int(sock), (struct sockaddr *)&ss, &len) != 0)
        return lumen_from_int(-1);
    if (ss.ss_family == AF_INET) {
        return lumen_from_int((int64_t)ntohs(((struct sockaddr_in *)&ss)->sin_port));
    }
    if (ss.ss_family == AF_INET6) {
        return lumen_from_int((int64_t)ntohs(((struct sockaddr_in6 *)&ss)->sin6_port));
    }
    return lumen_from_int(-1);
}

LumenVal lumen_net_errno(void) { return lumen_from_int(lumen_sock_errno()); }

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
static void jb_init(JBuf *b) { b->cap = 64; b->len = 0; b->p = rt_scratch_add_counted(xalloc(b->cap)); b->p[0] = 0; }
static void jb_putc(JBuf *b, char c) {
    size_t needed = lumen_size_add(b->len, 2, "json output too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = rt_scratch_xrealloc(b->p, b->cap);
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
        b->p = rt_scratch_xrealloc(b->p, b->cap);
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
    rt_scratch_xfree(b.p);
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
                        if (!hc) { p->ok = 0; rt_scratch_xfree(b.p); return lumen_nil(); }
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
    if (*p->s != '"') { p->ok = 0; rt_scratch_xfree(b.p); return lumen_nil(); }
    p->s++;
    LumenVal s = lumen_str_new_len(b.p, b.len); // \u0000 survives (LB-09)
    rt_scratch_xfree(b.p);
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

// A function-pointer parameter of a @nogc function, called from managed code.
// Only a native address (an integer, or nil for NULL) is valid: a Lumen
// closure object is not code, and calling it would crash.
int64_t lumen_ffi_argfnptr(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    if (lumen_is_nil(v)) return 0;
    lumen_die("a @nogc function pointer parameter needs a @nogc function or a native address; "
              "pass the @nogc function by name, as in apply(square, 3)");
    return 0;
}

// C text returned by an extern declared `-> str` or `-> str?`. The text is
// borrowed, so it is copied and never freed. `who` is "library!function".
LumenVal lumen_ffi_retstr(int64_t word, const char *who, int64_t nullable) {
    const uint8_t *s = (const uint8_t *)(uintptr_t)word;
    char msg[256];
    if (!s) {
        if (nullable) return lumen_nil();
        snprintf(msg, sizeof msg, "FFI: %s returned NULL for str", who);
        lumen_die(msg);
    }
    size_t n = strlen((const char *)s);
    for (size_t i = 0; i < n;) {
        uint8_t a = s[i];
        size_t tail = a < 0x80 ? 0 : a >= 0xC2 && a <= 0xDF ? 1 : a >= 0xE0 && a <= 0xEF ? 2
                    : a >= 0xF0 && a <= 0xF4 ? 3 : 4;
        // The terminating NUL is not a continuation byte, so a cut-off
        // sequence stops there and never reads past the end.
        int ok = tail < 4;
        for (size_t k = 1; ok && k <= tail; k++) ok = (s[i + k] & 0xC0) == 0x80;
        if (ok && tail > 1) {
            uint8_t b = s[i + 1];
            ok = !((a == 0xE0 && b < 0xA0) || (a == 0xED && b >= 0xA0) ||
                   (a == 0xF0 && b < 0x90) || (a == 0xF4 && b >= 0x90));
        }
        if (!ok) {
            snprintf(msg, sizeof msg, "FFI: %s returned invalid UTF-8 for str", who);
            lumen_die(msg);
        }
        i += tail + 1;
    }
    return lumen_str_new_len((const char *)s, n);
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

int64_t lumen_ffi_argvar(LumenVal v) {
    if (is_double(v)) {
        double d = lumen_to_double(v);
        int64_t bits;
        memcpy(&bits, &d, 8);
        return bits;
    }
    return lumen_ffi_argint(v);
}

#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
extern int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm);
__asm__(
    ".globl lumen_raw_ffi_call\n"
    "lumen_raw_ffi_call:\n"
    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rsi\n"
    "    pushq %rdi\n"
    "    pushq %rbx\n"
    "    movq %rcx, %rax\n"
    "    movq %rdx, %rbx\n"
    "    movq %r8, %rdi\n"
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
#elif !defined(_WIN32) && defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
extern int64_t rt_sysv_call_regs(void *fn, const int64_t *gp, const int64_t *fp, int64_t nfp,
                                 const int64_t *stk, int64_t nstk, int64_t *out_xmm);
__asm__(
    ".text\n"
    ".globl rt_sysv_call_regs\n"
    "rt_sysv_call_regs:\n"
    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rbx\n"
    "    pushq %r12\n"
    "    pushq %r13\n"
    "    pushq %r14\n"
    "    movq %rdi, %r12\n"       /* r12 = fn */
    "    movq %rsi, %rbx\n"       /* rbx = gp */
    "    movq %rdx, %r13\n"       /* r13 = fp */
    "    movq 16(%rbp), %r14\n"   /* r14 = out_xmm */
    "    movq %rcx, %rax\n"       /* rax = nfp (preserved cleanly in %r10) */
    "    movq %rcx, %r10\n"
    "    movq %r9, %r11\n"        /* r11 = nstk */
    "    testq %r11, %r11\n"
    "    jle 2f\n"
    "    movq %r11, %rcx\n"
    "    shlq $3, %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    xorq %rcx, %rcx\n"
    "1:  movq (%r8,%rcx,8), %rax\n"
    "    movq %rax, (%rsp,%rcx,8)\n"
    "    incq %rcx\n"
    "    cmpq %r11, %rcx\n"
    "    jl 1b\n"
    "2:  movq 0(%r13), %xmm0\n"
    "    movq 8(%r13), %xmm1\n"
    "    movq 16(%r13), %xmm2\n"
    "    movq 24(%r13), %xmm3\n"
    "    movq 32(%r13), %xmm4\n"
    "    movq 40(%r13), %xmm5\n"
    "    movq 48(%r13), %xmm6\n"
    "    movq 56(%r13), %xmm7\n"
    "    movq 0(%rbx), %rdi\n"
    "    movq 8(%rbx), %rsi\n"
    "    movq 16(%rbx), %rdx\n"
    "    movq 24(%rbx), %rcx\n"
    "    movq 32(%rbx), %r8\n"
    "    movq 40(%rbx), %r9\n"
    "    movl %r10d, %eax\n"
    "    call *%r12\n"
    "    movq %xmm0, (%r14)\n"
    "    leaq -32(%rbp), %rsp\n"
    "    popq %r14\n"
    "    popq %r13\n"
    "    popq %r12\n"
    "    popq %rbx\n"
    "    popq %rbp\n"
    "    ret\n"
);

static int64_t lumen_raw_ffi_call_masked(void *fnptr, int64_t argc, const int64_t *args,
                                         int64_t fmask, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    int ngp = 0, nfp = 0, nstk = 0;
    for (int64_t i = 0; i < argc && i < 16; i++) {
        if ((fmask >> i) & 1) {
            if (nfp < 8) fp[nfp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        } else {
            if (ngp < 6) gp[ngp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        }
    }
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, nfp, stk, nstk, out_xmm ? out_xmm : &dummy);
}

static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    for (int64_t i = 0; i < argc && i < 6; i++) gp[i] = args[i];
    for (int64_t i = 0; i < argc && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 6; i < argc && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, argc > 8 ? 8 : argc, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#elif !defined(_WIN32) && defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
extern int64_t rt_aapcs64_call_regs(void *fn, const int64_t *gp, const int64_t *fp,
                                    const int64_t *stk, int64_t nstk, int64_t *out_xmm);
__asm__(
    ".text\n"
    ".globl rt_aapcs64_call_regs\n"
    "rt_aapcs64_call_regs:\n"
    "    stp x29, x30, [sp, #-48]!\n"
    "    mov x29, sp\n"
    "    stp x19, x20, [sp, #16]\n"
    "    stp x21, x22, [sp, #32]\n"
    "    mov x19, x0\n"
    "    mov x20, x1\n"
    "    mov x21, x2\n"
    "    mov x22, x5\n"
    "    cbz x4, 2f\n"
    "    add x9, x4, #1\n"
    "    lsr x9, x9, #1\n"
    "    lsl x9, x9, #4\n"
    "    sub sp, sp, x9\n"
    "    mov x10, #0\n"
    "1:  ldr x11, [x3, x10, lsl #3]\n"
    "    str x11, [sp, x10, lsl #3]\n"
    "    add x10, x10, #1\n"
    "    cmp x10, x4\n"
    "    blt 1b\n"
    "2:  ldp d0, d1, [x21, #0]\n"
    "    ldp d2, d3, [x21, #16]\n"
    "    ldp d4, d5, [x21, #32]\n"
    "    ldp d6, d7, [x21, #48]\n"
    "    ldp x0, x1, [x20, #0]\n"
    "    ldp x2, x3, [x20, #16]\n"
    "    ldp x4, x5, [x20, #32]\n"
    "    ldp x6, x7, [x20, #48]\n"
    "    blr x19\n"
    "    str d0, [x22]\n"
    "    mov sp, x29\n"
    "    ldp x19, x20, [sp, #16]\n"
    "    ldp x21, x22, [sp, #32]\n"
    "    ldp x29, x30, [sp], #48\n"
    "    ret\n"
);

static int64_t lumen_raw_ffi_call_masked(void *fnptr, int64_t argc, const int64_t *args,
                                         int64_t fmask, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    int ngp = 0, nfp = 0, nstk = 0;
    for (int64_t i = 0; i < argc && i < 16; i++) {
        if ((fmask >> i) & 1) {
            if (nfp < 8) fp[nfp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        } else {
            if (ngp < 8) gp[ngp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        }
    }
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}

static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    for (int64_t i = 0; i < argc && i < 8; i++) { gp[i] = args[i]; fp[i] = args[i]; }
    int64_t nstk = 0;
    for (int64_t i = 8; i < argc && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#else
static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    typedef int64_t (*CFn)(int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t);
    int64_t a[8] = {0};
    for (int64_t i = 0; i < argc && i < 8; i++) a[i] = args[i];
    if (out_xmm) *out_xmm = 0;
    return ((CFn)fnptr)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]);
}
#endif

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
#elif !defined(_WIN32) && defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    gp[0] = (int64_t)(uintptr_t)obj;
    for (int64_t i = 0; i < nargs && i < 5; i++) gp[i + 1] = args[i];
    for (int64_t i = 0; i < nargs && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 5; i < nargs && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, nargs > 8 ? 8 : nargs, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#elif !defined(_WIN32) && defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    gp[0] = (int64_t)(uintptr_t)obj;
    for (int64_t i = 0; i < nargs && i < 7; i++) gp[i + 1] = args[i];
    for (int64_t i = 0; i < nargs && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 7; i < nargs && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}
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

/* s.find(sub, start): Python's rules on byte indexes (see str_find_from in
 * interp.rs). A negative start counts from the end; past the end finds
 * nothing; an empty sub is found at the clamped start. */
LumenVal lumen_str_find_from(LumenVal v, LumenVal subv, LumenVal startv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = as_str(subv);
    if (!is_int(startv)) lumen_die("find start must be an int");
    int64_t len = (int64_t)s->len, st = lumen_to_int(startv);
    if (st < 0) { st += len; if (st < 0) st = 0; }
    if (st > len) return lumen_from_int(-1);
    if (sub->len == 0) return lumen_from_int(st);
    size_t p = sfind(s->data, s->len, (size_t)st, sub->data, sub->len);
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
    if (found < 0) {
        /* Name the key, quoting strings, as the interpreter and VM do. */
        char msg[160];
        LumenVal ks = lumen_to_str(key);
        const char *k = lumen_cstr(ks);
        if (obj_kind(key) == OBJ_STR) snprintf(msg, sizeof msg, "key not found: \"%.120s\"", k);
        else snprintf(msg, sizeof msg, "key not found: %.120s", k);
        lumen_die(msg);
    }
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

/* list.copy / extend / clear / remove(value). */
static LumenList *lumen_require_list(LumenVal v, const char *what) {
    if (!lumen_is_ptr(v) || ((LumenObj *)unbox_ptr(v))->kind != OBJ_LIST) lumen_die(what);
    return unbox_ptr(v);
}
LumenVal lumen_list_copy(LumenVal lv) {
    LumenList *l = lumen_require_list(lv, "copy() requires a list");
    LumenVal out = lumen_list_new((int64_t)(l->len ? l->len : 4));
    LumenList *o = unbox_ptr(out);
    if (l->len) memcpy(o->items, l->items, l->len * sizeof(LumenVal));
    o->len = l->len;
    return out;
}
LumenVal lumen_list_extend(LumenVal lv, LumenVal ov) {
    LumenList *l = lumen_require_list(lv, "extend() requires a list");
    LumenList *o = lumen_require_list(ov, "list.extend expects a list");
    size_t n = o->len; /* fixed first: xs.extend(xs) grows the same list */
    for (size_t i = 0; i < n; i++) lumen_list_push(lv, o->items[i]);
    (void)l;
    return lumen_nil();
}
LumenVal lumen_list_clear(LumenVal lv) {
    if (lumen_is_ptr(lv) && ((LumenObj *)unbox_ptr(lv))->kind == OBJ_MAP) {
        lumen_die("clear() requires a list");
    }
    lumen_require_list(lv, "clear() requires a list")->len = 0;
    return lumen_nil();
}
static LumenVal lumen_list_remove_value(LumenVal lv, LumenVal v) {
    LumenList *l = unbox_ptr(lv);
    for (size_t i = 0; i < l->len; i++) {
        if (vals_eq(l->items[i], v)) {
            memmove(&l->items[i], &l->items[i + 1], (l->len - i - 1) * sizeof(LumenVal));
            l->len--;
            return lumen_nil();
        }
    }
    lumen_die("list.remove: value not in list");
    return lumen_nil();
}

LumenVal lumen_map_remove(LumenVal mv, LumenVal key) {
    /* `remove` on a list removes the first equal element. */
    if (lumen_is_ptr(mv) && ((LumenObj *)unbox_ptr(mv))->kind == OBJ_LIST) return lumen_list_remove_value(mv, key);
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
    volatile LumenVal snap_keep = snap;  /* f may run the collector */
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
    (void)snap_keep;
    return out;
}

LumenVal lumen_list_filter(LumenVal lv, LumenVal f) {
    if (!lumen_is_ptr(lv) || ((LumenObj *)unbox_ptr(lv))->kind != OBJ_LIST)
        lumen_die("filter() on non-list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    volatile LumenVal snap_keep = snap;  /* f may run the collector */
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
    (void)snap_keep;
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

    // Native toolkit frames sit below this call. Catch Lumen errors here so a
    // raise or runtime failure cannot longjmp through GTK, Win32, or C frames.
    // The first pending error is available through cffi.callback_error().
    LumenJmp *guard = lumen_try_push();
    if (lumen_setjmp(guard) != 0) {
        lumen_try_unwind_arena();
        lumen_try_pop();
        if (!lumen_callback_err_pending) {
            snprintf(lumen_callback_err_buf, sizeof(lumen_callback_err_buf), "%s", lumen_err_buf);
            lumen_callback_err_pending = 1;
        }
        return 0;
    }
    LumenVal r = call_closure(f, av, n);
    int64_t result = lumen_ffi_argint(r);
    lumen_try_pop();
    return result;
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

/* Signature validation is shared at the source API boundary. The native
   runtime still uses its established integer-word pool after validation. */
static int lumen_cb_signature_word(const char *start, size_t length, int result) {
    while (length && (*start == ' ' || *start == '\t')) { start++; length--; }
    while (length && (start[length - 1] == ' ' || start[length - 1] == '\t')) length--;
    static const char *const words[] = {
        "ptr", "bool", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "int",
        "c_int", "c_uint", "c_long", "c_ulong", "size_t", "ssize_t"
    };
    if (result && ((length == 4 && !memcmp(start, "void", 4)) || (length == 3 && !memcmp(start, "nil", 3)))) return 1;
    for (size_t i = 0; i < sizeof words / sizeof words[0]; i++)
        if (strlen(words[i]) == length && !memcmp(start, words[i], length)) return 1;
    return 0;
}

LumenVal lumen_cb_register_typed(LumenVal fn, LumenVal signature) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback: first argument must be a function");
    LumenStr *text = as_str(signature);
    const char *start = text->data;
    size_t length = text->len;
    while (length && (*start == ' ' || *start == '\t')) { start++; length--; }
    while (length && (start[length - 1] == ' ' || start[length - 1] == '\t')) length--;
    const char *open = memchr(start, '(', length);
    if (!open || !length || start[length - 1] != ')') lumen_die("callback: signature must be result(arg, ...)");
    if (!lumen_cb_signature_word(start, (size_t)(open - start), 1)) lumen_die("callback: unsupported return signature type (floating-point callbacks are unsupported)");
    const char *at = open + 1, *end = start + length - 1;
    int arity = 0;
    while (at < end && (*at == ' ' || *at == '\t')) at++;
    while (at < end) {
        const char *comma = memchr(at, ',', (size_t)(end - at));
        const char *part_end = comma ? comma : end;
        if (!lumen_cb_signature_word(at, (size_t)(part_end - at), 0)) lumen_die("callback: unsupported parameter signature type (floating-point callbacks are unsupported)");
        arity++;
        if (arity > 8) lumen_die("callback: functions may accept at most 8 arguments");
        if (!comma) break;
        at = comma + 1;
        if (at == end) lumen_die("callback: empty parameter type");
    }
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity != arity) lumen_die("callback: signature arity differs from callable");
    return lumen_cb_register(fn);
}

static double cb_dispatch_f64(
    int idx,
    double a0, double a1, double a2, double a3,
    double a4, double a5, double a6, double a7
) {
    lumen_lock_acq(&lumen_cb_lock);
    if (idx < 0 || idx >= LUMEN_CB_POOL || !lumen_cb_used[idx]) {
        lumen_lock_rel(&lumen_cb_lock);
        return 0.0;
    }
    LumenVal f = lumen_cb_fns[idx];
    lumen_lock_rel(&lumen_cb_lock);

    LumenFunc *fn = as_func(f);
    int n = fn->arity;
    if (n > 8) n = 8;
    LumenVal av[8] = {
        lumen_from_double(a0), lumen_from_double(a1),
        lumen_from_double(a2), lumen_from_double(a3),
        lumen_from_double(a4), lumen_from_double(a5),
        lumen_from_double(a6), lumen_from_double(a7),
    };
    // Keep Lumen errors inside the callback boundary for float callbacks too.
    // Otherwise a raise would longjmp through the native caller's C frames.
    LumenJmp *guard = lumen_try_push();
    if (lumen_setjmp(guard) != 0) {
        lumen_try_unwind_arena();
        lumen_try_pop();
        if (!lumen_callback_err_pending) {
            snprintf(lumen_callback_err_buf, sizeof lumen_callback_err_buf, "%s", lumen_err_buf);
            lumen_callback_err_pending = 1;
        }
        return 0.0;
    }
    LumenVal r = call_closure(f, av, n);
    double result = 0.0;
    if (is_double(r)) result = lumen_to_double(r);
    else if (is_int(r)) result = (double)lumen_to_int(r);
    lumen_try_pop();
    return result;
}

#define LUMEN_CB_F64_THUNK(H, L) \
    static double lumen_cb_f64_thunk_##H##_##L( \
        double a0, double a1, double a2, double a3, \
        double a4, double a5, double a6, double a7 \
    ) { \
        return cb_dispatch_f64((0x##H * 16 + 0x##L), a0, a1, a2, a3, a4, a5, a6, a7); \
    }

#define LUMEN_CB_F64_ROW(H) \
    LUMEN_CB_F64_THUNK(H, 0) LUMEN_CB_F64_THUNK(H, 1) LUMEN_CB_F64_THUNK(H, 2) LUMEN_CB_F64_THUNK(H, 3) \
    LUMEN_CB_F64_THUNK(H, 4) LUMEN_CB_F64_THUNK(H, 5) LUMEN_CB_F64_THUNK(H, 6) LUMEN_CB_F64_THUNK(H, 7) \
    LUMEN_CB_F64_THUNK(H, 8) LUMEN_CB_F64_THUNK(H, 9) LUMEN_CB_F64_THUNK(H, a) LUMEN_CB_F64_THUNK(H, b) \
    LUMEN_CB_F64_THUNK(H, c) LUMEN_CB_F64_THUNK(H, d) LUMEN_CB_F64_THUNK(H, e) LUMEN_CB_F64_THUNK(H, f)

LUMEN_CB_F64_ROW(0) LUMEN_CB_F64_ROW(1) LUMEN_CB_F64_ROW(2) LUMEN_CB_F64_ROW(3)
LUMEN_CB_F64_ROW(4) LUMEN_CB_F64_ROW(5) LUMEN_CB_F64_ROW(6) LUMEN_CB_F64_ROW(7)
LUMEN_CB_F64_ROW(8) LUMEN_CB_F64_ROW(9) LUMEN_CB_F64_ROW(a) LUMEN_CB_F64_ROW(b)
LUMEN_CB_F64_ROW(c) LUMEN_CB_F64_ROW(d) LUMEN_CB_F64_ROW(e) LUMEN_CB_F64_ROW(f)
#undef LUMEN_CB_F64_ROW
#undef LUMEN_CB_F64_THUNK

#define LUMEN_CB_F64_PTR_ROW(H) \
    (void *)lumen_cb_f64_thunk_##H##_0, (void *)lumen_cb_f64_thunk_##H##_1, (void *)lumen_cb_f64_thunk_##H##_2, (void *)lumen_cb_f64_thunk_##H##_3, \
    (void *)lumen_cb_f64_thunk_##H##_4, (void *)lumen_cb_f64_thunk_##H##_5, (void *)lumen_cb_f64_thunk_##H##_6, (void *)lumen_cb_f64_thunk_##H##_7, \
    (void *)lumen_cb_f64_thunk_##H##_8, (void *)lumen_cb_f64_thunk_##H##_9, (void *)lumen_cb_f64_thunk_##H##_a, (void *)lumen_cb_f64_thunk_##H##_b, \
    (void *)lumen_cb_f64_thunk_##H##_c, (void *)lumen_cb_f64_thunk_##H##_d, (void *)lumen_cb_f64_thunk_##H##_e, (void *)lumen_cb_f64_thunk_##H##_f,

static void *const lumen_cb_f64_thunks[LUMEN_CB_POOL] = {
    LUMEN_CB_F64_PTR_ROW(0) LUMEN_CB_F64_PTR_ROW(1) LUMEN_CB_F64_PTR_ROW(2) LUMEN_CB_F64_PTR_ROW(3)
    LUMEN_CB_F64_PTR_ROW(4) LUMEN_CB_F64_PTR_ROW(5) LUMEN_CB_F64_PTR_ROW(6) LUMEN_CB_F64_PTR_ROW(7)
    LUMEN_CB_F64_PTR_ROW(8) LUMEN_CB_F64_PTR_ROW(9) LUMEN_CB_F64_PTR_ROW(a) LUMEN_CB_F64_PTR_ROW(b)
    LUMEN_CB_F64_PTR_ROW(c) LUMEN_CB_F64_PTR_ROW(d) LUMEN_CB_F64_PTR_ROW(e) LUMEN_CB_F64_PTR_ROW(f)
};
#undef LUMEN_CB_F64_PTR_ROW

LumenVal lumen_cb_register_f64(LumenVal fn) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback_f64: argument must be a function");
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity < 0 || func->arity > 8)
        lumen_die("callback_f64: functions must accept at most 8 arguments");
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (!lumen_cb_used[i]) {
            lumen_cb_used[i] = 1;
            lumen_cb_fns[i] = fn;
            void *thunk = lumen_cb_f64_thunks[i];
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_from_int((int64_t)(intptr_t)thunk);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    lumen_die("callback_f64: too many live callbacks (max 256)");
    return lumen_nil();
}

LumenVal lumen_cffi_callback_free(LumenVal ptr_val) {
    int64_t iv = lumen_require_int(ptr_val, "cffi.callback_free: pointer must be int");
    void *target = (void *)(uintptr_t)iv;
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (lumen_cb_used[i] &&
            (lumen_cb_thunks[i] == target || lumen_cb_f64_thunks[i] == target)) {
            lumen_cb_used[i] = 0;
            lumen_cb_fns[i] = lumen_nil();
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_bool(1);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    return lumen_bool(0);
}

LumenVal lumen_cffi_callback_stats(LumenVal ptr_val) {
    int64_t iv = lumen_require_int(ptr_val, "callback_stats: pointer must be int");
    void *target = (void *)(uintptr_t)iv;
    int found = 0, active = 0;
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (lumen_cb_thunks[i] == target || lumen_cb_f64_thunks[i] == target) {
            found = 1; active = lumen_cb_used[i]; break;
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    if (!found) lumen_die("callback_stats: unknown callback pointer");
    LumenVal result = lumen_map_new();
    lumen_map_set(result, lumen_str_new("active"), lumen_bool(active));
    lumen_map_set(result, lumen_str_new("in_flight"), lumen_from_int(0));
    lumen_map_set(result, lumen_str_new("rejected_calls"), lumen_from_int(0));
    lumen_map_set(result, lumen_str_new("rejection_reason"), lumen_nil());
    return result;
}

LumenVal lumen_cbuf_new_copy(const void *src, int64_t len) {
    if (len < 0) len = 0;
    LumenCBuf *b = xalloc(sizeof(LumenCBuf));
    gc_register(b);
    b->kind = OBJ_CBUF;
    b->rc = 1;
    b->len = (size_t)len;
    b->data = xalloc((size_t)len ? (size_t)len : 1);
    if (src && len > 0) memcpy(b->data, src, (size_t)len);
    else if (len > 0) memset(b->data, 0, (size_t)len);
    return box_ptr(b);
}

void lumen_export_struct_copy(LumenVal v, void *dst, int64_t len) {
    if (!dst || len <= 0) return;
    if (lumen_is_ptr(v) && obj_kind(v) == OBJ_CBUF) {
        LumenCBuf *b = (LumenCBuf *)unbox_ptr(v);
        size_t n = b->len < (size_t)len ? b->len : (size_t)len;
        if (n < (size_t)len) memset(dst, 0, (size_t)len);
        if (n > 0) memcpy(dst, b->data, n);
        return;
    }
    int64_t addr = lumen_ffi_argint(v);
    if (addr) memcpy(dst, (const void *)(intptr_t)addr, (size_t)len);
    else memset(dst, 0, (size_t)len);
}

/* A Lumen struct value passed where C takes a repr(C) struct by value: write
   each field at its C offset. desc[0].name is the struct's name and
   desc[0].offset its field count; desc[1..] are the fields, with kinds from
   cabi::pack_kind. desc is NULL when a field has no plain Lumen value (nested
   struct, array, bitfield). A cbuf or pointer is copied as before. */
typedef struct { const char *name; int64_t offset; int64_t kind; } LumenCFieldDesc;
void lumen_ffi_struct_arg(LumenVal v, void *dst, int64_t len, const LumenCFieldDesc *desc) {
    if (!dst || len <= 0 || !lumen_is_ptr(v) || obj_kind(v) != OBJ_STRUCT) {
        lumen_export_struct_copy(v, dst, len);
        return;
    }
    LumenStruct *s = (LumenStruct *)unbox_ptr(v);
    char msg[256];
    if (!desc) lumen_die("FFI: this repr(C) struct has nested, array or bitfield fields; pass it as a cffi.cbuf or pointer");
    if (s->name && desc[0].name && strcmp(s->name, desc[0].name) != 0) {
        snprintf(msg, sizeof msg, "FFI: expected struct '%s', got '%s'", desc[0].name, s->name);
        lumen_die(msg);
    }
    memset(dst, 0, (size_t)len);
    for (int64_t i = 1; i <= desc[0].offset; i++) {
        const LumenCFieldDesc *d = &desc[i];
        LumenVal fv = 0;
        size_t j = 0;
        for (; j < s->nfields; j++) {
            if (s->field_names[j] && strcmp(s->field_names[j], d->name) == 0) { fv = s->field_vals[j]; break; }
        }
        if (j == s->nfields) {
            snprintf(msg, sizeof msg, "FFI: struct '%s' has no field '%s'", desc[0].name, d->name);
            lumen_die(msg);
        }
        uint8_t *p = (uint8_t *)dst + d->offset;
        switch (d->kind) {
        case 1: case 2: { uint8_t x = (uint8_t)lumen_ffi_argint(fv); memcpy(p, &x, 1); break; }
        case 3: case 4: { uint16_t x = (uint16_t)lumen_ffi_argint(fv); memcpy(p, &x, 2); break; }
        case 5: case 6: { uint32_t x = (uint32_t)lumen_ffi_argint(fv); memcpy(p, &x, 4); break; }
        case 9: { uint32_t x = (uint32_t)lumen_ffi_argf32(fv); memcpy(p, &x, 4); break; }
        case 10: { int64_t x = lumen_ffi_argdouble(fv); memcpy(p, &x, 8); break; }
        case 11: { uint8_t x = lumen_ffi_argint(fv) != 0; memcpy(p, &x, 1); break; }
        default: { int64_t x = lumen_ffi_argint(fv); memcpy(p, &x, sizeof(void *)); break; }
        }
    }
}

float lumen_raw_f16_to_f32(uint16_t h);
float lumen_raw_bf16_to_f32(uint16_t b);

LumenVal lumen_list_from_cbytes(const void *src, int64_t count, int64_t elem_size, int64_t elem_kind) {
    if (count < 0) count = 0;
    LumenVal out = lumen_list_new(count);
    if (!src || count == 0 || elem_size <= 0) return out;
    const uint8_t *p = (const uint8_t *)src;
    for (int64_t i = 0; i < count; i++) {
        const uint8_t *el = p + (size_t)i * (size_t)elem_size;
        LumenVal item = lumen_nil();
        if (elem_kind == 2) {
            double d = 0.0;
            if (elem_size == 8) { memcpy(&d, el, 8); }
            else if (elem_size == 4) { float f; memcpy(&f, el, 4); d = (double)f; }
            else if (elem_size == 2) { uint16_t u; memcpy(&u, el, 2); d = (double)lumen_raw_f16_to_f32(u); }
            item = lumen_from_double(d);
        } else if (elem_kind == 5) {
            uint16_t u; memcpy(&u, el, 2);
            item = lumen_from_double((double)lumen_raw_bf16_to_f32(u));
        } else if (elem_kind == 3) {
            item = lumen_bool(*el != 0);
        } else if (elem_kind == 0) {
            int64_t iv = 0;
            if (elem_size == 1) { int8_t v; memcpy(&v, el, 1); iv = v; }
            else if (elem_size == 2) { int16_t v; memcpy(&v, el, 2); iv = v; }
            else if (elem_size == 4) { int32_t v; memcpy(&v, el, 4); iv = v; }
            else { memcpy(&iv, el, 8); }
            item = lumen_from_int(iv);
        } else {
            uint64_t uv = 0;
            if (elem_size == 1) { uint8_t v; memcpy(&v, el, 1); uv = v; }
            else if (elem_size == 2) { uint16_t v; memcpy(&v, el, 2); uv = v; }
            else if (elem_size == 4) { uint32_t v; memcpy(&v, el, 4); uv = v; }
            else { memcpy(&uv, el, 8); }
            item = lumen_from_int((int64_t)uv);
        }
        lumen_list_push(out, item);
    }
    return out;
}

static LumenVal lumen_cfn_call(LumenVal fn_v, LumenVal fm_v, LumenVal rk_v, int n, LumenVal *av) {
    void *fnptr = (void *)(intptr_t)lumen_to_int(fn_v);
    int64_t fmask = lumen_to_int(fm_v);
    int64_t rkind = lumen_to_int(rk_v);
    if (!fnptr) lumen_die("null C function pointer call");
    int64_t words[8] = {0};
    for (int i = 0; i < n && i < 8; i++) {
        if ((fmask >> i) & 1) {
            words[i] = ((fmask >> (i + 16)) & 1) ? lumen_ffi_argf32(av[i]) : lumen_ffi_argdouble(av[i]);
        } else {
            words[i] = lumen_ffi_argint(av[i]);
        }
    }
    int64_t out_xmm = 0;
#if !defined(_WIN32) && (defined(__x86_64__) || defined(__aarch64__)) && (defined(__GNUC__) || defined(__clang__))
    int64_t rax = lumen_raw_ffi_call_masked(fnptr, (int64_t)n, words, fmask, &out_xmm);
#else
    int64_t rax = lumen_raw_ffi_call(fnptr, (int64_t)n, words, &out_xmm);
#endif
    if (rkind == 3) return lumen_nil();
    if (rkind == 1) {
        double d; memcpy(&d, &out_xmm, 8);
        return lumen_from_double(d);
    }
    if (rkind == 2) {
        uint32_t u = (uint32_t)(uint64_t)out_xmm;
        float f; memcpy(&f, &u, 4);
        return lumen_from_double((double)f);
    }
    return lumen_from_int(rax);
}

static LumenVal lumen_cfn_d0(LumenVal fn, LumenVal fm, LumenVal rk) {
    return lumen_cfn_call(fn, fm, rk, 0, NULL);
}
static LumenVal lumen_cfn_d1(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0) {
    LumenVal av[1] = {a0};
    return lumen_cfn_call(fn, fm, rk, 1, av);
}
static LumenVal lumen_cfn_d2(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1) {
    LumenVal av[2] = {a0, a1};
    return lumen_cfn_call(fn, fm, rk, 2, av);
}
static LumenVal lumen_cfn_d3(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2) {
    LumenVal av[3] = {a0, a1, a2};
    return lumen_cfn_call(fn, fm, rk, 3, av);
}
static LumenVal lumen_cfn_d4(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3) {
    LumenVal av[4] = {a0, a1, a2, a3};
    return lumen_cfn_call(fn, fm, rk, 4, av);
}
static LumenVal lumen_cfn_d5(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4) {
    LumenVal av[5] = {a0, a1, a2, a3, a4};
    return lumen_cfn_call(fn, fm, rk, 5, av);
}
static LumenVal lumen_cfn_d6(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5) {
    LumenVal av[6] = {a0, a1, a2, a3, a4, a5};
    return lumen_cfn_call(fn, fm, rk, 6, av);
}
static LumenVal lumen_cfn_d7(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5, LumenVal a6) {
    LumenVal av[7] = {a0, a1, a2, a3, a4, a5, a6};
    return lumen_cfn_call(fn, fm, rk, 7, av);
}
static LumenVal lumen_cfn_d8(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5, LumenVal a6, LumenVal a7) {
    LumenVal av[8] = {a0, a1, a2, a3, a4, a5, a6, a7};
    return lumen_cfn_call(fn, fm, rk, 8, av);
}

LumenVal lumen_export_cb_wrap(void *c_fnptr, int64_t arity, int64_t float_mask, int64_t ret_kind) {
    if (!c_fnptr) return lumen_nil();
    static void *const disp[9] = {
        (void *)lumen_cfn_d0, (void *)lumen_cfn_d1, (void *)lumen_cfn_d2,
        (void *)lumen_cfn_d3, (void *)lumen_cfn_d4, (void *)lumen_cfn_d5,
        (void *)lumen_cfn_d6, (void *)lumen_cfn_d7, (void *)lumen_cfn_d8,
    };
    if (arity < 0 || arity > 8) lumen_die("export callback arity must be 0..=8");
    LumenVal clo = lumen_closure_new(disp[arity], arity, 3);
    lumen_closure_set_cap(clo, 0, lumen_from_int((int64_t)(intptr_t)c_fnptr));
    lumen_closure_set_cap(clo, 1, lumen_from_int(float_mask));
    lumen_closure_set_cap(clo, 2, lumen_from_int(ret_kind));
    return clo;
}

LumenVal lumen_cffi_callback_error(void) {
    if (!lumen_callback_err_pending) return lumen_nil();
    LumenVal message = lumen_str_new(lumen_callback_err_buf);
    lumen_callback_err_buf[0] = '\0';
    lumen_callback_err_pending = 0;
    return message;
}

LumenVal lumen_cffi_callback_error_clear(void) {
    lumen_callback_err_buf[0] = '\0';
    lumen_callback_err_pending = 0;
    return lumen_nil();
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
    HANDLE hf = lumen_win_create_file(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                      OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL);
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
    HANDLE hf = lumen_win_create_file(path, GENERIC_READ | GENERIC_WRITE,
                                      FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_ALWAYS,
                                      FILE_ATTRIBUTE_NORMAL);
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
    HANDLE hf = lumen_win_create_file(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                      OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL);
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
    HANDLE hf = lumen_win_create_file(path, GENERIC_READ | GENERIC_WRITE,
                                      FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_ALWAYS,
                                      FILE_ATTRIBUTE_NORMAL);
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
        struct timespec ts;
        ts.tv_sec = (time_t)(ms / 1000);
        ts.tv_nsec = (long)((ms % 1000) * 1000000L);
        while (nanosleep(&ts, &ts) == -1 && errno == EINTR) {}
#endif
    }
}
int64_t lumen_raw_thread_current_id(void) {
#ifdef _WIN32
    return (int64_t)GetCurrentThreadId();
#elif defined(__linux__)
    return (int64_t)syscall(SYS_gettid);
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

/* thread.detach(h): the thread keeps running and frees its own record when it
   finishes, so a server that starts one thread per connection does not keep
   a handle per connection forever. The handle must not be joined after this.
   Objects the thread allocated are adopted by the main thread's collector. */
LumenVal lumen_thread_detach_handle(LumenVal hv) {
    int64_t h = lumen_require_int(hv, "thread.detach: handle must be int");
    if (!h) return lumen_nil();
    LumenThread *t = (LumenThread *)(uintptr_t)h;
#ifdef _WIN32
    CloseHandle(t->handle);
#else
    pthread_detach(t->handle);
#endif
    int expected = LUMEN_THREAD_RUNNING;
    if (!__atomic_compare_exchange_n(&t->state, &expected, LUMEN_THREAD_DETACHED, 0,
                                     __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        /* Already finished: release the record now. */
        gc_adopt_drain();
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
    int64_t ms = lumen_require_int(msv, "thread.sleep_ms: ms must be int");
    lumen_raw_thread_sleep_ms(ms);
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
#ifndef _WIN32
    if (m) pthread_mutex_destroy(&m->lk);
#endif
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
#elif defined(__aarch64__) || defined(_M_ARM64)
            __asm__ volatile("yield" ::: "memory");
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
#ifndef _WIN32
    if (b) { pthread_cond_destroy(&b->cv); pthread_mutex_destroy(&b->mu); }
#endif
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
    if (ch) {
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
#ifndef _WIN32
    if (mv) pthread_mutex_destroy(&((LumenSyncMutex *)mv)->lk);
#endif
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
#elif defined(__aarch64__) || defined(_M_ARM64)
static double simd_dot_f32_neon(const float *a, const float *b, int64_t n) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        acc = vfmaq_f32(acc, vld1q_f32(a + i), vld1q_f32(b + i));
    }
    double sum = (double)vaddvq_f32(acc);
    for (; i < n; i++) sum += (double)a[i] * (double)b[i];
    return sum;
}
static double simd_dot_f64_neon(const double *a, const double *b, int64_t n) {
    float64x2_t acc = vdupq_n_f64(0.0);
    int64_t i = 0;
    for (; i + 2 <= n; i += 2) {
        acc = vfmaq_f64(acc, vld1q_f64(a + i), vld1q_f64(b + i));
    }
    double sum = vaddvq_f64(acc);
    for (; i < n; i++) sum += a[i] * b[i];
    return sum;
}
static double simd_sum_f32_neon(const float *a, int64_t n) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        acc = vaddq_f32(acc, vld1q_f32(a + i));
    }
    double sum = (double)vaddvq_f32(acc);
    for (; i < n; i++) sum += (double)a[i];
    return sum;
}
static void simd_axpy_f32_neon(float alpha, const float *x, float *y, int64_t n) {
    float32x4_t va = vdupq_n_f32(alpha);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(y + i, vfmaq_f32(vld1q_f32(y + i), va, vld1q_f32(x + i)));
    }
    for (; i < n; i++) y[i] += alpha * x[i];
}
static void simd_add_f32_neon(const float *a, const float *b, float *o, int64_t n) {
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(o + i, vaddq_f32(vld1q_f32(a + i), vld1q_f32(b + i)));
    }
    for (; i < n; i++) o[i] = a[i] + b[i];
}
static void simd_mul_f32_neon(const float *a, const float *b, float *o, int64_t n) {
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(o + i, vmulq_f32(vld1q_f32(a + i), vld1q_f32(b + i)));
    }
    for (; i < n; i++) o[i] = a[i] * b[i];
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
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_dot_f32_neon((const float *)ap, (const float *)bp, n);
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
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_dot_f64_neon((const double *)ap, (const double *)bp, n);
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
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_sum_f32_neon((const float *)ap, n);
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
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_axpy_f32_neon(fa, (const float *)xp, (float *)yp, n); return;
#endif
    const float *x = (const float *)xp;
    float *y = (float *)yp;
    for (int64_t i = 0; i < n; i++) y[i] += fa * x[i];
}

void lumen_raw_simd_add_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_add_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_add_f32_neon((const float *)ap, (const float *)bp, (float *)op, n); return;
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = a[i] + b[i];
}

void lumen_raw_simd_mul_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_mul_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_mul_f32_neon((const float *)ap, (const float *)bp, (float *)op, n); return;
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

/* A malloc'd copy of a string or byte list, recorded as scratch: release it
   with rt_scratch_free, never free(). */
static uint8_t *rt_extract_bytes(LumenVal v, size_t *out_len) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            uint8_t *buf = (uint8_t *)malloc(s->len ? s->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            if (s->len) memcpy(buf, s->data, s->len);
            *out_len = s->len;
            return rt_scratch_add(buf);
        }
        if (o && o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            uint8_t *buf = (uint8_t *)malloc(l->len ? l->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            for (size_t i = 0; i < l->len; i++) {
                buf[i] = (uint8_t)(lumen_to_int(l->items[i]) & 0xFF);
            }
            *out_len = l->len;
            return rt_scratch_add(buf);
        }
    }
    *out_len = 0;
    return rt_scratch_add(calloc(1, 1));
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
    if (!f) { rt_scratch_free(data); return lumen_false(); }
    size_t wrote = len ? fwrite(data, 1, len, f) : 0;
    int ok = (fclose(f) == 0) && (wrote == len);
    rt_scratch_free(data);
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
    wchar_t wide[MAX_PATH + 2];
    char buf[(MAX_PATH + 2) * 3];
    DWORD n = GetTempPathW(MAX_PATH + 1, wide);
    if (n > 0 && n <= MAX_PATH &&
        WideCharToMultiByte(CP_UTF8, 0, wide, -1, buf, (int)sizeof(buf), NULL, NULL)) {
        size_t on = 0;
        char *r = rt_path_normalize_cstr(buf, strlen(buf), &on);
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
    rt_scratch_free(d);
    return v;
}

LumenVal lumen_bytes_to_hex(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal v = rt_bytes_to_hex_val(d, n);
    rt_scratch_free(d);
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
    rt_scratch_free(d);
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

/* The compiler replaces fs.embed_text by the text, and the path given to
   fs.embed_bytes by the content of the file in base64. */
LumenVal lumen_fs_embed_text(LumenVal text) { return text; }
LumenVal lumen_fs_embed_bytes(LumenVal content) { return lumen_bytes_b64_decode_bytes(content); }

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
        rt_scratch_free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = (uint32_t)d[o] | ((uint32_t)d[o + 1] << 8) | ((uint32_t)d[o + 2] << 16) | ((uint32_t)d[o + 3] << 24);
    rt_scratch_free(d);
    return lumen_from_int((int64_t)(uint64_t)u);
}

LumenVal lumen_bytes_unpack_u32_be(LumenVal xv, LumenVal ov) {
    size_t len = 0;
    uint8_t *d = rt_extract_bytes(xv, &len);
    int64_t off = lumen_to_int(ov);
    if (off < 0 || (size_t)off + 4 > len || (size_t)off + 4 < (size_t)off) {
        rt_scratch_free(d);
        return lumen_nil();
    }
    size_t o = (size_t)off;
    uint32_t u = ((uint32_t)d[o] << 24) | ((uint32_t)d[o + 1] << 16) | ((uint32_t)d[o + 2] << 8) | (uint32_t)d[o + 3];
    rt_scratch_free(d);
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
    rt_scratch_free(d);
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
    rt_scratch_free(k);
    rt_scratch_free(m);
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
    rt_scratch_free(d);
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
    rt_scratch_free(d);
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
    rt_scratch_free(a);
    rt_scratch_free(b);
    return lumen_bool(eq);
}

/* ---- regex.* (Linear-time Pike VM matching regex_engine.rs) ------------- */

static uint8_t rx_tolower(uint8_t c) { return (c >= 'A' && c <= 'Z') ? (uint8_t)(c + 32) : c; }
static void jb_put_mem(JBuf *b, const char *s, size_t n) {
    for (size_t i = 0; i < n; i++) jb_putc(b, s[i]);
}

#define RX_MAX_CAPS 16

enum {
    RX_BYTE = 0,
    RX_ANY,
    RX_CLASS,
    RX_UCLASS,
    RX_BOL,
    RX_EOL,
    RX_WB,
    RX_SAVE,
    RX_SPLIT,
    RX_JMP,
    RX_MATCH
};

typedef struct {
    int op;
    uint8_t ch;
    int negate;
    int flags;
    uint64_t bm[4];
    size_t a;
    size_t b;
} RxInst;

typedef struct {
    RxInst *prog;
    size_t len;
    size_t cap;
    size_t start;
    size_t num_caps;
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
static int rx_is_word(uint8_t b) { return rx_is_alnum(b) || b == '_'; }
static void rx_bm_set_case(uint64_t bm[4], uint8_t b, int icase) {
    rx_bm_set(bm, b);
    if (icase) {
        if (b >= 'a' && b <= 'z') rx_bm_set(bm, (uint8_t)(b - 32));
        else if (b >= 'A' && b <= 'Z') rx_bm_set(bm, (uint8_t)(b + 32));
    }
}

static int rx_fill_esc_class(uint64_t bm[4], uint8_t esc) {
    if (esc == 'd') { for (int c = '0'; c <= '9'; c++) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'D') { for (int c = 0; c < 256; c++) if (c < '0' || c > '9') rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'w') { for (int c = 0; c < 256; c++) if (rx_is_word((uint8_t)c)) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'W') { for (int c = 0; c < 256; c++) if (!rx_is_word((uint8_t)c)) rx_bm_set(bm, (uint8_t)c); return 1; }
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
    size_t next_cap;
    int flags;
} RxParse;

static int rx_parse_alt(RxParse *st, RxFrag *out);
static int rx_parse_atom(RxParse *st, int *has_atom, RxFrag *out, size_t *atom_pos);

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
    int first = 1, ic = st->flags & 1;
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
                for (int k = c; k <= end; k++) rx_bm_set_case(out->bm, (uint8_t)k, ic);
            } else rx_bm_set_case(out->bm, c, ic);
            continue;
        }
        uint8_t c = st->pat[st->pos++];
        if (st->pos + 1 < st->len && st->pat[st->pos] == '-' && st->pat[st->pos + 1] != ']') {
            st->pos++;
            uint8_t end = 0;
            if (!rx_class_char(st, &end) || end < c) return 0;
            for (int k = c; k <= end; k++) rx_bm_set_case(out->bm, (uint8_t)k, ic);
        } else rx_bm_set_case(out->bm, c, ic);
    }
    return 0;
}

static RxFrag rx_empty_frag(RxParse *st) {
    RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
    size_t ji = rx_emit(&st->prog, j);
    return rx_frag_one(ji, ji);
}

static int rx_parse_atom(RxParse *st, int *has_atom, RxFrag *out, size_t *atom_pos) {
    *has_atom = 0;
    if (st->pos >= st->len) return 1;
    uint8_t c = st->pat[st->pos];
    if (c == '|' || c == ')') return 1;
    if (c == '*' || c == '+' || c == '?' || c == '{') return 0;
    *atom_pos = st->pos;
    if (c == '(') {
        st->pos++;
        int cap_slot = -1;
        if (st->pos < st->len && st->pat[st->pos] == '?') {
            st->pos++;
            if (st->pos < st->len && st->pat[st->pos] == ':') {
                st->pos++;
            } else {
                int nf = st->flags, any = 0;
                while (st->pos < st->len && (st->pat[st->pos] == 'i' || st->pat[st->pos] == 'm' || st->pat[st->pos] == 's')) {
                    if (st->pat[st->pos] == 'i') nf |= 1;
                    else if (st->pat[st->pos] == 'm') nf |= 2;
                    else if (st->pat[st->pos] == 's') nf |= 4;
                    st->pos++; any = 1;
                }
                if (!any) return 0;
                if (st->pos < st->len && st->pat[st->pos] == ')') {
                    st->pos++; st->flags = nf; *out = rx_empty_frag(st); *has_atom = 1; return 1;
                }
                if (st->pos < st->len && st->pat[st->pos] == ':') {
                    st->pos++;
                    int saved = st->flags; st->flags = nf;
                    int ok = rx_parse_alt(st, out);
                    st->flags = saved;
                    if (!ok || st->pos >= st->len || st->pat[st->pos] != ')') { if (ok) free(out->outs); return 0; }
                    st->pos++; *has_atom = 1; return 1;
                }
                return 0;
            }
        } else if (st->next_cap < RX_MAX_CAPS) {
            cap_slot = (int)(st->next_cap++);
        }
        RxFrag inner = {0, NULL, 0, 0};
        if (!rx_parse_alt(st, &inner)) return 0;
        if (st->pos >= st->len || st->pat[st->pos] != ')') { free(inner.outs); return 0; }
        st->pos++;
        if (cap_slot >= 0) {
            RxInst so; memset(&so, 0, sizeof(so)); so.op = RX_SAVE; so.flags = cap_slot * 2;
            size_t soi = rx_emit(&st->prog, so);
            RxInst ji; memset(&ji, 0, sizeof(ji)); ji.op = RX_JMP; ji.a = inner.start;
            rx_emit(&st->prog, ji);
            RxInst sc; memset(&sc, 0, sizeof(sc)); sc.op = RX_SAVE; sc.flags = cap_slot * 2 + 1;
            size_t sci = rx_emit(&st->prog, sc);
            rx_patch(&st->prog, &inner, sci);
            free(inner.outs);
            RxInst jo; memset(&jo, 0, sizeof(jo)); jo.op = RX_JMP; jo.a = SIZE_MAX;
            size_t joi = rx_emit(&st->prog, jo);
            *out = rx_frag_one(soi, joi);
        } else {
            *out = inner;
        }
        *has_atom = 1;
        return 1;
    }
    RxInst ins;
    memset(&ins, 0, sizeof(ins));
    if (c == '[') {
        st->pos++;
        if (!rx_parse_class(st, &ins)) return 0;
    } else if (c == '.') {
        st->pos++; ins.op = RX_ANY; ins.flags = (st->flags & 4) ? 1 : 0;
    } else if (c == '^') {
        st->pos++; ins.op = RX_BOL; ins.flags = (st->flags & 2) ? 1 : 0;
    } else if (c == '$') {
        st->pos++; ins.op = RX_EOL; ins.flags = (st->flags & 2) ? 1 : 0;
    } else if (c == '\\') {
        st->pos++;
        if (st->pos >= st->len) return 0;
        uint8_t esc = st->pat[st->pos++];
        if (esc == 'b' || esc == 'B') {
            ins.op = RX_WB; ins.negate = (esc == 'B');
        } else if ((esc == 'p' || esc == 'P') && st->pos < st->len && st->pat[st->pos] == '{') {
            st->pos++;
            size_t ps = st->pos;
            while (st->pos < st->len && st->pat[st->pos] != '}') st->pos++;
            if (st->pos >= st->len || ps == st->pos) return 0;
            uint8_t prop = st->pat[ps];
            if (prop >= 'a' && prop <= 'z') prop -= 32;
            st->pos++;
            if (prop != 'L' && prop != 'N' && prop != 'Z' && prop != 'P') return 0;
            ins.op = RX_UCLASS; ins.ch = prop; ins.negate = (esc == 'P');
        } else if (rx_fill_esc_class(ins.bm, esc)) {
            ins.op = RX_CLASS;
        } else {
            ins.op = RX_BYTE;
            ins.ch = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
            ins.flags = st->flags & 1;
        }
    } else {
        st->pos++; ins.op = RX_BYTE; ins.ch = c; ins.flags = st->flags & 1;
    }
    size_t idx = rx_emit(&st->prog, ins);
    RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
    size_t jidx = rx_emit(&st->prog, j);
    *out = rx_frag_one(idx, jidx);
    *has_atom = 1;
    return 1;
}

static int rx_clone_atom(RxParse *st, size_t ap, RxFrag *out) {
    size_t cur = st->pos; int ha = 0; size_t dummy = 0;
    st->pos = ap;
    int ok = rx_parse_atom(st, &ha, out, &dummy);
    st->pos = cur;
    return ok && ha;
}

static int rx_parse_brace(RxParse *st, int *min_out, int *has_max, int *max_out) {
    size_t save = st->pos;
    if (st->pos >= st->len || st->pat[st->pos] != '{') return 0;
    st->pos++;
    int mn = 0, mx = 0, digits = 0;
    while (st->pos < st->len && st->pat[st->pos] >= '0' && st->pat[st->pos] <= '9') {
        mn = mn * 10 + (st->pat[st->pos++] - '0'); digits++; if (mn > 64) { st->pos = save; return 0; }
    }
    if (!digits) { st->pos = save; return 0; }
    if (st->pos < st->len && st->pat[st->pos] == '}') { st->pos++; *min_out = mn; *has_max = 1; *max_out = mn; return 1; }
    if (st->pos >= st->len || st->pat[st->pos] != ',') { st->pos = save; return 0; }
    st->pos++;
    if (st->pos < st->len && st->pat[st->pos] == '}') { st->pos++; *min_out = mn; *has_max = 0; return 1; }
    digits = 0;
    while (st->pos < st->len && st->pat[st->pos] >= '0' && st->pat[st->pos] <= '9') {
        mx = mx * 10 + (st->pat[st->pos++] - '0'); digits++; if (mx > 64) { st->pos = save; return 0; }
    }
    if (!digits || mx < mn || st->pos >= st->len || st->pat[st->pos] != '}') { st->pos = save; return 0; }
    st->pos++;
    *min_out = mn; *has_max = 1; *max_out = mx;
    return 1;
}

static int rx_parse_term(RxParse *st, int *has_term, RxFrag *out) {
    int ha = 0; size_t apos = 0;
    RxFrag f = {0, NULL, 0, 0};
    if (!rx_parse_atom(st, &ha, &f, &apos)) return 0;
    if (!ha) { *has_term = 0; return 1; }
    while (st->pos < st->len) {
        uint8_t q = st->pat[st->pos];
        if (q == '*') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(sidx, sidx);
        } else if (q == '+') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(f.start, sidx);
        } else if (q == '?') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_frag_push(&f, sidx);
            f.start = sidx;
        } else if (q == '{') {
            int mn = 0, has_mx = 0, mx = 0;
            if (!rx_parse_brace(st, &mn, &has_mx, &mx)) break;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            int have_seq = 0; RxFrag seq = {0, NULL, 0, 0};
            for (int i = 0; i < mn; i++) {
                RxFrag cp = {0, NULL, 0, 0};
                if (i == 0) { cp = f; f.outs = NULL; }
                else if (!rx_clone_atom(st, apos, &cp)) { if (have_seq) free(seq.outs); return 0; }
                if (!have_seq) { seq = cp; have_seq = 1; }
                else { rx_patch(&st->prog, &seq, cp.start); free(seq.outs); seq.outs = cp.outs; seq.nouts = cp.nouts; seq.cap = cp.cap; }
            }
            if (!has_mx) {
                RxFrag ta = {0, NULL, 0, 0};
                if (mn == 0) { ta = f; f.outs = NULL; }
                else if (!rx_clone_atom(st, apos, &ta)) { if (have_seq) free(seq.outs); return 0; }
                RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
                sp.a = lazy ? SIZE_MAX : ta.start; sp.b = lazy ? ta.start : SIZE_MAX;
                size_t si = rx_emit(&st->prog, sp);
                rx_patch(&st->prog, &ta, si); free(ta.outs);
                RxFrag tl = rx_frag_one(si, si);
                if (!have_seq) { seq = tl; have_seq = 1; }
                else { rx_patch(&st->prog, &seq, tl.start); free(seq.outs); seq.outs = tl.outs; seq.nouts = tl.nouts; seq.cap = tl.cap; }
            } else {
                int extra = mx - mn;
                for (int j = 0; j < extra; j++) {
                    RxFrag oa = {0, NULL, 0, 0};
                    if (mn == 0 && j == 0) { oa = f; f.outs = NULL; }
                    else if (!rx_clone_atom(st, apos, &oa)) { if (have_seq) free(seq.outs); return 0; }
                    RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
                    sp.a = lazy ? SIZE_MAX : oa.start; sp.b = lazy ? oa.start : SIZE_MAX;
                    size_t si = rx_emit(&st->prog, sp);
                    rx_frag_push(&oa, si); oa.start = si;
                    if (!have_seq) { seq = oa; have_seq = 1; }
                    else { rx_patch(&st->prog, &seq, oa.start); free(seq.outs); seq.outs = oa.outs; seq.nouts = oa.nouts; seq.cap = oa.cap; }
                }
            }
            if (!have_seq) seq = rx_empty_frag(st);
            free(f.outs); f = seq;
        } else break;
    }
    *out = f; *has_term = 1;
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

static int rx_compile_flags(const char *pat, size_t plen, const char *fl, RxProg *out) {
    RxParse st;
    st.pat = (const uint8_t *)pat; st.len = plen; st.pos = 0; st.next_cap = 1; st.flags = 0;
    if (fl) for (const char *q = fl; *q; q++) {
        if (*q == 'i') st.flags |= 1; else if (*q == 'm') st.flags |= 2; else if (*q == 's') st.flags |= 4;
    }
    memset(&st.prog, 0, sizeof(st.prog));
    RxInst so; memset(&so, 0, sizeof(so)); so.op = RX_SAVE; so.flags = 0;
    size_t start_pc = rx_emit(&st.prog, so);
    RxInst js; memset(&js, 0, sizeof(js)); js.op = RX_JMP; js.a = SIZE_MAX;
    size_t js_idx = rx_emit(&st.prog, js);
    RxFrag root = {0, NULL, 0, 0};
    if (!rx_parse_alt(&st, &root)) { free(st.prog.prog); return 0; }
    if (st.pos != st.len) { free(root.outs); free(st.prog.prog); return 0; }
    st.prog.prog[js_idx].a = root.start;
    RxInst sc; memset(&sc, 0, sizeof(sc)); sc.op = RX_SAVE; sc.flags = 1;
    size_t sci = rx_emit(&st.prog, sc);
    rx_patch(&st.prog, &root, sci);
    free(root.outs);
    RxInst m; memset(&m, 0, sizeof(m)); m.op = RX_MATCH;
    rx_emit(&st.prog, m);
    st.prog.start = start_pc;
    st.prog.num_caps = st.next_cap < RX_MAX_CAPS ? st.next_cap : RX_MAX_CAPS;
    *out = st.prog;
    return 1;
}
static int rx_compile(const char *pat, size_t plen, RxProg *out) { return rx_compile_flags(pat, plen, NULL, out); }

typedef struct { size_t pc; int wait; ptrdiff_t caps[RX_MAX_CAPS * 2]; } RxThread;

static size_t rx_utf8_len_at(const uint8_t *t, size_t tlen, size_t pos, uint32_t *cp_out) {
    uint8_t c = t[pos];
    if (c < 0x80) { *cp_out = c; return 1; }
    if ((c & 0xE0) == 0xC0 && pos + 1 < tlen) { *cp_out = ((uint32_t)(c & 0x1F) << 6) | (t[pos+1] & 0x3F); return 2; }
    if ((c & 0xF0) == 0xE0 && pos + 2 < tlen) { *cp_out = ((uint32_t)(c & 0x0F) << 12) | ((uint32_t)(t[pos+1] & 0x3F) << 6) | (t[pos+2] & 0x3F); return 3; }
    if ((c & 0xF8) == 0xF0 && pos + 3 < tlen) { *cp_out = ((uint32_t)(c & 0x07) << 18) | ((uint32_t)(t[pos+1] & 0x3F) << 12) | ((uint32_t)(t[pos+2] & 0x3F) << 6) | (t[pos+3] & 0x3F); return 4; }
    *cp_out = c; return 1;
}
static int rx_match_uprop(uint8_t prop, uint32_t cp) {
    if (cp < 0x80) {
        uint8_t b = (uint8_t)cp;
        if (prop == 'L') return (b >= 'A' && b <= 'Z') || (b >= 'a' && b <= 'z');
        if (prop == 'N') return (b >= '0' && b <= '9');
        if (prop == 'Z') return b == ' ' || b == '\t' || b == '\n' || b == '\r';
        if (prop == 'P') return !rx_is_alnum(b) && b > ' ' && b < 0x7f;
        return 0;
    }
    return prop == 'L';
}

static void rx_add_thread(const RxProg *rx, RxThread *list, size_t *llen, size_t *seen, size_t gen,
                          size_t pc, size_t pos, const uint8_t *txt, size_t tlen, const ptrdiff_t caps[RX_MAX_CAPS * 2]) {
    if (seen[pc] == gen) return;
    seen[pc] = gen;
    const RxInst *ins = &rx->prog[pc];
    if (ins->op == RX_JMP) {
        rx_add_thread(rx, list, llen, seen, gen, ins->a, pos, txt, tlen, caps);
    } else if (ins->op == RX_SPLIT) {
        rx_add_thread(rx, list, llen, seen, gen, ins->a, pos, txt, tlen, caps);
        rx_add_thread(rx, list, llen, seen, gen, ins->b, pos, txt, tlen, caps);
    } else if (ins->op == RX_SAVE) {
        ptrdiff_t nc[RX_MAX_CAPS * 2]; memcpy(nc, caps, sizeof nc);
        if (ins->flags >= 0 && ins->flags < RX_MAX_CAPS * 2) nc[ins->flags] = (ptrdiff_t)pos;
        rx_add_thread(rx, list, llen, seen, gen, pc + 1, pos, txt, tlen, nc);
    } else if (ins->op == RX_BOL) {
        if (pos == 0 || (ins->flags && pos > 0 && txt[pos - 1] == '\n'))
            rx_add_thread(rx, list, llen, seen, gen, pc + 1, pos, txt, tlen, caps);
    } else if (ins->op == RX_EOL) {
        if (pos == tlen || (ins->flags && pos < tlen && txt[pos] == '\n'))
            rx_add_thread(rx, list, llen, seen, gen, pc + 1, pos, txt, tlen, caps);
    } else if (ins->op == RX_WB) {
        int pw = (pos > 0 && rx_is_word(txt[pos - 1]));
        int nw = (pos < tlen && rx_is_word(txt[pos]));
        if ((pw != nw) ^ ins->negate) rx_add_thread(rx, list, llen, seen, gen, pc + 1, pos, txt, tlen, caps);
    } else {
        RxThread th; th.pc = pc; th.wait = 0; memcpy(th.caps, caps, sizeof th.caps);
        list[(*llen)++] = th;
    }
}

static int rx_match_caps_at(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t start, ptrdiff_t best_caps[RX_MAX_CAPS * 2]) {
    size_t n = rx->len;
    RxThread *clist = (RxThread *)malloc(n * sizeof(RxThread));
    RxThread *nlist = (RxThread *)malloc(n * sizeof(RxThread));
    size_t *seen = (size_t *)calloc(n, sizeof(size_t));
    size_t clen = 0, gen = 1;
    int matched = 0;
    ptrdiff_t init_c[RX_MAX_CAPS * 2];
    for (int i = 0; i < RX_MAX_CAPS * 2; i++) init_c[i] = -1;
    rx_add_thread(rx, clist, &clen, seen, gen, rx->start, start, txt, tlen, init_c);

    for (size_t i = start; i <= tlen && clen > 0; i++) {
        size_t nlen = 0; gen++;
        int has_b = (i < tlen);
        for (size_t k = 0; k < clen; k++) {
            RxThread *th = &clist[k];
            if (th->wait > 0) {
                if (has_b) {
                    if (th->wait == 1) rx_add_thread(rx, nlist, &nlen, seen, gen, th->pc + 1, i + 1, txt, tlen, th->caps);
                    else { th->wait--; nlist[nlen++] = *th; }
                }
                continue;
            }
            const RxInst *ins = &rx->prog[th->pc];
            if (ins->op == RX_MATCH) { memcpy(best_caps, th->caps, sizeof(ptrdiff_t) * RX_MAX_CAPS * 2); matched = 1; break; }
            if (!has_b) continue;
            uint8_t b = txt[i];
            if (ins->op == RX_BYTE) {
                int eq = ins->flags ? (rx_tolower(b) == rx_tolower(ins->ch)) : (b == ins->ch);
                if (eq) rx_add_thread(rx, nlist, &nlen, seen, gen, th->pc + 1, i + 1, txt, tlen, th->caps);
            } else if (ins->op == RX_ANY) {
                if (ins->flags || b != '\n') rx_add_thread(rx, nlist, &nlen, seen, gen, th->pc + 1, i + 1, txt, tlen, th->caps);
            } else if (ins->op == RX_CLASS) {
                if (rx_bm_has(ins->bm, b) ^ ins->negate) rx_add_thread(rx, nlist, &nlen, seen, gen, th->pc + 1, i + 1, txt, tlen, th->caps);
            } else if (ins->op == RX_UCLASS) {
                uint32_t cp = 0; size_t ul = rx_utf8_len_at(txt, tlen, i, &cp);
                if (rx_match_uprop(ins->ch, cp) ^ ins->negate) {
                    if (ul == 1) rx_add_thread(rx, nlist, &nlen, seen, gen, th->pc + 1, i + 1, txt, tlen, th->caps);
                    else { RxThread nx = *th; nx.wait = (int)(ul - 1); nlist[nlen++] = nx; }
                }
            }
        }
        RxThread *tmp = clist; clist = nlist; nlist = tmp; clen = nlen;
    }
    free(clist); free(nlist); free(seen);
    return matched;
}

static int rx_find_caps_from(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t from, ptrdiff_t caps[RX_MAX_CAPS * 2]) {
    for (size_t s = from; s <= tlen; s++) {
        if (rx_match_caps_at(rx, txt, tlen, s, caps)) return 1;
    }
    return 0;
}
static int rx_find_from(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t from, size_t *ms, size_t *me) {
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    if (!rx_find_caps_from(rx, txt, tlen, from, caps)) return 0;
    *ms = (size_t)caps[0]; *me = (size_t)caps[1]; return 1;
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

static void rx_expand_repl(const char *t, const ptrdiff_t caps[RX_MAX_CAPS * 2], const char *r, size_t rn, JBuf *out) {
    size_t i = 0;
    while (i < rn) {
        if (r[i] == '$' && i + 1 < rn) {
            uint8_t nx = (uint8_t)r[i + 1];
            if (nx == '$') { jb_putc(out, '$'); i += 2; continue; }
            if (nx >= '0' && nx <= '9') {
                size_t g = (size_t)(nx - '0');
                if (g < RX_MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2])
                    jb_put_mem(out, t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2]));
                i += 2; continue;
            }
            if (nx == '{') {
                size_t j = i + 2; size_t g = 0;
                while (j < rn && r[j] >= '0' && r[j] <= '9') { g = g * 10 + (size_t)(r[j] - '0'); j++; }
                if (j > i + 2 && j < rn && r[j] == '}') {
                    if (g < RX_MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2])
                        jb_put_mem(out, t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2]));
                    i = j + 1; continue;
                }
            }
        }
        jb_putc(out, r[i++]);
    }
}

typedef struct { int active; RxProg rx; } LumenRxSlot;
/* Handle tables (regex, process spawns, TLS) are shared by every thread. Slots
   are allocated one by one and the directory of pointers never moves, so a
   slot pointer stays valid while another thread opens a handle; allocation
   and release hold lumen_slot_tables_lock (spawns use lumen_l1_lock). */
#define LUMEN_HANDLE_SLOTS 65536
static LumenLock lumen_slot_tables_lock = LUMEN_LOCK_INIT;
static LumenRxSlot *lumen_rx_handles[LUMEN_HANDLE_SLOTS];
static size_t lumen_rx_cap = 0;

LumenVal lumen_regex_compile_flags(LumenVal pv, LumenVal fv) {
    size_t pn = 0, fn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *f = rt_str_ptr(fv, &fn);
    RxProg rx;
    if (!rx_compile_flags(p, pn, f, &rx)) return lumen_from_int(0);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_rx_cap; i++) if (!lumen_rx_handles[i]->active) { id = i; break; }
    if (id == 0) {
        size_t old = lumen_rx_cap, ncap = old == 0 ? 16 : old * 2;
        if (ncap > LUMEN_HANDLE_SLOTS) ncap = LUMEN_HANDLE_SLOTS;
        if (old >= ncap) lumen_die("too many open handles");
        for (size_t j = old; j < ncap; j++) { lumen_rx_handles[j] = (LumenRxSlot *)calloc(1, sizeof(LumenRxSlot)); if (!lumen_rx_handles[j]) lumen_die("out of memory"); }
        lumen_rx_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_rx_handles[id]->active = 1; lumen_rx_handles[id]->rx = rx;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)id);
}
LumenVal lumen_regex_compile(LumenVal pv) { return lumen_regex_compile_flags(pv, lumen_str_new("")); }
LumenVal lumen_regex_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "regex.free");
    if (id > 0 && (size_t)id < lumen_rx_cap && lumen_rx_handles[id]->active) {
        free(lumen_rx_handles[id]->rx.prog); lumen_rx_handles[id]->rx.prog = NULL; lumen_rx_handles[id]->active = 0;
    }
    return lumen_nil();
}
static const RxProg *rx_get_handle(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "regex: invalid handle");
    if (id <= 0 || (size_t)id >= lumen_rx_cap || !lumen_rx_handles[id]->active) lumen_die("regex: invalid handle");
    return &lumen_rx_handles[id]->rx;
}

static LumenVal rx_caps_list(const RxProg *rx, const char *t, size_t tn) {
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    LumenVal lst = lumen_list_new(0);
    if (!rx_find_caps_from(rx, (const uint8_t *)t, tn, 0, caps)) return lst;
    for (size_t g = 0; g < rx->num_caps; g++) {
        if (caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2] && (size_t)caps[g * 2 + 1] <= tn)
            lumen_list_push(lst, lumen_str_new_len(t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2])));
        else lumen_list_push(lst, lumen_nil());
    }
    return lst;
}
static LumenVal rx_replace_all_prog(const RxProg *rx, const char *t, size_t tn, const char *r, size_t rn) {
    JBuf out; jb_init(&out);
    size_t last_emit = 0, pos = 0;
    while (pos <= tn) {
        ptrdiff_t caps[RX_MAX_CAPS * 2];
        if (!rx_find_caps_from(rx, (const uint8_t *)t, tn, pos, caps)) break;
        size_t s = (size_t)caps[0], e = (size_t)caps[1];
        if (s > last_emit) jb_put_mem(&out, t + last_emit, s - last_emit);
        rx_expand_repl(t, caps, r, rn, &out);
        last_emit = e;
        if (e > s) pos = e;
        else if (s < tn) { size_t adv = rx_utf8_step(t, tn, s); jb_put_mem(&out, t + s, adv); last_emit = s + adv; pos = s + adv; }
        else break;
    }
    if (last_emit < tn) jb_put_mem(&out, t + last_emit, tn - last_emit);
    LumenVal v = lumen_str_new_len(out.p, out.len); rt_scratch_xfree(out.p); return v;
}

LumenVal lumen_regex_captures(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0; const char *p = rt_str_ptr(pv, &pn), *t = rt_str_ptr(tv, &tn);
    RxProg rx; if (!rx_compile(p, pn, &rx)) return lumen_list_new(0);
    LumenVal res = rx_caps_list(&rx, t, tn); free(rx.prog); return res;
}
LumenVal lumen_regex_match_compiled(LumenVal hv, LumenVal tv) {
    const RxProg *rx = rx_get_handle(hv); size_t tn = 0; const char *t = rt_str_ptr(tv, &tn);
    size_t s = 0, e = 0; return lumen_bool(rx_find_from(rx, (const uint8_t *)t, tn, 0, &s, &e));
}
LumenVal lumen_regex_find_compiled(LumenVal hv, LumenVal tv) {
    const RxProg *rx = rx_get_handle(hv); size_t tn = 0; const char *t = rt_str_ptr(tv, &tn);
    size_t s = 0, e = 0; return rx_find_from(rx, (const uint8_t *)t, tn, 0, &s, &e) ? lumen_str_new_len(t + s, e - s) : lumen_nil();
}
LumenVal lumen_regex_captures_compiled(LumenVal hv, LumenVal tv) {
    const RxProg *rx = rx_get_handle(hv); size_t tn = 0; const char *t = rt_str_ptr(tv, &tn);
    return rx_caps_list(rx, t, tn);
}
LumenVal lumen_regex_replace_compiled(LumenVal hv, LumenVal tv, LumenVal rv) {
    const RxProg *rx = rx_get_handle(hv); size_t tn = 0, rn = 0;
    const char *t = rt_str_ptr(tv, &tn), *r = rt_str_ptr(rv, &rn);
    return rx_replace_all_prog(rx, t, tn, r, rn);
}

LumenVal lumen_regex_replace(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_str_new_len(t, tn);
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    if (!rx_find_caps_from(&rx, (const uint8_t *)t, tn, 0, caps)) {
        free(rx.prog);
        return lumen_str_new_len(t, tn);
    }
    free(rx.prog);
    JBuf out; jb_init(&out);
    size_t s = (size_t)caps[0], e = (size_t)caps[1];
    if (s) jb_put_mem(&out, t, s);
    rx_expand_repl(t, caps, r, rn, &out);
    if (tn > e) jb_put_mem(&out, t + e, tn - e);
    LumenVal v = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p);
    return v;
}

LumenVal lumen_regex_replace_all(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    if (!rx_compile(p, pn, &rx)) return lumen_str_new_len(t, tn);
    LumenVal v = rx_replace_all_prog(&rx, t, tn, r, rn);
    free(rx.prog);
    return v;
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

/* Why CreateProcess failed, in the words the interpreter and VM use. Release
   with free. */
static char *rt_win_spawn_error(DWORD code, const char *program) {
    if (code == ERROR_FILE_NOT_FOUND) {
        if (!strpbrk(program, "/\\")) return strdup("program not found");
        /* CreateProcess says this for a missing folder too; the path says which. */
        if (lumen_win_file_attributes(program) == INVALID_FILE_ATTRIBUTES) code = GetLastError();
    }
    wchar_t wide[512];
    DWORD n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, code,
                             0, wide, 512, NULL);
    while (n > 0 && iswspace(wide[n - 1])) n--;
    wide[n] = 0;
    char *text = lumen_narrow(wide, 0);
    char out[1600];
    snprintf(out, sizeof(out), "%s (os error %lu)", text && *text ? text : "process spawn failed",
             (unsigned long)code);
    free(text);
    return strdup(out);
}

static void rt_win_spawn(const char *program, const char *cmdline, int64_t *out_status, char **so, size_t *sol, char **se, size_t *sel) {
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

    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof(si));
    memset(&pi, 0, sizeof(pi));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = outWr;
    si.hStdError = errWr;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);

    wchar_t *wide_cmd = lumen_wide(cmdline);
    BOOL ok = wide_cmd && CreateProcessW(NULL, wide_cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    DWORD err = wide_cmd ? GetLastError() : ERROR_NOT_ENOUGH_MEMORY;
    free(wide_cmd);
    CloseHandle(outWr);
    CloseHandle(errWr);
    if (!ok) {
        CloseHandle(outRd);
        CloseHandle(errRd);
        *out_status = -1;
        *so = (char *)calloc(1, 1); *sol = 0;
        *se = rt_win_spawn_error(err, program); *sel = strlen(*se);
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
    rt_win_spawn(cmd, cmdline, &st, &so, &sol, &se, &sel);
    free(cmdline);
    LumenVal m = rt_proc_map(st, so, sol, se, sel);
    free(so); free(se);
    return m;
#else
    char **argv = (char **)calloc(args->len + 2, sizeof(char *));
    if (!argv) return rt_proc_map(-1, "", 0, "out of memory", 13);
    argv[0] = (char *)cmd;
    for (size_t i = 0; i < args->len; i++) argv[i + 1] = (char *)lumen_cstr(args->items[i]);
    int op[2], ep[2];
    if (pipe(op) != 0) { free(argv); return rt_proc_map(-1, "", 0, "pipe failed", 11); }
    if (pipe(ep) != 0) { close(op[0]); close(op[1]); free(argv); return rt_proc_map(-1, "", 0, "pipe failed", 11); }
    pid_t pid = fork();
    if (pid == 0) {
        dup2(op[1], STDOUT_FILENO);
        dup2(ep[1], STDERR_FILENO);
        close(op[0]); close(op[1]); close(ep[0]); close(ep[1]);
        execvp(cmd, argv);
        _exit(127);
    }
    free(argv);
    close(op[1]); close(ep[1]);
    if (pid < 0) {
        close(op[0]); close(ep[0]);
        return rt_proc_map(-1, "", 0, "fork failed", 11);
    }
    size_t ocap=256, olen=0, ecap=256, elen=0;
    char *ob = (char *)malloc(ocap), *eb = (char *)malloc(ecap), tmp[4096];
    struct pollfd fds[2];
    fds[0].fd = op[0]; fds[0].events = POLLIN;
    fds[1].fd = ep[0]; fds[1].events = POLLIN;
    int open_cnt = 2;
    while (open_cnt > 0) {
        int pr = poll(fds, 2, -1);
        if (pr < 0) {
            if (errno == EINTR) continue;
            break;
        }
        for (int k = 0; k < 2; k++) {
            if (fds[k].fd >= 0 && (fds[k].revents & (POLLIN | POLLHUP | POLLERR))) {
                ssize_t r = read(fds[k].fd, tmp, sizeof(tmp));
                if (r < 0 && errno == EINTR) continue;
                if (r > 0) {
                    if (k == 0) {
                        if (olen + (size_t)r + 1 > ocap) { while (ocap < olen + (size_t)r + 1) ocap *= 2; ob = (char *)realloc(ob, ocap); }
                        memcpy(ob + olen, tmp, (size_t)r); olen += (size_t)r;
                    } else {
                        if (elen + (size_t)r + 1 > ecap) { while (ecap < elen + (size_t)r + 1) ecap *= 2; eb = (char *)realloc(eb, ecap); }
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
    if (fds[0].fd >= 0) close(fds[0].fd);
    if (fds[1].fd >= 0) close(fds[1].fd);
    int wst = 0;
    while (waitpid(pid, &wst, 0) < 0 && errno == EINTR) {}
    int64_t code = WIFEXITED(wst) ? WEXITSTATUS(wst) : (WIFSIGNALED(wst) ? (128 + WTERMSIG(wst)) : -1);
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
    rt_win_spawn("cmd.exe", cmdline, &st, &so, &sol, &se, &sel);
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
            if (stat(name, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG
#ifndef _WIN32
                && access(name, X_OK) == 0
#endif
            ) return lumen_path_normalize(nv);
            return lumen_nil();
        }
    }
    char *pcopy = rt_getenv_dup("PATH");
    if (!pcopy) return lumen_nil();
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
            if (stat(cand, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG
#ifndef _WIN32
                && access(cand, X_OK) == 0
#endif
            ) {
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

static LumenVal rt_winhttp_err(const char *msg, int wrap_result) {
    if (!wrap_result) return lumen_nil();
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(msg ? msg : "http error"));
    return m;
}

static LumenVal rt_winhttp_request_ex_impl(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len, int64_t timeout_ms, int wrap_result) {
    HMODULE hm = LoadLibraryA("winhttp.dll");
    if (!hm) return rt_winhttp_err("could not load winhttp.dll", wrap_result);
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
        return rt_winhttp_err("winhttp.dll missing expected entry points", wrap_result);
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
    if (!pCrack(wurl, 0, 0, &uc)) { free(wurl); free(wmethod); return rt_winhttp_err("could not parse URL", wrap_result); }

    const wchar_t wagent[] = { 'l','u','m','e','n', 0 };
    LumenHInternet ses = pOpen(wagent, 4, NULL, NULL, 0);
    if (!ses) { free(wurl); free(wmethod); return rt_winhttp_err("could not open HTTP session", wrap_result); }
    LumenHInternet con = pConnect(ses, host, uc.nPort, 0);
    if (!con) { pClose(ses); free(wurl); free(wmethod); return rt_winhttp_err("could not connect", wrap_result); }
    DWORD sec = (uc.nScheme == 2) ? 0x00800000U : 0;
    LumenHInternet req = pOpenReq(con, wmethod, path, NULL, NULL, NULL, sec);
    free(wurl); free(wmethod);
    if (!req) { pClose(con); pClose(ses); return rt_winhttp_err("could not create HTTP request", wrap_result); }

    DWORD tmo = (timeout_ms > 0) ? (DWORD)timeout_ms : 30000U;
    pSetOpt(req, 2, &tmo, sizeof(tmo));
    pSetOpt(req, 5, &tmo, sizeof(tmo));
    pSetOpt(req, 6, &tmo, sizeof(tmo));
    DWORD redir = 1U;
    pSetOpt(req, 88, &redir, sizeof(redir));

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
    if (!ok) { pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("request failed", wrap_result); }

    DWORD status = 0, slen = sizeof(status);
    if (!pQryHdr(req, 19U | 0x20000000U, NULL, &status, &slen, NULL)) {
        pClose(req); pClose(con); pClose(ses);
        return rt_winhttp_err("could not read HTTP status", wrap_result);
    }

    LumenVal resp_hdrs = lumen_map_new();
    LumenVal resp_hdrs_all = lumen_map_new();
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
                            LumenVal ks = lumen_str_new(line);
                            LumenVal vs = lumen_str_new(val);
                            lumen_map_set(resp_hdrs, ks, vs);
                            LumenVal lst = lumen_map_get(resp_hdrs_all, ks);
                            if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                                lst = lumen_list_new(1);
                                lumen_map_set(resp_hdrs_all, ks, lst);
                            }
                            lumen_list_push(lst, vs);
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
        if (!pQryAvail(req, &avail)) { free(dbuf); pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("could not read response", wrap_result); }
        if (avail == 0) break;
        if (dlen + avail + 1 > dcap) { while (dcap < dlen + avail + 1) dcap *= 2; dbuf = (char *)realloc(dbuf, dcap); }
        DWORD got = 0;
        if (!pRead(req, dbuf + dlen, avail, &got) || got == 0) { free(dbuf); pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("could not read response body", wrap_result); }
        dlen += got;
    }
    pClose(req); pClose(con); pClose(ses);

    LumenVal res = lumen_map_new();
    lumen_map_set(res, lumen_str_new("status"), lumen_from_int((int64_t)status));
    lumen_map_set(res, lumen_str_new("body"), lumen_str_new_len(dbuf, dlen));
    lumen_map_set(res, lumen_str_new("headers"), resp_hdrs);
    if (wrap_result) {
        lumen_map_set(res, lumen_str_new("headers_all"), resp_hdrs_all);
        lumen_map_set(res, lumen_str_new("ok"), lumen_true());
    } else {
        lumen_map_set(res, lumen_str_new("ok"), lumen_bool(status >= 200 && status < 300));
    }
    free(dbuf);
    return res;
}

static LumenVal rt_winhttp_request(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len) {
    return rt_winhttp_request_ex_impl(method, url, headers_val, body, body_len, 0, 0);
}
#else
static LumenVal rt_posix_http_request_ex_impl(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len, int64_t timeout_ms, int wrap_result);
#endif

LumenVal lumen_http_request(LumenVal mv, LumenVal uv, LumenVal hv, LumenVal bv) {
    size_t bn = 0;
    const char *method = lumen_cstr(mv);
    const char *url = lumen_cstr(uv);
    const char *body = rt_str_ptr(bv, &bn);
#ifdef _WIN32
    return rt_winhttp_request(method, url, hv, body, bn);
#else
    return rt_posix_http_request_ex_impl(method, url, hv, body, bn, 0, 0);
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
static LUMEN_TLS char lumen_dl_err_buf[1024] = {0};

LumenVal lumen_cffi_dlopen(LumenVal path_v) {
    const char *p = as_str(path_v)->data;
    if (!p || !*p) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "dlopen: empty path");
        return lumen_from_int(0);
    }
#ifdef _WIN32
    wchar_t *wide = lumen_wide(p);
    HMODULE h = wide ? LoadLibraryW(wide) : NULL;
    DWORD err = wide ? GetLastError() : ERROR_NOT_ENOUGH_MEMORY;
    free(wide);
    if (!h) {
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf),
                 "dlopen('%s') failed: Win32 error %lu", p, (unsigned long)err);
        return lumen_from_int(0);
    }
    lumen_dl_err_buf[0] = '\0';
    return lumen_from_int((int64_t)(uintptr_t)h);
#elif !defined(__wasi__)
    void *h = dlopen(p, RTLD_LAZY);
    if (!h) {
        const char *e = dlerror();
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "%s", e ? e : "dlopen failed");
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
#elif !defined(__wasi__)
    void *p = dlsym((void *)h, s);
    if (!p) {
        const char *e = dlerror();
        snprintf(lumen_dl_err_buf, sizeof(lumen_dl_err_buf), "%s", e ? e : "dlsym failed");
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
#elif !defined(__wasi__)
    return lumen_bool(dlclose((void *)h) == 0);
#else
    return lumen_bool(0);
#endif
}

LumenVal lumen_cffi_dlerror(void) {
    return lumen_str_new(lumen_dl_err_buf);
}

LumenVal lumen_cffi_last_error(void) {
#ifdef _WIN32
    return lumen_from_int((int64_t)GetLastError());
#else
    return lumen_from_int((int64_t)errno);
#endif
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

LumenVal lumen_cffi_call_raw(LumenVal fn_v, LumenVal args_v, LumenVal ret_kind_v) {
    uintptr_t f = (uintptr_t)lumen_mem_addr(fn_v, "cffi.call_raw: fn_ptr must be int");
    if (!f) lumen_die("cffi.call_raw: null function pointer");
    int64_t rk = lumen_require_int(ret_kind_v, "cffi.call_raw: ret_kind must be int");
    if (!lumen_is_ptr(args_v) || obj_kind(args_v) != OBJ_LIST)
        lumen_die("cffi.call_raw: args must be a list of integer or pointer words");
    LumenList *args = (LumenList *)unbox_ptr(args_v);
    if (args->len > 16) lumen_die("cffi.call_raw: max 16 arguments");
    int64_t argc = (int64_t)args->len;
    int64_t words[16] = {0};
    for (int64_t i = 0; i < argc; i++) {
        LumenVal item = args->items[i];
        if (!is_int(item)) {
            if (is_double(item) || item == LUMEN_CANON_NAN)
                lumen_die("cffi.call_raw: floating-point arguments are unsupported; use typed extern declarations");
            lumen_die("cffi.call_raw: arguments must be integer or pointer words");
        }
        words[i] = lumen_to_int(item);
    }
    int64_t out_xmm = 0;
#if defined(__x86_64__) && defined(_WIN32)
    int64_t rax = rt_raw_win64_call((void *)f, words, argc, &out_xmm);
#elif !defined(_WIN32) && (defined(__x86_64__) || defined(__aarch64__)) && (defined(__GNUC__) || defined(__clang__))
    int64_t rax = lumen_raw_ffi_call((void *)f, argc, words, &out_xmm);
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
        for (size_t k = 0; k < d->len; k++) gc_mark_child(d->items[(d->head + k) % d->cap]);
    }
    for (size_t i = 0; i < lumen_heaps_cap; i++) {
        LumenHeapSlot *h = &lumen_heaps[i];
        if (!h->active) continue;
        for (size_t k = 0; k < h->len; k++) gc_mark_child(h->items[k]);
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
    rt_scratch_free(d);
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
    rt_scratch_free(d);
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
    rt_scratch_free(d);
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
LumenVal lumen_io_flush_stdout(void) {
    fflush(stdout);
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
#ifdef _WIN32
    return lumen_bool(signal(s, lumen_sig_handler) != SIG_ERR);
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = lumen_sig_handler;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;
    return lumen_bool(sigaction(s, &sa, NULL) == 0);
#endif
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
    DWORD attr = lumen_win_file_attributes(t);
    DWORD flags = (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY)) ? 1u : 0u;
    wchar_t *wl = lumen_wide(l), *wt = lumen_wide(t);
    int ok = wl && wt &&
             (CreateSymbolicLinkW(wl, wt, flags | 2u) != 0 || CreateSymbolicLinkW(wl, wt, flags) != 0);
    free(wl);
    free(wt);
    return lumen_bool(ok);
#else
    return lumen_bool(symlink(t, l) == 0);
#endif
}
LumenVal lumen_fs_readlink(LumenVal pv) {
    const char *p = lumen_cstr(pv);
    if (!p) return lumen_nil();
#ifdef _WIN32
    HANDLE h = lumen_win_create_file(p, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                     OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    if (h == INVALID_HANDLE_VALUE) return lumen_nil();
    wchar_t buf[1024];
    DWORD n = GetFinalPathNameByHandleW(h, buf, 1024, 0);
    CloseHandle(h);
    if (n == 0 || n >= 1024) return lumen_nil();
    char *res = lumen_narrow(wcsncmp(buf, L"\\\\?\\", 4) == 0 ? buf + 4 : buf, 0);
    return res ? rt_str_take(res) : lumen_nil();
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
    struct stat st;
    if (stat(p, &st) != 0) return lumen_nil();
    DWORD attr = lumen_win_file_attributes(p);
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
    return lumen_bool(lumen_win_chmod(p, (m & 0200) ? (_S_IREAD | _S_IWRITE) : _S_IREAD) == 0);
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
        int fd = lumen_win_open(path, _O_CREAT | _O_EXCL | _O_RDWR | _O_BINARY, _S_IREAD | _S_IWRITE);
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
    return lumen_bool(lumen_win_chdir(p) == 0);
#else
    return lumen_bool(chdir(p) == 0);
#endif
}
LumenVal lumen_os_environ(void) {
    LumenVal m = lumen_map_new();
#ifdef _WIN32
    /* The C library's _environ is in the ANSI code page. Copy the process
       environment into recorded scratch memory, so a raise releases it. */
    wchar_t *block = GetEnvironmentStringsW();
    if (!block) return m;
    size_t units = 0;
    while (block[units]) units += wcslen(block + units) + 1;
    wchar_t *copy = (wchar_t *)malloc((units + 1) * sizeof(wchar_t));
    if (copy) memcpy(copy, block, (units + 1) * sizeof(wchar_t));
    FreeEnvironmentStringsW(block);
    if (!copy) return m;
    rt_scratch_add(copy);
    for (wchar_t *e = copy; *e;) {
        wchar_t *next = e + wcslen(e) + 1;
        /* Names such as "=C:" start with the separator. */
        wchar_t *eq = wcschr(e + 1, L'=');
        if (eq) {
            *eq = 0;
            char *ks = lumen_narrow(e, 0), *vs = lumen_narrow(eq + 1, 0);
            if (ks && vs) {
                rt_scratch_add(vs);
                LumenVal k = rt_str_take(ks);
                rt_scratch_forget(vs);
                LumenVal v = rt_str_take(vs);
                lumen_map_set(m, k, v);
            } else {
                free(ks);
                free(vs);
            }
        }
        e = next;
    }
    rt_scratch_free(copy);
#else
    extern char **environ;
    char **env = environ;
    if (env) {
        for (size_t i = 0; env[i]; i++) {
            const char *eq = strchr(env[i], '=');
            if (!eq || eq == env[i]) continue;
            LumenVal k = lumen_str_new_len(env[i], (size_t)(eq - env[i]));
            LumenVal v = lumen_str_new(eq + 1);
            lumen_map_set(m, k, v);
        }
    }
#endif
    return m;
}
LumenVal lumen_os_homedir(void) {
#ifdef _WIN32
    char *h = rt_getenv_dup("USERPROFILE");
    if (!h || !h[0]) { free(h); h = rt_getenv_dup("HOME"); }
#else
    char *h = rt_getenv_dup("HOME");
#endif
    return h ? rt_str_take(h) : lumen_str_new("");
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
static LumenSpawnSlot *lumen_spawns[LUMEN_HANDLE_SLOTS];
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
    STARTUPINFOW si; memset(&si, 0, sizeof(si)); si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES; si.hStdInput = in_r; si.hStdOutput = out_w; si.hStdError = err_w;
    PROCESS_INFORMATION pi; memset(&pi, 0, sizeof(pi));
    wchar_t *wide_cmd = lumen_wide(cmdline);
    BOOL ok = wide_cmd && CreateProcessW(NULL, wide_cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    free(wide_cmd);
    free(cmdline);
    CloseHandle(in_r); CloseHandle(out_w); CloseHandle(err_w);
    if (!ok) { CloseHandle(in_w); CloseHandle(out_r); CloseHandle(err_r); return lumen_from_int(0); }
    CloseHandle(pi.hThread);
#else
    char **argv = (char **)malloc((al->len + 2) * sizeof(char *));
    if (!argv) return lumen_from_int(0);
    argv[0] = (char *)cmd;
    for (size_t i = 0; i < al->len; i++) argv[i + 1] = (char *)lumen_cstr(al->items[i]);
    argv[al->len + 1] = NULL;
    int p_in[2], p_out[2], p_err[2];
    if (pipe(p_in) != 0) { free(argv); return lumen_from_int(0); }
    if (pipe(p_out) != 0) { close(p_in[0]); close(p_in[1]); free(argv); return lumen_from_int(0); }
    if (pipe(p_err) != 0) { close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); free(argv); return lumen_from_int(0); }
    pid_t pid = fork();
    if (pid == 0) {
        dup2(p_in[0], STDIN_FILENO); dup2(p_out[1], STDOUT_FILENO); dup2(p_err[1], STDERR_FILENO);
        close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); close(p_err[0]); close(p_err[1]);
        execvp(cmd, argv);
        _exit(127);
    }
    free(argv);
    close(p_in[0]); close(p_out[1]); close(p_err[1]);
    if (pid < 0) { close(p_in[1]); close(p_out[0]); close(p_err[0]); return lumen_from_int(0); }
#endif
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_spawns_cap; i++) { if (!lumen_spawns[i]->active) { id = i; break; } }
    if (id == 0) {
        size_t old = lumen_spawns_cap, ncap = old == 0 ? 16 : old * 2;
        if (ncap > LUMEN_HANDLE_SLOTS) ncap = LUMEN_HANDLE_SLOTS;
        if (old >= ncap) lumen_die("too many open handles");
        for (size_t j = old; j < ncap; j++) { lumen_spawns[j] = (LumenSpawnSlot *)calloc(1, sizeof(LumenSpawnSlot)); if (!lumen_spawns[j]) lumen_die("out of memory"); }
        lumen_spawns_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_spawns[id]->active = 1; lumen_spawns[id]->done = 0; lumen_spawns[id]->exit_code = -1;
#ifdef _WIN32
    lumen_spawns[id]->proc = pi.hProcess; lumen_spawns[id]->in_w = in_w; lumen_spawns[id]->out_r = out_r; lumen_spawns[id]->err_r = err_r;
#else
    lumen_spawns[id]->pid = pid; lumen_spawns[id]->in_w = p_in[1]; lumen_spawns[id]->out_r = p_out[0]; lumen_spawns[id]->err_r = p_err[0];
#endif
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenSpawnSlot *sp_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "proc: invalid spawn handle");
    if (id <= 0 || (size_t)id >= lumen_spawns_cap || !lumen_spawns[id]->active) lumen_die("proc: invalid spawn handle");
    return lumen_spawns[id];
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

/* ========================================================================= */
/* Wave L.2a: json extras, encoding, compress, crypto, datetime, math, log   */
/* ========================================================================= */

static LumenVal l2_bytes_to_list(const uint8_t *d, size_t n) {
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((int64_t)d[i]));
    return lst;
}

static uint32_t l2_crc32_raw(const uint8_t *d, size_t len) {
    uint32_t crc = 0xFFFFFFFFU;
    for (size_t i = 0; i < len; i++) {
        crc ^= d[i];
        for (int j = 0; j < 8; j++) {
            uint32_t mask = (uint32_t)(-(int32_t)(crc & 1U));
            crc = (crc >> 1) ^ (0xEDB88320U & mask);
        }
    }
    return ~crc;
}

static void l2_hmac_sha256_raw(const uint8_t *k, size_t kl, const uint8_t *m, size_t ml, uint8_t out[32]) {
    uint8_t kb[64];
    memset(kb, 0, sizeof kb);
    if (kl > 64) rt_sha256_raw(k, kl, kb);
    else if (kl > 0) memcpy(kb, k, kl);
    uint8_t *ipad = (uint8_t *)malloc(64 + ml);
    uint8_t opad[96];
    for (int i = 0; i < 64; i++) { ipad[i] = kb[i] ^ 0x36U; opad[i] = kb[i] ^ 0x5cU; }
    if (ml) memcpy(ipad + 64, m, ml);
    rt_sha256_raw(ipad, 64 + ml, opad + 64);
    rt_sha256_raw(opad, 96, out);
    free(ipad);
}

static inline uint32_t l2_r32le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}
static inline uint16_t l2_r16le(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}
static inline uint32_t l2_r32be(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}
static inline uint64_t l2_r64le(const uint8_t *p) {
    return (uint64_t)l2_r32le(p) | ((uint64_t)l2_r32le(p + 4) << 32);
}
static inline uint64_t l2_r64be(const uint8_t *p) {
    return ((uint64_t)l2_r32be(p) << 32) | (uint64_t)l2_r32be(p + 4);
}
static inline void l2_w32le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); p[2] = (uint8_t)(v >> 16); p[3] = (uint8_t)(v >> 24);
}
static inline void l2_w16le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8);
}
static inline void l2_w32be(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v;
}
static inline void l2_w64le(uint8_t *p, uint64_t v) {
    l2_w32le(p, (uint32_t)v); l2_w32le(p + 4, (uint32_t)(v >> 32));
}
static inline void l2_w64be(uint8_t *p, uint64_t v) {
    l2_w32be(p, (uint32_t)(v >> 32)); l2_w32be(p + 4, (uint32_t)v);
}

static int l2_is_ws(char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n'; }
static int l2_is_digit(char c) { return c >= '0' && c <= '9'; }
static int l2_is_xdigit(char c) { return l2_is_digit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }

/* ---- json.pretty & json.parse_result ------------------------------------ */

static void l2_jb_pad(JBuf *b, int indent, int depth) {
    for (int i = 0; i < indent * depth; i++) jb_putc(b, ' ');
}

static void l2_json_write_pretty(JBuf *b, LumenVal v, int indent, int depth) {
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
            if (l->len == 0) { jb_puts(b, "[]"); return; }
            jb_putc(b, '[');
            for (size_t i = 0; i < l->len; i++) {
                if (i) jb_putc(b, ',');
                if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth + 1); }
                l2_json_write_pretty(b, l->items[i], indent, depth + 1);
            }
            if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth); }
            jb_putc(b, ']');
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            if (m->len == 0) { jb_puts(b, "{}"); return; }
            jb_putc(b, '{');
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth + 1); }
                LumenVal ks = lumen_to_str(entry->key);
                LumenStr *kstr = unbox_ptr(ks);
                jb_putstr_len(b, kstr->data, kstr->len);
                jb_puts(b, indent > 0 ? ": " : ":");
                l2_json_write_pretty(b, entry->val, indent, depth + 1);
                if (--remaining) jb_putc(b, ',');
            }
            if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth); }
            jb_putc(b, '}');
        } else {
            jb_puts(b, "null");
        }
    } else {
        jb_puts(b, "null");
    }
}

LumenVal lumen_json_pretty(LumenVal v, LumenVal iv) {
    int64_t indent = lumen_to_int(iv);
    if (indent < 0) indent = 0;
    if (indent > 16) indent = 16;
    JBuf b; jb_init(&b);
    l2_json_write_pretty(&b, v, (int)indent, 0);
    LumenVal s = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p);
    return s;
}

LumenVal lumen_json_parse_result(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    JP p = { src, 1 };
    LumenVal v = jp_value(&p);
    LumenVal m = lumen_map_new();
    if (p.ok) {
        jp_ws(&p);
        if (*p.s == 0) {
            lumen_map_set(m, lumen_str_new("ok"), lumen_true());
            lumen_map_set(m, lumen_str_new("value"), v);
            return m;
        }
    }
    size_t off = (p.s >= src) ? (size_t)(p.s - src) : 0;
    if (off > n) off = n;
    size_t line = 1, last_nl = (size_t)-1;
    for (size_t i = 0; i < off; i++) {
        if (src[i] == '\n') { line++; last_nl = i; }
    }
    size_t col = (last_nl == (size_t)-1) ? (off + 1) : (off - last_nl);
    char msg[160];
    if (off >= n) {
        snprintf(msg, sizeof msg, "line %zu, col %zu: unexpected end of JSON", line, col);
    } else {
        snprintf(msg, sizeof msg, "line %zu, col %zu: unexpected byte '%c'", line, col, src[off]);
    }
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(msg));
    return m;
}

/* ---- encoding.* --------------------------------------------------------- */

LumenVal lumen_encoding_b64url_encode(LumenVal xv) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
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
        if (i + 1 < n) out[j++] = TBL[(v >> 6) & 63];
        if (i + 2 < n) out[j++] = TBL[v & 63];
    }
    out[j] = 0;
    LumenVal res = lumen_str_new_len(out, j);
    free(out);
    rt_scratch_free(d);
    return res;
}

LumenVal lumen_encoding_b64url_decode(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    size_t pad = (4 - (n % 4)) % 4;
    char *std_s = (char *)malloc(n + pad + 1);
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        std_s[i] = (c == '-') ? '+' : ((c == '_') ? '/' : c);
    }
    for (size_t i = 0; i < pad; i++) std_s[n + i] = '=';
    std_s[n + pad] = 0;
    size_t on = 0;
    int ok = 0;
    uint8_t *dec = rt_b64_decode_raw(std_s, n + pad, &on, &ok);
    free(std_s);
    if (!ok) lumen_die("encoding.b64url_decode: invalid base64url");
    LumenVal lst = l2_bytes_to_list(dec, on);
    free(dec);
    return lst;
}

LumenVal lumen_encoding_csv_parse(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    LumenVal rows = lumen_list_new(0);
    LumenVal row = lumen_list_new(0);
    JBuf fld; jb_init(&fld);
    int in_q = 0, has_row_items = 0;
    size_t i = 0;
    while (i < n) {
        char c = s[i];
        if (in_q) {
            if (c == '"') {
                if (i + 1 < n && s[i + 1] == '"') { jb_putc(&fld, '"'); i += 2; continue; }
                in_q = 0; i++; continue;
            }
            jb_putc(&fld, c); i++;
        } else {
            if (c == '"' && fld.len == 0) { in_q = 1; has_row_items = 1; i++; }
            else if (c == ',') {
                lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
                fld.len = 0; fld.p[0] = 0; has_row_items = 1; i++;
            } else if (c == '\r' || c == '\n') {
                if (c == '\r' && i + 1 < n && s[i + 1] == '\n') i++;
                lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
                fld.len = 0; fld.p[0] = 0;
                lumen_list_push(rows, row);
                row = lumen_list_new(0);
                has_row_items = 0; i++;
            } else {
                jb_putc(&fld, c); has_row_items = 1; i++;
            }
        }
    }
    if (fld.len > 0 || has_row_items) {
        lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
        lumen_list_push(rows, row);
    }
    rt_scratch_xfree(fld.p);
    return rows;
}

LumenVal lumen_encoding_csv_stringify(LumenVal rv) {
    if (!lumen_is_ptr(rv) || obj_kind(rv) != OBJ_LIST) lumen_die("encoding.csv_stringify: expected list of lists");
    LumenList *rs = (LumenList *)unbox_ptr(rv);
    JBuf out; jb_init(&out);
    for (size_t ri = 0; ri < rs->len; ri++) {
        if (ri > 0) jb_putc(&out, '\n');
        LumenVal r = rs->items[ri];
        if (!lumen_is_ptr(r) || obj_kind(r) != OBJ_LIST) { rt_scratch_xfree(out.p); lumen_die("encoding.csv_stringify: row must be a list"); }
        LumenList *cols = (LumenList *)unbox_ptr(r);
        for (size_t ci = 0; ci < cols->len; ci++) {
            if (ci > 0) jb_putc(&out, ',');
            LumenVal cs = lumen_to_str(cols->items[ci]);
            size_t cn = 0;
            const char *txt = rt_str_ptr(cs, &cn);
            int need_q = 0;
            for (size_t k = 0; k < cn; k++) {
                if (txt[k] == ',' || txt[k] == '"' || txt[k] == '\n' || txt[k] == '\r') { need_q = 1; break; }
            }
            if (need_q) {
                jb_putc(&out, '"');
                for (size_t k = 0; k < cn; k++) {
                    if (txt[k] == '"') jb_puts(&out, "\"\""); else jb_putc(&out, txt[k]);
                }
                jb_putc(&out, '"');
            } else {
                jb_put_mem(&out, txt, cn);
            }
        }
    }
    LumenVal res = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p);
    return res;
}

static size_t l2_strip_hash_comment(const char *s, size_t n) {
    int in_sq = 0, in_dq = 0, esc = 0;
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (esc) { esc = 0; continue; }
        if (in_dq && c == '\\') { esc = 1; continue; }
        if (c == '"' && !in_sq) in_dq = !in_dq;
        else if (c == '\'' && !in_dq) in_sq = !in_sq;
        else if (c == '#' && !in_sq && !in_dq) return i;
    }
    return n;
}

static void l2_trim(const char **p, size_t *n) {
    while (*n > 0 && l2_is_ws((*p)[0])) { (*p)++; (*n)--; }
    while (*n > 0 && l2_is_ws((*p)[*n - 1])) (*n)--;
}

static void l2_trim_quotes(const char **p, size_t *n) {
    l2_trim(p, n);
    while (*n >= 2 && (((*p)[0] == '"' && (*p)[*n - 1] == '"') || ((*p)[0] == '\'' && (*p)[*n - 1] == '\''))) {
        (*p)++; (*n) -= 2;
    }
}

static LumenVal l2_parse_scalar(const char *s, size_t n) {
    l2_trim(&s, &n);
    if (n == 0 || (n == 4 && strncmp(s, "null", 4) == 0) || (n == 1 && s[0] == '~')) return lumen_nil();
    if (n == 4 && strncmp(s, "true", 4) == 0) return lumen_true();
    if (n == 5 && strncmp(s, "false", 5) == 0) return lumen_false();
    if (n >= 2 && s[0] == '"' && s[n - 1] == '"') {
        JBuf b; jb_init(&b);
        for (size_t i = 1; i + 1 < n; i++) {
            if (s[i] == '\\' && i + 2 < n) {
                char e = s[++i];
                if (e == 'n') jb_putc(&b, '\n');
                else if (e == 't') jb_putc(&b, '\t');
                else if (e == 'r') jb_putc(&b, '\r');
                else jb_putc(&b, e);
            } else {
                jb_putc(&b, s[i]);
            }
        }
        LumenVal v = lumen_str_new_len(b.p, b.len);
        rt_scratch_xfree(b.p);
        return v;
    }
    if (n >= 2 && s[0] == '\'' && s[n - 1] == '\'') return lumen_str_new_len(s + 1, n - 2);
    if (n >= 2 && s[0] == '[' && s[n - 1] == ']') {
        LumenVal lst = lumen_list_new(0);
        const char *inner = s + 1; size_t ilen = n - 2;
        size_t start = 0; int depth = 0, in_q = 0; char qc = 0;
        for (size_t i = 0; i < ilen; i++) {
            char c = inner[i];
            if (in_q) { if (c == qc) in_q = 0; continue; }
            if (c == '"' || c == '\'') { in_q = 1; qc = c; continue; }
            if (c == '[' || c == '{') depth++;
            else if (c == ']' || c == '}') depth--;
            else if (c == ',' && depth == 0) {
                const char *seg = inner + start; size_t sl = i - start;
                l2_trim(&seg, &sl);
                if (sl > 0) lumen_list_push(lst, l2_parse_scalar(seg, sl));
                start = i + 1;
            }
        }
        if (start <= ilen) {
            const char *seg = inner + start; size_t sl = ilen - start;
            l2_trim(&seg, &sl);
            if (sl > 0) lumen_list_push(lst, l2_parse_scalar(seg, sl));
        }
        return lst;
    }
    char clean[128]; size_t ci = 0;
    for (size_t i = 0; i < n && ci + 1 < sizeof clean; i++) {
        if (s[i] != '_') clean[ci++] = s[i];
    }
    clean[ci] = 0;
    if (ci > 0) {
        char *ep = NULL;
        long long iv = strtoll(clean, &ep, 10);
        if (ep && *ep == 0) return lumen_from_int((int64_t)iv);
        ep = NULL;
        double dv = strtod(clean, &ep);
        if (ep && *ep == 0) return lumen_from_double(dv);
    }
    return lumen_str_new_len(s, n);
}

LumenVal lumen_encoding_toml_parse(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    LumenVal root = lumen_map_new();
    char **sec = NULL; size_t sec_n = 0;
    size_t pos = 0;
    while (pos < n) {
        size_t eol = pos;
        while (eol < n && src[eol] != '\n') eol++;
        size_t ln = eol - pos;
        if (ln > 0 && src[pos + ln - 1] == '\r') ln--;
        size_t cn = l2_strip_hash_comment(src + pos, ln);
        const char *line = src + pos;
        l2_trim(&line, &cn);
        pos = (eol < n) ? (eol + 1) : eol;
        if (cn == 0) continue;
        if (line[0] == '[' && line[cn - 1] == ']') {
            for (size_t k = 0; k < sec_n; k++) free(sec[k]);
            free(sec); sec = NULL; sec_n = 0;
            const char *in = line + 1; size_t il = cn - 2;
            while (il > 0 && (*in == '[' || *in == ' ')) { in++; il--; }
            while (il > 0 && (in[il - 1] == ']' || in[il - 1] == ' ')) il--;
            size_t st = 0;
            for (size_t i = 0; i <= il; i++) {
                if (i == il || in[i] == '.') {
                    const char *sg = in + st; size_t sl = i - st;
                    l2_trim(&sg, &sl);
                    sec = (char **)realloc(sec, (sec_n + 1) * sizeof(char *));
                    char *dup = (char *)malloc(sl + 1);
                    if (sl) memcpy(dup, sg, sl);
                    dup[sl] = 0;
                    sec[sec_n++] = dup;
                    st = i + 1;
                }
            }
            continue;
        }
        const char *eq = (const char *)memchr(line, '=', cn);
        if (!eq) {
            for (size_t k = 0; k < sec_n; k++) free(sec[k]);
            free(sec);
            lumen_die("encoding.toml_parse: invalid line");
        }
        const char *kp = line; size_t kl = (size_t)(eq - line);
        l2_trim_quotes(&kp, &kl);
        const char *vp = eq + 1; size_t vl = cn - (size_t)(eq + 1 - line);
        LumenVal cur = root;
        for (size_t k = 0; k < sec_n; k++) {
            LumenVal sk = lumen_str_new(sec[k]);
            LumenVal nxt = lumen_map_get(cur, sk);
            if (!lumen_is_ptr(nxt) || obj_kind(nxt) != OBJ_MAP) {
                nxt = lumen_map_new();
                lumen_map_set(cur, sk, nxt);
            }
            cur = nxt;
        }
        lumen_map_set(cur, lumen_str_new_len(kp, kl), l2_parse_scalar(vp, vl));
    }
    for (size_t k = 0; k < sec_n; k++) free(sec[k]);
    free(sec);
    return root;
}

typedef struct { const char *p; size_t n; } L2Line;
static size_t l2_yaml_indent(L2Line l) {
    size_t i = 0;
    while (i < l.n && l.p[i] == ' ') i++;
    return i;
}
static int l2_line_blank(L2Line l) {
    for (size_t i = 0; i < l.n; i++) if (!l2_is_ws(l.p[i])) return 0;
    return 1;
}

static LumenVal l2_yaml_block(const L2Line *lines, size_t count, size_t *idx, size_t min_ind) {
    while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
    if (*idx >= count) return lumen_nil();
    size_t ind = l2_yaml_indent(lines[*idx]);
    if (ind < min_ind) return lumen_nil();
    const char *tp = lines[*idx].p + ind; size_t tn = lines[*idx].n - ind;
    if ((tn >= 2 && tp[0] == '-' && tp[1] == ' ') || (tn == 1 && tp[0] == '-')) {
        LumenVal arr = lumen_list_new(0);
        while (*idx < count) {
            while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
            if (*idx >= count) break;
            size_t ci = l2_yaml_indent(lines[*idx]);
            if (ci != ind) break;
            const char *cp = lines[*idx].p + ci; size_t cn = lines[*idx].n - ci;
            if (!((cn >= 2 && cp[0] == '-' && cp[1] == ' ') || (cn == 1 && cp[0] == '-'))) break;
            const char *rp = (cn == 1) ? "" : (cp + 2); size_t rn = (cn == 1) ? 0 : (cn - 2);
            l2_trim(&rp, &rn);
            (*idx)++;
            if (rn == 0) {
                lumen_list_push(arr, l2_yaml_block(lines, count, idx, ind + 1));
            } else {
                const char *colon = (const char *)memchr(rp, ':', rn);
                if (colon && !(rp[0] == '"' || rp[0] == '\'')) {
                    LumenVal m = lumen_map_new();
                    const char *kp = rp; size_t kl = (size_t)(colon - rp);
                    l2_trim_quotes(&kp, &kl);
                    const char *vp = colon + 1; size_t vl = rn - (size_t)(colon + 1 - rp);
                    l2_trim(&vp, &vl);
                    lumen_map_set(m, lumen_str_new_len(kp, kl), vl == 0 ? l2_yaml_block(lines, count, idx, ind + 2) : l2_parse_scalar(vp, vl));
                    while (*idx < count) {
                        while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
                        if (*idx >= count) break;
                        size_t si = l2_yaml_indent(lines[*idx]);
                        if (si <= ind) break;
                        const char *sp = lines[*idx].p + si; size_t sn = lines[*idx].n - si;
                        l2_trim(&sp, &sn);
                        const char *sc = (const char *)memchr(sp, ':', sn);
                        if (!sc) break;
                        (*idx)++;
                        const char *sk = sp; size_t skl = (size_t)(sc - sp);
                        l2_trim_quotes(&sk, &skl);
                        const char *sv = sc + 1; size_t svl = sn - (size_t)(sc + 1 - sp);
                        l2_trim(&sv, &svl);
                        lumen_map_set(m, lumen_str_new_len(sk, skl), svl == 0 ? l2_yaml_block(lines, count, idx, si + 1) : l2_parse_scalar(sv, svl));
                    }
                    lumen_list_push(arr, m);
                } else {
                    lumen_list_push(arr, l2_parse_scalar(rp, rn));
                }
            }
        }
        return arr;
    }
    LumenVal map = lumen_map_new();
    size_t mlen = 0;
    while (*idx < count) {
        while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
        if (*idx >= count) break;
        size_t ci = l2_yaml_indent(lines[*idx]);
        if (ci < ind) break;
        const char *cp = lines[*idx].p + ci; size_t cn = lines[*idx].n - ci;
        l2_trim(&cp, &cn);
        const char *colon = (const char *)memchr(cp, ':', cn);
        if (!colon) {
            if (mlen == 0) { (*idx)++; return l2_parse_scalar(cp, cn); }
            break;
        }
        (*idx)++;
        const char *kp = cp; size_t kl = (size_t)(colon - cp);
        l2_trim_quotes(&kp, &kl);
        const char *vp = colon + 1; size_t vl = cn - (size_t)(colon + 1 - cp);
        l2_trim(&vp, &vl);
        LumenVal val = (vl == 0) ? l2_yaml_block(lines, count, idx, ci + 1) : l2_parse_scalar(vp, vl);
        lumen_map_set(map, lumen_str_new_len(kp, kl), val);
        mlen++;
    }
    return map;
}

LumenVal lumen_encoding_yaml_parse(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    size_t cap = 16, cnt = 0, pos = 0;
    L2Line *lines = (L2Line *)malloc(cap * sizeof(L2Line));
    while (pos < n) {
        size_t eol = pos;
        while (eol < n && src[eol] != '\n') eol++;
        size_t ln = eol - pos;
        if (ln > 0 && src[pos + ln - 1] == '\r') ln--;
        size_t cn = l2_strip_hash_comment(src + pos, ln);
        const char *tp = src + pos; size_t tn = cn;
        l2_trim(&tp, &tn);
        if (tn > 0 && !(tn == 3 && strncmp(tp, "---", 3) == 0)) {
            if (cnt == cap) { cap *= 2; lines = (L2Line *)realloc(lines, cap * sizeof(L2Line)); }
            lines[cnt].p = src + pos;
            lines[cnt].n = cn;
            cnt++;
        }
        pos = (eol < n) ? (eol + 1) : eol;
    }
    size_t idx = 0;
    LumenVal res = l2_yaml_block(lines, cnt, &idx, 0);
    free(lines);
    return res;
}

static void l2_xml_skip_ws(const char *s, size_t n, size_t *pos) {
    while (*pos < n) {
        while (*pos < n && l2_is_ws(s[*pos])) (*pos)++;
        if (*pos + 4 <= n && memcmp(s + *pos, "<!--", 4) == 0) {
            size_t j = *pos + 4;
            while (j + 3 <= n && memcmp(s + j, "-->", 3) != 0) j++;
            if (j + 3 <= n) { *pos = j + 3; continue; }
        }
        if (*pos + 2 <= n && memcmp(s + *pos, "<?", 2) == 0) {
            size_t j = *pos + 2;
            while (j + 2 <= n && memcmp(s + j, "?>", 2) != 0) j++;
            if (j + 2 <= n) { *pos = j + 2; continue; }
        }
        break;
    }
}

static LumenVal l2_parse_xml_elem(const char *s, size_t n, size_t *pos) {
    l2_xml_skip_ws(s, n, pos);
    if (*pos >= n || s[*pos] != '<') lumen_die("encoding.xml_parse: expected '<'");
    (*pos)++;
    size_t ts = *pos;
    while (*pos < n && !l2_is_ws(s[*pos]) && s[*pos] != '>' && s[*pos] != '/') (*pos)++;
    LumenVal tag = lumen_str_new_len(s + ts, *pos - ts);
    LumenVal attrs = lumen_map_new();
    for (;;) {
        while (*pos < n && l2_is_ws(s[*pos])) (*pos)++;
        if (*pos >= n) lumen_die("encoding.xml_parse: unexpected EOF");
        if (*pos + 2 <= n && s[*pos] == '/' && s[*pos + 1] == '>') {
            *pos += 2;
            LumenVal m = lumen_map_new();
            lumen_map_set(m, lumen_str_new("tag"), tag);
            lumen_map_set(m, lumen_str_new("attrs"), attrs);
            lumen_map_set(m, lumen_str_new("text"), lumen_str_new(""));
            lumen_map_set(m, lumen_str_new("children"), lumen_list_new(0));
            return m;
        }
        if (s[*pos] == '>') { (*pos)++; break; }
        size_t ks = *pos;
        while (*pos < n && s[*pos] != '=' && !l2_is_ws(s[*pos]) && s[*pos] != '>') (*pos)++;
        LumenVal k = lumen_str_new_len(s + ks, *pos - ks);
        while (*pos < n && (l2_is_ws(s[*pos]) || s[*pos] == '=')) (*pos)++;
        LumenVal v = lumen_str_new("");
        if (*pos < n && (s[*pos] == '"' || s[*pos] == '\'')) {
            char q = s[*pos]; (*pos)++;
            size_t vs = *pos;
            while (*pos < n && s[*pos] != q) (*pos)++;
            v = lumen_str_new_len(s + vs, *pos - vs);
            if (*pos < n) (*pos)++;
        }
        lumen_map_set(attrs, k, v);
    }
    JBuf txt; jb_init(&txt);
    LumenVal children = lumen_list_new(0);
    for (;;) {
        l2_xml_skip_ws(s, n, pos);
        if (*pos >= n) { rt_scratch_xfree(txt.p); lumen_die("encoding.xml_parse: unclosed element"); }
        if (*pos + 2 <= n && s[*pos] == '<' && s[*pos + 1] == '/') {
            *pos += 2;
            while (*pos < n && s[*pos] != '>') (*pos)++;
            if (*pos < n) (*pos)++;
            break;
        }
        if (s[*pos] == '<') {
            lumen_list_push(children, l2_parse_xml_elem(s, n, pos));
        } else {
            size_t cs = *pos;
            while (*pos < n && s[*pos] != '<') (*pos)++;
            const char *cp = s + cs; size_t cn = *pos - cs;
            l2_trim(&cp, &cn);
            if (cn > 0) {
                if (txt.len > 0) jb_putc(&txt, ' ');
                jb_put_mem(&txt, cp, cn);
            }
        }
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("tag"), tag);
    lumen_map_set(m, lumen_str_new("attrs"), attrs);
    lumen_map_set(m, lumen_str_new("text"), lumen_str_new_len(txt.p, txt.len));
    lumen_map_set(m, lumen_str_new("children"), children);
    rt_scratch_xfree(txt.p);
    return m;
}

LumenVal lumen_encoding_xml_parse(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    size_t pos = 0;
    return l2_parse_xml_elem(s, n, &pos);
}

/* Growable byte buffer. Its block is recorded as scratch (see
   rt_scratch_add), so a raise while it is being filled frees it: release it
   with rt_scratch_free, or rt_scratch_forget it when handing it on. */
typedef struct { uint8_t *p; size_t len, cap; } L2BBuf;
static void l2b_init(L2BBuf *b) {
    b->cap = 64; b->len = 0;
    b->p = (uint8_t *)malloc(b->cap);
    if (!b->p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    rt_scratch_add(b->p);
}
static void l2b_grow(L2BBuf *b, size_t add) {
    if (b->len + add > b->cap) {
        while (b->cap < b->len + add) b->cap *= 2;
        uint8_t *q = (uint8_t *)realloc(b->p, b->cap);
        if (!q) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
        rt_scratch_moved(b->p, q);
        b->p = q;
    }
}
static void l2b_push(L2BBuf *b, uint8_t v) { l2b_grow(b, 1); b->p[b->len++] = v; }
static void l2b_mem(L2BBuf *b, const void *d, size_t n) { if (n) { l2b_grow(b, n); memcpy(b->p + b->len, d, n); b->len += n; } }

static void l2_mp_enc(LumenVal v, L2BBuf *b) {
    if (lumen_is_nil(v)) { l2b_push(b, 0xc0); }
    else if (lumen_is_bool(v)) { l2b_push(b, (v & 1) ? 0xc3 : 0xc2); }
    else if (is_int(v)) {
        int64_t x = lumen_to_int(v);
        if (x >= 0 && x <= 127) l2b_push(b, (uint8_t)x);
        else if (x >= -32 && x < 0) l2b_push(b, (uint8_t)(int8_t)x);
        else if (x >= 0 && x <= 0xff) { l2b_push(b, 0xcc); l2b_push(b, (uint8_t)x); }
        else if (x >= 0 && x <= 0xffff) { uint8_t t[3] = { 0xcd, (uint8_t)(x >> 8), (uint8_t)x }; l2b_mem(b, t, 3); }
        else if (x >= INT32_MIN && x <= INT32_MAX) { uint8_t t[5]; t[0] = 0xd2; l2_w32be(t + 1, (uint32_t)(int32_t)x); l2b_mem(b, t, 5); }
        else { uint8_t t[9]; t[0] = 0xd3; l2_w64be(t + 1, (uint64_t)x); l2b_mem(b, t, 9); }
    } else if (is_double(v)) {
        double d = lumen_to_double(v);
        uint64_t u = 0; memcpy(&u, &d, 8);
        uint8_t t[9]; t[0] = 0xcb; l2_w64be(t + 1, u); l2b_mem(b, t, 9);
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            if (s->len <= 31) l2b_push(b, (uint8_t)(0xa0 | s->len));
            else if (s->len <= 0xff) { l2b_push(b, 0xd9); l2b_push(b, (uint8_t)s->len); }
            else if (s->len <= 0xffff) { uint8_t t[3] = { 0xda, (uint8_t)(s->len >> 8), (uint8_t)s->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdb; l2_w32be(t + 1, (uint32_t)s->len); l2b_mem(b, t, 5); }
            l2b_mem(b, s->data, s->len);
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            if (l->len <= 15) l2b_push(b, (uint8_t)(0x90 | l->len));
            else if (l->len <= 0xffff) { uint8_t t[3] = { 0xdc, (uint8_t)(l->len >> 8), (uint8_t)l->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdd; l2_w32be(t + 1, (uint32_t)l->len); l2b_mem(b, t, 5); }
            for (size_t i = 0; i < l->len; i++) l2_mp_enc(l->items[i], b);
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            if (m->len <= 15) l2b_push(b, (uint8_t)(0x80 | m->len));
            else if (m->len <= 0xffff) { uint8_t t[3] = { 0xde, (uint8_t)(m->len >> 8), (uint8_t)m->len }; l2b_mem(b, t, 3); }
            else { uint8_t t[5]; t[0] = 0xdf; l2_w32be(t + 1, (uint32_t)m->len); l2b_mem(b, t, 5); }
            size_t cursor = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(m, &cursor))) { l2_mp_enc(e->key, b); l2_mp_enc(e->val, b); }
        } else {
            l2b_push(b, 0xc0);
        }
    } else {
        l2b_push(b, 0xc0);
    }
}

LumenVal lumen_encoding_msgpack_encode(LumenVal v) {
    L2BBuf b; l2b_init(&b);
    l2_mp_enc(v, &b);
    LumenVal lst = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p);
    return lst;
}

static const uint8_t *l2_mp_take(const uint8_t *d, size_t n, size_t *pos, size_t k) {
    if (*pos + k > n) lumen_die("encoding.msgpack_decode: truncated");
    const uint8_t *r = d + *pos;
    *pos += k;
    return r;
}

static LumenVal l2_mp_dec(const uint8_t *d, size_t n, size_t *pos) {
    if (*pos >= n) lumen_die("encoding.msgpack_decode: unexpected EOF");
    uint8_t t = d[(*pos)++];
    if (t <= 0x7f) return lumen_from_int(t);
    if (t >= 0xe0) return lumen_from_int((int64_t)(int8_t)t);
    if (t == 0xc0) return lumen_nil();
    if (t == 0xc2) return lumen_false();
    if (t == 0xc3) return lumen_true();
    if (t == 0xcc) return lumen_from_int(l2_mp_take(d, n, pos, 1)[0]);
    if (t == 0xcd) { const uint8_t *p = l2_mp_take(d, n, pos, 2); return lumen_from_int(((uint16_t)p[0] << 8) | p[1]); }
    if (t == 0xce) return lumen_from_int((int64_t)l2_r32be(l2_mp_take(d, n, pos, 4)));
    if (t == 0xcf) return lumen_from_int((int64_t)l2_r64be(l2_mp_take(d, n, pos, 8)));
    if (t == 0xd0) return lumen_from_int((int8_t)l2_mp_take(d, n, pos, 1)[0]);
    if (t == 0xd1) { const uint8_t *p = l2_mp_take(d, n, pos, 2); return lumen_from_int((int16_t)(((uint16_t)p[0] << 8) | p[1])); }
    if (t == 0xd2) return lumen_from_int((int32_t)l2_r32be(l2_mp_take(d, n, pos, 4)));
    if (t == 0xd3) return lumen_from_int((int64_t)l2_r64be(l2_mp_take(d, n, pos, 8)));
    if (t == 0xca) { uint32_t u = l2_r32be(l2_mp_take(d, n, pos, 4)); float f; memcpy(&f, &u, 4); return lumen_from_double((double)f); }
    if (t == 0xcb) { uint64_t u = l2_r64be(l2_mp_take(d, n, pos, 8)); double f; memcpy(&f, &u, 8); return lumen_from_double(f); }
    if (t >= 0xa0 && t <= 0xbf) { size_t k = t & 0x1f; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xd9) { size_t k = l2_mp_take(d, n, pos, 1)[0]; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xda) { const uint8_t *p = l2_mp_take(d, n, pos, 2); size_t k = ((size_t)p[0] << 8) | p[1]; return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xdb) { size_t k = l2_r32be(l2_mp_take(d, n, pos, 4)); return lumen_str_new_len((const char *)l2_mp_take(d, n, pos, k), k); }
    if (t == 0xc4 || t == 0xc5) {
        size_t k = (t == 0xc4) ? l2_mp_take(d, n, pos, 1)[0] : ((size_t)l2_mp_take(d, n, pos, 2)[0] << 8);
        if (t == 0xc5) k |= d[*pos - 1];
        return l2_bytes_to_list(l2_mp_take(d, n, pos, k), k);
    }
    if ((t >= 0x90 && t <= 0x9f) || t == 0xdc || t == 0xdd) {
        size_t cnt = (t <= 0x9f) ? (t & 0xf) : (t == 0xdc ? (((size_t)l2_mp_take(d, n, pos, 2)[0] << 8) | d[*pos - 1]) : l2_r32be(l2_mp_take(d, n, pos, 4)));
        LumenVal lst = lumen_list_new((int64_t)cnt);
        for (size_t i = 0; i < cnt; i++) lumen_list_push(lst, l2_mp_dec(d, n, pos));
        return lst;
    }
    if ((t >= 0x80 && t <= 0x8f) || t == 0xde || t == 0xdf) {
        size_t cnt = (t <= 0x8f) ? (t & 0xf) : (t == 0xde ? (((size_t)l2_mp_take(d, n, pos, 2)[0] << 8) | d[*pos - 1]) : l2_r32be(l2_mp_take(d, n, pos, 4)));
        LumenVal m = lumen_map_new();
        for (size_t i = 0; i < cnt; i++) { LumenVal k = l2_mp_dec(d, n, pos); LumenVal v = l2_mp_dec(d, n, pos); lumen_map_set(m, k, v); }
        return m;
    }
    lumen_die("encoding.msgpack_decode: unsupported tag");
    return lumen_nil();
}

LumenVal lumen_encoding_msgpack_decode(LumenVal xv) {
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n);
    size_t pos = 0;
    LumenVal v = l2_mp_dec(d, n, &pos);
    rt_scratch_free(d);
    return v;
}

/* ---- compress.* (RFC 1951/1952/1950 + TAR + ZIP + ZSTD) --------------- */

static uint32_t l2_adler32(const uint8_t *d, size_t n) {
    uint32_t a = 1, b = 0;
    for (size_t i = 0; i < n; i++) { a = (a + d[i]) % 65521U; b = (b + a) % 65521U; }
    return (b << 16) | a;
}

typedef struct { L2BBuf out; uint32_t bitbuf; int bitcnt; } L2BitW;
static void l2bw_write(L2BitW *w, uint32_t bits, int n) {
    w->bitbuf |= bits << w->bitcnt;
    w->bitcnt += n;
    while (w->bitcnt >= 8) { l2b_push(&w->out, (uint8_t)(w->bitbuf & 0xff)); w->bitbuf >>= 8; w->bitcnt -= 8; }
}
static uint32_t l2_revbits(uint32_t v, int n) {
    uint32_t r = 0;
    for (int i = 0; i < n; i++) { r = (r << 1) | (v & 1U); v >>= 1; }
    return r;
}
static void l2_emit_fixed_lit(L2BitW *w, uint16_t sym) {
    if (sym <= 143) l2bw_write(w, l2_revbits(0x30U + sym, 8), 8);
    else if (sym <= 255) l2bw_write(w, l2_revbits(0x190U + (sym - 144U), 9), 9);
    else if (sym <= 279) l2bw_write(w, l2_revbits(sym - 256U, 7), 7);
    else l2bw_write(w, l2_revbits(0xc0U + (sym - 280U), 8), 8);
}

static uint8_t *l2_deflate_raw(const uint8_t *d, size_t n, size_t *out_len) {
    L2BitW w; l2b_init(&w.out); w.bitbuf = 0; w.bitcnt = 0;
    l2bw_write(&w, 1, 1); /* BFINAL = 1 */
    l2bw_write(&w, 1, 2); /* BTYPE = 1 fixed Huffman */
    static const uint16_t LBASE[29] = {3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258};
    static const uint8_t LEXT[29] = {0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0};
    static const uint16_t DBASE[30] = {1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577};
    static const uint8_t DEXT[30] = {0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13};
    int *head = (int *)malloc(32768 * sizeof(int));
    for (int i = 0; i < 32768; i++) head[i] = -1;
    size_t pos = 0;
    while (pos < n) {
        size_t best_len = 0, best_dist = 0;
        if (pos + 3 <= n) {
            uint32_t h = (((uint32_t)d[pos] << 10) ^ ((uint32_t)d[pos+1] << 5) ^ (uint32_t)d[pos+2]) & 32767U;
            int prev = head[h];
            head[h] = (int)pos;
            if (prev >= 0 && pos - (size_t)prev <= 32768) {
                size_t dist = pos - (size_t)prev, maxl = n - pos;
                if (maxl > 258) maxl = 258;
                size_t ml = 0;
                while (ml < maxl && d[(size_t)prev + ml] == d[pos + ml]) ml++;
                if (ml >= 3) { best_len = ml; best_dist = dist; }
            }
        }
        if (best_len >= 3) {
            int lidx = 0;
            while (lidx + 1 < 29 && LBASE[lidx + 1] <= best_len) lidx++;
            l2_emit_fixed_lit(&w, (uint16_t)(257 + lidx));
            if (LEXT[lidx]) l2bw_write(&w, (uint32_t)(best_len - LBASE[lidx]), LEXT[lidx]);
            int didx = 0;
            while (didx + 1 < 30 && DBASE[didx + 1] <= best_dist) didx++;
            l2bw_write(&w, l2_revbits((uint32_t)didx, 5), 5);
            if (DEXT[didx]) l2bw_write(&w, (uint32_t)(best_dist - DBASE[didx]), DEXT[didx]);
            pos += best_len;
        } else {
            l2_emit_fixed_lit(&w, d[pos++]);
        }
    }
    free(head);
    l2_emit_fixed_lit(&w, 256);
    if (w.bitcnt > 0) l2b_push(&w.out, (uint8_t)(w.bitbuf & 0xff));
    *out_len = w.out.len;
    return rt_scratch_forget(w.out.p);
}

typedef struct { const uint8_t *d; size_t len, pos; uint32_t bitbuf; int bitcnt; } L2BitR;
static uint32_t l2br_bits(L2BitR *r, int n) {
    while (r->bitcnt < n) {
        if (r->pos >= r->len) lumen_die("compress.inflate: unexpected EOF");
        r->bitbuf |= (uint32_t)r->d[r->pos++] << r->bitcnt;
        r->bitcnt += 8;
    }
    uint32_t v = r->bitbuf & ((n == 32) ? 0xFFFFFFFFU : ((1U << n) - 1U));
    r->bitbuf >>= n; r->bitcnt -= n;
    return v;
}
typedef struct { uint16_t counts[16]; uint16_t syms[320]; } L2Huff;
static void l2_build_huff(L2Huff *h, const uint8_t *lens, int n) {
    memset(h, 0, sizeof *h);
    for (int i = 0; i < n; i++) if (lens[i] && lens[i] < 16) h->counts[lens[i]]++;
    uint16_t offs[16] = {0};
    for (int b = 1; b < 15; b++) offs[b + 1] = (uint16_t)(offs[b] + h->counts[b]);
    for (int i = 0; i < n; i++) if (lens[i]) h->syms[offs[lens[i]]++] = (uint16_t)i;
}
static uint16_t l2_dec_sym(L2BitR *r, const L2Huff *h) {
    int code = 0, first = 0, index = 0;
    for (int len = 1; len <= 15; len++) {
        code |= (int)l2br_bits(r, 1);
        int cnt = h->counts[len];
        if (code - cnt < first) return h->syms[index + (code - first)];
        index += cnt; first = (first + cnt) << 1; code <<= 1;
    }
    lumen_die("compress.inflate: invalid Huffman code");
    return 0;
}

static uint8_t *l2_inflate_raw(const uint8_t *d, size_t n, size_t *out_len) {
    static const uint16_t LBASE[29] = {3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258};
    static const uint8_t LEXT[29] = {0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0};
    static const uint16_t DBASE[30] = {1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577};
    static const uint8_t DEXT[30] = {0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13};
    static const uint8_t CL_ORD[19] = {16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15};
    L2BitR r = { d, n, 0, 0, 0 };
    L2BBuf out; l2b_init(&out);
    for (;;) {
        uint32_t bfinal = l2br_bits(&r, 1), btype = l2br_bits(&r, 2);
        if (btype == 0) {
            r.bitbuf = 0; r.bitcnt = 0;
            if (r.pos + 4 > r.len) { rt_scratch_free(out.p); lumen_die("compress.inflate: truncated stored block"); }
            uint16_t blen = l2_r16le(r.d + r.pos); r.pos += 4;
            if (r.pos + blen > r.len) { rt_scratch_free(out.p); lumen_die("compress.inflate: truncated stored payload"); }
            l2b_mem(&out, r.d + r.pos, blen); r.pos += blen;
        } else if (btype == 1 || btype == 2) {
            L2Huff lit_h, dist_h;
            if (btype == 1) {
                uint8_t ll[288], dl[32];
                for (int i = 0; i <= 143; i++) ll[i] = 8;
                for (int i = 144; i <= 255; i++) ll[i] = 9;
                for (int i = 256; i <= 279; i++) ll[i] = 7;
                for (int i = 280; i < 288; i++) ll[i] = 8;
                memset(dl, 5, sizeof dl);
                l2_build_huff(&lit_h, ll, 288); l2_build_huff(&dist_h, dl, 32);
            } else {
                int hlit = (int)l2br_bits(&r, 5) + 257, hdist = (int)l2br_bits(&r, 5) + 1, hclen = (int)l2br_bits(&r, 4) + 4;
                uint8_t cl[19] = {0};
                for (int i = 0; i < hclen; i++) cl[CL_ORD[i]] = (uint8_t)l2br_bits(&r, 3);
                L2Huff ch; l2_build_huff(&ch, cl, 19);
                uint8_t all[320] = {0}; int k = 0;
                while (k < hlit + hdist) {
                    uint16_t sym = l2_dec_sym(&r, &ch);
                    if (sym < 16) all[k++] = (uint8_t)sym;
                    else {
                        uint8_t val = (sym == 16 && k > 0) ? all[k - 1] : 0;
                        int rep = (sym == 16) ? (3 + (int)l2br_bits(&r, 2)) : (sym == 17 ? (3 + (int)l2br_bits(&r, 3)) : (11 + (int)l2br_bits(&r, 7)));
                        for (int j = 0; j < rep && k < hlit + hdist; j++) all[k++] = val;
                    }
                }
                l2_build_huff(&lit_h, all, hlit); l2_build_huff(&dist_h, all + hlit, hdist);
            }
            for (;;) {
                uint16_t sym = l2_dec_sym(&r, &lit_h);
                if (sym < 256) l2b_push(&out, (uint8_t)sym);
                else if (sym == 256) break;
                else {
                    int lidx = sym - 257;
                    size_t mlen = LBASE[lidx] + (LEXT[lidx] ? l2br_bits(&r, LEXT[lidx]) : 0);
                    uint16_t dsym = l2_dec_sym(&r, &dist_h);
                    size_t mdist = DBASE[dsym] + (DEXT[dsym] ? l2br_bits(&r, DEXT[dsym]) : 0);
                    if (mdist == 0 || mdist > out.len) { rt_scratch_free(out.p); lumen_die("compress.inflate: invalid back-reference"); }
                    for (size_t k = 0; k < mlen; k++) l2b_push(&out, out.p[out.len - mdist]);
                }
            }
        } else {
            rt_scratch_free(out.p); lumen_die("compress.inflate: reserved block type");
        }
        if (bfinal) break;
    }
    *out_len = out.len;
    return rt_scratch_forget(out.p);
}

LumenVal lumen_compress_deflate(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t *c = l2_deflate_raw(d, n, &on);
    LumenVal v = l2_bytes_to_list(c, on);
    free(c); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_inflate(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t *u = l2_inflate_raw(d, n, &on);
    LumenVal v = l2_bytes_to_list(u, on);
    free(u); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_gzip(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t *c = l2_deflate_raw(d, n, &on);
    L2BBuf b; l2b_init(&b);
    uint8_t hdr[10] = {0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff};
    l2b_mem(&b, hdr, 10); l2b_mem(&b, c, on);
    uint8_t trl[8]; l2_w32le(trl, l2_crc32_raw(d, n)); l2_w32le(trl + 4, (uint32_t)n);
    l2b_mem(&b, trl, 8);
    LumenVal v = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p); free(c); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_gunzip(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *gz = rt_extract_bytes(xv, &n);
    if (n < 18 || gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 8) { rt_scratch_free(gz); lumen_die("compress.gunzip: invalid gzip header"); }
    uint8_t flg = gz[3]; size_t pos = 10;
    if (flg & 4) { if (pos + 2 > n) { rt_scratch_free(gz); lumen_die("compress.gunzip: truncated extra"); } pos += 2 + l2_r16le(gz + pos); }
    if (flg & 8) { while (pos < n && gz[pos] != 0) pos++; pos++; }
    if (flg & 16) { while (pos < n && gz[pos] != 0) pos++; pos++; }
    if (flg & 2) pos += 2;
    if (pos + 8 > n) { rt_scratch_free(gz); lumen_die("compress.gunzip: truncated"); }
    uint8_t *raw = l2_inflate_raw(gz + pos, n - pos - 8, &on);
    uint32_t crc = l2_r32le(gz + n - 8);
    if (l2_crc32_raw(raw, on) != crc) { free(raw); rt_scratch_free(gz); lumen_die("compress.gunzip: CRC32 mismatch"); }
    LumenVal v = l2_bytes_to_list(raw, on);
    free(raw); rt_scratch_free(gz); return v;
}
LumenVal lumen_compress_zlib_compress(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t *c = l2_deflate_raw(d, n, &on);
    L2BBuf b; l2b_init(&b);
    uint8_t hdr[2] = {0x78, 0x9c}; l2b_mem(&b, hdr, 2); l2b_mem(&b, c, on);
    uint8_t trl[4]; l2_w32be(trl, l2_adler32(d, n)); l2b_mem(&b, trl, 4);
    LumenVal v = l2_bytes_to_list(b.p, b.len);
    rt_scratch_free(b.p); free(c); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_zlib_decompress(LumenVal xv) {
    size_t n = 0, on = 0; uint8_t *z = rt_extract_bytes(xv, &n);
    if (n < 6 || (z[0] & 0x0f) != 8) { rt_scratch_free(z); lumen_die("compress.zlib_decompress: invalid zlib header"); }
    size_t pos = (z[1] & 0x20) ? 6 : 2;
    if (pos + 4 > n) { rt_scratch_free(z); lumen_die("compress.zlib_decompress: truncated"); }
    uint8_t *raw = l2_inflate_raw(z + pos, n - pos - 4, &on);
    uint32_t ad = l2_r32be(z + n - 4);
    if (l2_adler32(raw, on) != ad) { free(raw); rt_scratch_free(z); lumen_die("compress.zlib_decompress: Adler-32 mismatch"); }
    LumenVal v = l2_bytes_to_list(raw, on);
    free(raw); rt_scratch_free(z); return v;
}

LumenVal lumen_compress_tar_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.tar_pack: expected map");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    L2BBuf out; l2b_init(&out);
    size_t cursor = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ks = lumen_to_str(e->key); size_t nl = 0; const char *name = rt_str_ptr(ks, &nl);
        size_t pl = 0; uint8_t *pay = rt_extract_bytes(e->val, &pl);
        uint8_t hdr[512]; memset(hdr, 0, sizeof hdr);
        size_t cp = nl < 99 ? nl : 99; memcpy(hdr, name, cp);
        memcpy(hdr + 100, "0000644\0", 8);
        memcpy(hdr + 108, "0000000\0", 8);
        memcpy(hdr + 116, "0000000\0", 8);
        snprintf((char *)(hdr + 124), 12, "%011llo", (unsigned long long)pl);
        memcpy(hdr + 136, "00000000000\0", 12);
        memset(hdr + 148, ' ', 8);
        hdr[156] = '0';
        memcpy(hdr + 257, "ustar\0", 6);
        memcpy(hdr + 263, "00", 2);
        uint32_t csum = 0; for (int i = 0; i < 512; i++) csum += hdr[i];
        char cs[12]; snprintf(cs, sizeof cs, "%06o", csum);
        memcpy(hdr + 148, cs, 6); hdr[154] = 0; hdr[155] = ' ';
        l2b_mem(&out, hdr, 512);
        l2b_mem(&out, pay, pl);
        rt_scratch_free(pay);
        size_t rem = pl % 512;
        if (rem) { uint8_t z[512] = {0}; l2b_mem(&out, z, 512 - rem); }
    }
    uint8_t eof[1024] = {0}; l2b_mem(&out, eof, 1024);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); return v;
}

LumenVal lumen_compress_tar_unpack(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos + 512 <= n) {
        const uint8_t *hdr = d + pos; pos += 512;
        int allz = 1; for (int i = 0; i < 512; i++) if (hdr[i]) { allz = 0; break; }
        if (allz) break;
        size_t nend = 0; while (nend < 100 && hdr[nend] != 0) nend++;
        char szs[13]; memcpy(szs, hdr + 124, 12); szs[12] = 0;
        size_t sz = (size_t)strtoull(szs, NULL, 8);
        if (pos + sz > n) { rt_scratch_free(d); lumen_die("compress.tar_unpack: truncated entry"); }
        lumen_map_set(m, lumen_str_new_len((const char *)hdr, nend), l2_bytes_to_list(d + pos, sz));
        pos += ((sz + 511) / 512) * 512;
    }
    rt_scratch_free(d); return m;
}

LumenVal lumen_compress_zip_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.zip_pack: expected map");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    L2BBuf out, cd; l2b_init(&out); l2b_init(&cd);
    uint16_t count = 0;
    size_t cursor = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ks = lumen_to_str(e->key); size_t nl = 0; const char *nb = rt_str_ptr(ks, &nl);
        size_t rl = 0, cl = 0; uint8_t *raw = rt_extract_bytes(e->val, &rl);
        uint8_t *comp = l2_deflate_raw(raw, rl, &cl);
        uint32_t crc = l2_crc32_raw(raw, rl);
        uint32_t lhoff = (uint32_t)out.len;
        uint8_t lh[30]; memset(lh, 0, sizeof lh);
        l2_w32le(lh, 0x04034b50U); l2_w16le(lh + 4, 20); l2_w16le(lh + 8, 8);
        l2_w32le(lh + 14, crc); l2_w32le(lh + 18, (uint32_t)cl); l2_w32le(lh + 22, (uint32_t)rl);
        l2_w16le(lh + 26, (uint16_t)nl);
        l2b_mem(&out, lh, 30); l2b_mem(&out, nb, nl); l2b_mem(&out, comp, cl);
        uint8_t ce[46]; memset(ce, 0, sizeof ce);
        l2_w32le(ce, 0x02014b50U); l2_w16le(ce + 4, 20); l2_w16le(ce + 6, 20); l2_w16le(ce + 10, 8);
        l2_w32le(ce + 16, crc); l2_w32le(ce + 20, (uint32_t)cl); l2_w32le(ce + 24, (uint32_t)rl);
        l2_w16le(ce + 28, (uint16_t)nl); l2_w32le(ce + 42, lhoff);
        l2b_mem(&cd, ce, 46); l2b_mem(&cd, nb, nl);
        free(comp); rt_scratch_free(raw); count++;
    }
    uint32_t cdoff = (uint32_t)out.len, cdsz = (uint32_t)cd.len;
    l2b_mem(&out, cd.p, cd.len);
    uint8_t eocd[22]; memset(eocd, 0, sizeof eocd);
    l2_w32le(eocd, 0x06054b50U); l2_w16le(eocd + 8, count); l2_w16le(eocd + 10, count);
    l2_w32le(eocd + 12, cdsz); l2_w32le(eocd + 16, cdoff);
    l2b_mem(&out, eocd, 22);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(cd.p); rt_scratch_free(out.p); return v;
}

LumenVal lumen_compress_zip_unpack(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos + 30 <= n) {
        if (l2_r32le(d + pos) != 0x04034b50U) break;
        uint16_t method = l2_r16le(d + pos + 8);
        uint32_t crc = l2_r32le(d + pos + 14);
        size_t csz = l2_r32le(d + pos + 18);
        size_t nlen = l2_r16le(d + pos + 26);
        size_t elen = l2_r16le(d + pos + 28);
        pos += 30;
        if (pos + nlen + elen + csz > n) { rt_scratch_free(d); lumen_die("compress.zip_unpack: truncated local file"); }
        LumenVal name = lumen_str_new_len((const char *)(d + pos), nlen);
        pos += nlen + elen;
        uint8_t *raw = NULL; size_t rl = 0;
        if (method == 0) { rl = csz; raw = (uint8_t *)malloc(rl ? rl : 1); if (rl) memcpy(raw, d + pos, rl); }
        else if (method == 8) raw = l2_inflate_raw(d + pos, csz, &rl);
        else { rt_scratch_free(d); lumen_die("compress.zip_unpack: unsupported method"); }
        pos += csz;
        if (l2_crc32_raw(raw, rl) != crc) { free(raw); rt_scratch_free(d); lumen_die("compress.zip_unpack: CRC32 mismatch"); }
        lumen_map_set(m, name, l2_bytes_to_list(raw, rl));
        free(raw);
    }
    rt_scratch_free(d); return m;
}

LumenVal lumen_compress_zstd_available(void) { return lumen_true(); }
LumenVal lumen_compress_zstd_compress(LumenVal xv, LumenVal lvl) {
    (void)lvl;
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    L2BBuf out; l2b_init(&out);
    uint8_t hdr[6] = {0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00}; l2b_mem(&out, hdr, 6);
    if (n == 0) { uint8_t eb[3] = {0x01, 0x00, 0x00}; l2b_mem(&out, eb, 3); }
    else {
        size_t off = 0;
        while (off < n) {
            size_t ch = n - off; if (ch > 131071) ch = 131071;
            uint32_t last = (off + ch == n) ? 1U : 0U;
            uint32_t bh = last | ((uint32_t)ch << 3);
            uint8_t b3[3] = { (uint8_t)bh, (uint8_t)(bh >> 8), (uint8_t)(bh >> 16) };
            l2b_mem(&out, b3, 3); l2b_mem(&out, d + off, ch); off += ch;
        }
    }
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); rt_scratch_free(d); return v;
}
LumenVal lumen_compress_zstd_decompress(LumenVal xv) {
    size_t n = 0; uint8_t *src = rt_extract_bytes(xv, &n);
    if (n < 9 || src[0] != 0x28 || src[1] != 0xb5 || src[2] != 0x2f || src[3] != 0xfd) {
        rt_scratch_free(src); lumen_die("compress.zstd_decompress: invalid zstd magic");
    }
    uint8_t fhd = src[4]; size_t pos = 5 + ((fhd & 0x20) ? 0 : 1);
    int df = fhd & 3; pos += (df == 1) ? 1 : (df == 2 ? 2 : (df == 3 ? 4 : 0));
    int ff = (fhd >> 6) & 3;
    pos += (ff == 0) ? ((fhd & 0x20) ? 1 : 0) : (ff == 1 ? 2 : (ff == 2 ? 4 : 8));
    L2BBuf out; l2b_init(&out);
    while (pos + 3 <= n) {
        uint32_t bh = (uint32_t)src[pos] | ((uint32_t)src[pos+1] << 8) | ((uint32_t)src[pos+2] << 16);
        pos += 3;
        uint32_t last = bh & 1U, bt = (bh >> 1) & 3U; size_t bsz = (size_t)(bh >> 3);
        if (bt == 0) {
            if (pos + bsz > n) { rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: truncated raw block"); }
            l2b_mem(&out, src + pos, bsz); pos += bsz;
        } else if (bt == 1) {
            if (pos >= n) { rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: truncated rle block"); }
            uint8_t byte = src[pos++];
            l2b_grow(&out, bsz); memset(out.p + out.len, byte, bsz); out.len += bsz;
        } else {
            rt_scratch_free(out.p); rt_scratch_free(src); lumen_die("compress.zstd_decompress: unsupported block type");
        }
        if (last) break;
    }
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p); rt_scratch_free(src); return v;
}

/* ---- crypto.* Wave L.2a primitives ------------------------------------- */

static inline uint64_t l2_rotr64(uint64_t x, int n) { return (x >> n) | (x << (64 - n)); }
static inline uint32_t l2_rotr32(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }
static inline uint32_t l2_rotl32(uint32_t x, int n) { return (x << n) | (x >> (32 - n)); }

static void l2_sha512_raw(const uint8_t *msg, size_t len, uint8_t out[64]) {
    static const uint64_t K[80] = {
        0x428a2f98d728ae22ULL,0x7137449123ef65cdULL,0xb5c0fbcfec4d3b2fULL,0xe9b5dba58189dbbcULL,
        0x3956c25bf348b538ULL,0x59f111f1b605d019ULL,0x923f82a4af194f9bULL,0xab1c5ed5da6d8118ULL,
        0xd807aa98a3030242ULL,0x12835b0145706fbeULL,0x243185be4ee4b28cULL,0x550c7dc3d5ffb4e2ULL,
        0x72be5d74f27b896fULL,0x80deb1fe3b1696b1ULL,0x9bdc06a725c71235ULL,0xc19bf174cf692694ULL,
        0xe49b69c19ef14ad2ULL,0xefbe4786384f25e3ULL,0x0fc19dc68b8cd5b5ULL,0x240ca1cc77ac9c65ULL,
        0x2de92c6f592b0275ULL,0x4a7484aa6ea6e483ULL,0x5cb0a9dcbd41fbd4ULL,0x76f988da831153b5ULL,
        0x983e5152ee66dfabULL,0xa831c66d2db43210ULL,0xb00327c898fb213fULL,0xbf597fc7beef0ee4ULL,
        0xc6e00bf33da88fc2ULL,0xd5a79147930aa725ULL,0x06ca6351e003826fULL,0x142929670a0e6e70ULL,
        0x27b70a8546d22ffcULL,0x2e1b21385c26c926ULL,0x4d2c6dfc5ac42aedULL,0x53380d139d95b3dfULL,
        0x650a73548baf63deULL,0x766a0abb3c77b2a8ULL,0x81c2c92e47edaee6ULL,0x92722c851482353bULL,
        0xa2bfe8a14cf10364ULL,0xa81a664bbc423001ULL,0xc24b8b70d0f89791ULL,0xc76c51a30654be30ULL,
        0xd192e819d6ef5218ULL,0xd69906245565a910ULL,0xf40e35855771202aULL,0x106aa07032bbd1b8ULL,
        0x19a4c116b8d2d0c8ULL,0x1e376c085141ab53ULL,0x2748774cdf8eeb99ULL,0x34b0bcb5e19b48a8ULL,
        0x391c0cb3c5c95a63ULL,0x4ed8aa4ae3418acbULL,0x5b9cca4f7763e373ULL,0x682e6ff3d6b2b8a3ULL,
        0x748f82ee5defb2fcULL,0x78a5636f43172f60ULL,0x84c87814a1f0ab72ULL,0x8cc702081a6439ecULL,
        0x90befffa23631e28ULL,0xa4506cebde82bde9ULL,0xbef9a3f7b2c67915ULL,0xc67178f2e372532bULL,
        0xca273eceea26619cULL,0xd186b8c721c0c207ULL,0xeada7dd6cde0eb1eULL,0xf57d4f7fee6ed178ULL,
        0x06f067aa72176fbaULL,0x0a637dc5a2c898a6ULL,0x113f9804bef90daeULL,0x1b710b35131c471bULL,
        0x28db77f523047d84ULL,0x32caab7b40c72493ULL,0x3c9ebe0a15c9bebcULL,0x431d67c49c100d4cULL,
        0x4cc5d4becb3e42b6ULL,0x597f299cfc657e2aULL,0x5fcb6fab3ad6faecULL,0x6c44198c4a475817ULL
    };
    uint64_t h[8] = {
        0x6a09e667f3bcc908ULL,0xbb67ae8584caa73bULL,0x3c6ef372fe94f82bULL,0xa54ff53a5f1d36f1ULL,
        0x510e527fade682d1ULL,0x9b05688c2b3e6c1fULL,0x1f83d9abfb41bd6bULL,0x5be0cd19137e2179ULL
    };
    size_t rem2 = (len + 1 + 16) % 128;
    size_t pad_len = len + 1 + (rem2 ? (128 - rem2) : 0) + 16;
    uint8_t *buf = (uint8_t *)calloc(pad_len, 1);
    if (len) memcpy(buf, msg, len);
    buf[len] = 0x80;
    l2_w64be(buf + pad_len - 8, (uint64_t)len * 8ULL);
    for (size_t off = 0; off < pad_len; off += 128) {
        uint64_t w[80];
        for (int i = 0; i < 16; i++) w[i] = l2_r64be(buf + off + i * 8);
        for (int i = 16; i < 80; i++) {
            uint64_t s0 = l2_rotr64(w[i-15], 1) ^ l2_rotr64(w[i-15], 8) ^ (w[i-15] >> 7);
            uint64_t s1 = l2_rotr64(w[i-2], 19) ^ l2_rotr64(w[i-2], 61) ^ (w[i-2] >> 6);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint64_t a=h[0], b=h[1], c=h[2], d=h[3], e=h[4], f=h[5], g=h[6], hh=h[7];
        for (int i = 0; i < 80; i++) {
            uint64_t s1 = l2_rotr64(e, 14) ^ l2_rotr64(e, 18) ^ l2_rotr64(e, 41);
            uint64_t ch = (e & f) ^ ((~e) & g);
            uint64_t t1 = hh + s1 + ch + K[i] + w[i];
            uint64_t s0 = l2_rotr64(a, 28) ^ l2_rotr64(a, 34) ^ l2_rotr64(a, 39);
            uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint64_t t2 = s0 + maj;
            hh=g; g=f; f=e; e=d+t1; d=c; c=b; b=a; a=t1+t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    free(buf);
    for (int i = 0; i < 8; i++) l2_w64be(out + i * 8, h[i]);
}

LumenVal lumen_crypto_sha512(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t dig[64]; l2_sha512_raw(d, n, dig); rt_scratch_free(d);
    return rt_bytes_to_hex_val(dig, 64);
}

static void l2_b3_g(uint32_t s[16], size_t a, size_t b, size_t c, size_t d, uint32_t mx, uint32_t my) {
    s[a] = s[a] + s[b] + mx; s[d] = l2_rotr32(s[d] ^ s[a], 16);
    s[c] = s[c] + s[d];      s[b] = l2_rotr32(s[b] ^ s[c], 12);
    s[a] = s[a] + s[b] + my; s[d] = l2_rotr32(s[d] ^ s[a], 8);
    s[c] = s[c] + s[d];      s[b] = l2_rotr32(s[b] ^ s[c], 7);
}
static void l2_b3_compress(const uint32_t cv[8], const uint8_t blk[64], uint64_t ctr, uint32_t blen, uint32_t flags, uint32_t out[16]) {
    static const uint32_t IV[8] = {0x6A09E667U,0xBB67AE85U,0x3C6EF372U,0xA54FF53AU,0x510E527FU,0x9B05688CU,0x1F83D9ABU,0x5BE0CD19U};
    static const uint8_t PERM[16] = {2,6,3,10,7,0,4,13,1,11,12,5,9,14,15,8};
    uint32_t m[16], s[16];
    for (int i = 0; i < 16; i++) m[i] = l2_r32le(blk + i * 4);
    for (int i = 0; i < 8; i++) s[i] = cv[i];
    for (int i = 0; i < 4; i++) s[8 + i] = IV[i];
    s[12] = (uint32_t)ctr; s[13] = (uint32_t)(ctr >> 32); s[14] = blen; s[15] = flags;
    for (int r = 0; r < 7; r++) {
        l2_b3_g(s,0,4,8,12,m[0],m[1]); l2_b3_g(s,1,5,9,13,m[2],m[3]); l2_b3_g(s,2,6,10,14,m[4],m[5]); l2_b3_g(s,3,7,11,15,m[6],m[7]);
        l2_b3_g(s,0,5,10,15,m[8],m[9]); l2_b3_g(s,1,6,11,12,m[10],m[11]); l2_b3_g(s,2,7,8,13,m[12],m[13]); l2_b3_g(s,3,4,9,14,m[14],m[15]);
        uint32_t nm[16]; for (int i = 0; i < 16; i++) nm[i] = m[PERM[i]]; memcpy(m, nm, sizeof m);
    }
    for (int i = 0; i < 8; i++) { s[i] ^= s[i + 8]; s[i + 8] ^= cv[i]; }
    memcpy(out, s, sizeof s);
}

static void l2_blake3_raw(const uint8_t *inp, size_t len, uint8_t out[32]) {
    static const uint32_t IV[8] = {0x6A09E667U,0xBB67AE85U,0x3C6EF372U,0xA54FF53AU,0x510E527FU,0x9B05688CU,0x1F83D9ABU,0x5BE0CD19U};
    uint32_t stack[64][8]; size_t sp = 0;
    size_t nchunks = len ? ((len + 1023) / 1024) : 1;
    uint32_t out_cv[8] = {0}, out_w[16] = {0}; uint8_t last_blk[64]; uint64_t last_ctr = 0; uint32_t last_len = 0, last_flg = 0;
    for (size_t ci = 0; ci < nchunks; ci++) {
        size_t cs = ci * 1024, ce = cs + 1024; if (ce > len) ce = len;
        size_t clen = ce - cs;
        uint32_t cv[8]; memcpy(cv, IV, sizeof cv);
        size_t nb = clen ? ((clen + 63) / 64) : 1;
        for (size_t bi = 0; bi < nb; bi++) {
            size_t bs = cs + bi * 64, be = bs + 64; if (be > ce) be = ce;
            uint32_t flg = 0;
            if (bi == 0) flg |= 1U;
            if (bi + 1 == nb) flg |= 2U;
            uint8_t blk[64]; memset(blk, 0, sizeof blk);
            if (be > bs) memcpy(blk, inp + bs, be - bs);
            if (ci + 1 == nchunks && nchunks == 1 && bi + 1 == nb) {
                memcpy(out_cv, cv, sizeof cv); memcpy(last_blk, blk, 64);
                last_ctr = (uint64_t)ci; last_len = (uint32_t)(be - bs); last_flg = flg | 8U;
            } else {
                uint32_t res[16]; l2_b3_compress(cv, blk, (uint64_t)ci, (uint32_t)(be - bs), flg, res);
                memcpy(cv, res, sizeof cv);
            }
        }
        if (nchunks == 1) break;
        uint64_t total = (uint64_t)(ci + 1);
        uint32_t cur[8]; memcpy(cur, cv, sizeof cur);
        if (ci + 1 < nchunks) {
            while ((total & 1ULL) == 0ULL) {
                uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
                uint8_t pblk[64];
                for (int i = 0; i < 8; i++) { l2_w32le(pblk + i * 4, left[i]); l2_w32le(pblk + 32 + i * 4, cur[i]); }
                uint32_t res[16]; l2_b3_compress(IV, pblk, 0, 64, 4U, res); memcpy(cur, res, sizeof cur);
                total >>= 1;
            }
            memcpy(stack[sp++], cur, sizeof cur);
        } else {
            while (sp > 1) {
                uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
                uint8_t pblk[64];
                for (int i = 0; i < 8; i++) { l2_w32le(pblk + i * 4, left[i]); l2_w32le(pblk + 32 + i * 4, cur[i]); }
                uint32_t res[16]; l2_b3_compress(IV, pblk, 0, 64, 4U, res); memcpy(cur, res, sizeof cur);
            }
            uint32_t left[8]; memcpy(left, stack[--sp], sizeof left);
            memcpy(out_cv, IV, sizeof IV);
            for (int i = 0; i < 8; i++) { l2_w32le(last_blk + i * 4, left[i]); l2_w32le(last_blk + 32 + i * 4, cur[i]); }
            last_ctr = 0; last_len = 64; last_flg = 4U | 8U;
        }
    }
    l2_b3_compress(out_cv, last_blk, last_ctr, last_len, last_flg, out_w);
    for (int i = 0; i < 8; i++) l2_w32le(out + i * 4, out_w[i]);
}

LumenVal lumen_crypto_blake3(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n);
    uint8_t dig[32]; l2_blake3_raw(d, n, dig); rt_scratch_free(d);
    return rt_bytes_to_hex_val(dig, 32);
}

LumenVal lumen_crypto_hkdf_sha256(LumenVal ikmv, LumenVal saltv, LumenVal infov, LumenVal lenv) {
    size_t ikl=0, sl=0, il=0;
    uint8_t *ikm = rt_extract_bytes(ikmv, &ikl);
    uint8_t *salt = rt_extract_bytes(saltv, &sl);
    uint8_t *info = rt_extract_bytes(infov, &il);
    int64_t olen = lumen_to_int(lenv); if (olen < 0) olen = 0;
    uint8_t zsalt[32] = {0}, prk[32];
    l2_hmac_sha256_raw(sl ? salt : zsalt, sl ? sl : 32, ikm, ikl, prk);
    uint8_t *okm = (uint8_t *)malloc((size_t)olen ? (size_t)olen : 1);
    uint8_t t[32]; size_t tlen = 0, got = 0; uint8_t cnt = 1;
    uint8_t *blk = (uint8_t *)malloc(32 + il + 1);
    while (got < (size_t)olen) {
        if (tlen) memcpy(blk, t, tlen);
        if (il) memcpy(blk + tlen, info, il);
        blk[tlen + il] = cnt++;
        l2_hmac_sha256_raw(prk, 32, blk, tlen + il + 1, t);
        tlen = 32;
        size_t take = (size_t)olen - got; if (take > 32) take = 32;
        memcpy(okm + got, t, take); got += take;
    }
    LumenVal v = l2_bytes_to_list(okm, (size_t)olen);
    free(blk); free(okm); rt_scratch_free(ikm); rt_scratch_free(salt); rt_scratch_free(info); return v;
}

LumenVal lumen_crypto_pbkdf2_sha256(LumenVal pv, LumenVal sv, LumenVal itv, LumenVal dklv) {
    size_t pl=0, sl=0;
    uint8_t *pass = rt_extract_bytes(pv, &pl);
    uint8_t *salt = rt_extract_bytes(sv, &sl);
    int64_t iters = lumen_to_int(itv); if (iters < 1) iters = 1;
    int64_t dklen = lumen_to_int(dklv); if (dklen < 0) dklen = 0;
    uint8_t *out = (uint8_t *)malloc((size_t)dklen ? (size_t)dklen : 1);
    uint8_t *sb = (uint8_t *)malloc(sl + 4);
    if (sl) memcpy(sb, salt, sl);
    size_t blocks = ((size_t)dklen + 31) / 32, off = 0;
    for (size_t b = 1; b <= blocks; b++) {
        l2_w32be(sb + sl, (uint32_t)b);
        uint8_t u[32], t[32];
        l2_hmac_sha256_raw(pass, pl, sb, sl + 4, u);
        memcpy(t, u, 32);
        for (int64_t it = 1; it < iters; it++) {
            l2_hmac_sha256_raw(pass, pl, u, 32, u);
            for (int k = 0; k < 32; k++) t[k] ^= u[k];
        }
        size_t take = (size_t)dklen - off; if (take > 32) take = 32;
        memcpy(out + off, t, take); off += take;
    }
    LumenVal v = l2_bytes_to_list(out, (size_t)dklen);
    free(sb); free(out); rt_scratch_free(pass); rt_scratch_free(salt); return v;
}

/* BLAKE2b + RFC 9106 Argon2id */
static void l2_b2b_g(uint64_t v[16], int a, int b, int c, int d, uint64_t x, uint64_t y) {
    v[a] += v[b] + x; v[d] = l2_rotr64(v[d] ^ v[a], 32);
    v[c] += v[d];     v[b] = l2_rotr64(v[b] ^ v[c], 24);
    v[a] += v[b] + y; v[d] = l2_rotr64(v[d] ^ v[a], 16);
    v[c] += v[d];     v[b] = l2_rotr64(v[b] ^ v[c], 63);
}
static void l2_blake2b(size_t out_len, const uint8_t *data, size_t len, uint8_t *out) {
    static const uint64_t IV[8] = {
        0x6a09e667f3bcc908ULL,0xbb67ae8584caa73bULL,0x3c6ef372fe94f82bULL,0xa54ff53a5f1d36f1ULL,
        0x510e527fade682d1ULL,0x9b05688c2b3e6c1fULL,0x1f83d9abfb41bd6bULL,0x5be0cd19137e2179ULL
    };
    static const uint8_t SIG[12][16] = {
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15},{14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3},
        {11,8,12,0,5,2,15,13,10,14,3,6,7,1,9,4},{7,9,3,1,13,12,11,14,2,6,5,10,4,0,15,8},
        {9,0,5,7,2,4,10,15,14,1,11,12,6,8,3,13},{2,12,6,10,0,11,8,3,4,13,7,5,15,14,1,9},
        {12,5,1,15,14,13,4,10,0,7,6,3,9,2,8,11},{13,11,7,14,12,1,3,9,5,0,15,4,8,6,2,10},
        {6,15,14,9,11,3,0,8,12,2,13,7,1,4,10,5},{10,2,8,4,7,6,1,5,15,11,9,14,3,12,13,0},
        {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15},{14,10,4,8,9,15,13,6,1,12,0,2,11,7,5,3}
    };
    size_t ol = out_len < 1 ? 1 : (out_len > 64 ? 64 : out_len);
    uint64_t h[8]; memcpy(h, IV, sizeof h);
    h[0] ^= 0x01010000ULL ^ (uint64_t)ol;
    size_t pos = 0; uint64_t t = 0;
    while (len - pos > 128) {
        t += 128;
        uint64_t v[16], m[16];
        for (int i = 0; i < 16; i++) m[i] = l2_r64le(data + pos + i * 8);
        for (int i = 0; i < 8; i++) { v[i] = h[i]; v[8+i] = IV[i]; }
        v[12] ^= t;
        for (int r = 0; r < 12; r++) {
            l2_b2b_g(v,0,4,8,12,m[SIG[r][0]],m[SIG[r][1]]); l2_b2b_g(v,1,5,9,13,m[SIG[r][2]],m[SIG[r][3]]);
            l2_b2b_g(v,2,6,10,14,m[SIG[r][4]],m[SIG[r][5]]); l2_b2b_g(v,3,7,11,15,m[SIG[r][6]],m[SIG[r][7]]);
            l2_b2b_g(v,0,5,10,15,m[SIG[r][8]],m[SIG[r][9]]); l2_b2b_g(v,1,6,11,12,m[SIG[r][10]],m[SIG[r][11]]);
            l2_b2b_g(v,2,7,8,13,m[SIG[r][12]],m[SIG[r][13]]); l2_b2b_g(v,3,4,9,14,m[SIG[r][14]],m[SIG[r][15]]);
        }
        for (int i = 0; i < 8; i++) h[i] ^= v[i] ^ v[i+8];
        pos += 128;
    }
    uint8_t last[128] = {0}; size_t rem = len - pos;
    if (rem) memcpy(last, data + pos, rem);
    t += rem;
    uint64_t v[16], m[16];
    for (int i = 0; i < 16; i++) m[i] = l2_r64le(last + i * 8);
    for (int i = 0; i < 8; i++) { v[i] = h[i]; v[8+i] = IV[i]; }
    v[12] ^= t; v[14] = ~v[14];
    for (int r = 0; r < 12; r++) {
        l2_b2b_g(v,0,4,8,12,m[SIG[r][0]],m[SIG[r][1]]); l2_b2b_g(v,1,5,9,13,m[SIG[r][2]],m[SIG[r][3]]);
        l2_b2b_g(v,2,6,10,14,m[SIG[r][4]],m[SIG[r][5]]); l2_b2b_g(v,3,7,11,15,m[SIG[r][6]],m[SIG[r][7]]);
        l2_b2b_g(v,0,5,10,15,m[SIG[r][8]],m[SIG[r][9]]); l2_b2b_g(v,1,6,11,12,m[SIG[r][10]],m[SIG[r][11]]);
        l2_b2b_g(v,2,7,8,13,m[SIG[r][12]],m[SIG[r][13]]); l2_b2b_g(v,3,4,9,14,m[SIG[r][14]],m[SIG[r][15]]);
    }
    for (int i = 0; i < 8; i++) h[i] ^= v[i] ^ v[i+8];
    uint8_t full[64];
    for (int i = 0; i < 8; i++) l2_w64le(full + i * 8, h[i]);
    memcpy(out, full, ol);
}

static void l2_argon2_h_prime(size_t out_len, const uint8_t *inp, size_t in_len, uint8_t *out) {
    uint8_t *buf = (uint8_t *)malloc(4 + in_len);
    l2_w32le(buf, (uint32_t)out_len);
    if (in_len) memcpy(buf + 4, inp, in_len);
    if (out_len <= 64) { l2_blake2b(out_len, buf, 4 + in_len, out); free(buf); return; }
    uint8_t v[64]; l2_blake2b(64, buf, 4 + in_len, v); free(buf);
    memcpy(out, v, 32);
    size_t pos = 32, r = ((out_len + 31) / 32) - 2;
    for (size_t i = 2; i <= r; i++) {
        l2_blake2b(64, v, 64, v);
        memcpy(out + pos, v, 32); pos += 32;
    }
    size_t last_len = out_len - 32 * r;
    l2_blake2b(last_len, v, 64, out + pos);
}

static inline uint64_t l2_flamka(uint64_t x, uint64_t y) {
    return x + y + 2ULL * ((x & 0xffffffffULL) * (y & 0xffffffffULL));
}
static void l2_a2_g(uint64_t r[128], int a, int b, int c, int d) {
    r[a] = l2_flamka(r[a], r[b]); r[d] = l2_rotr64(r[d] ^ r[a], 32);
    r[c] = l2_flamka(r[c], r[d]); r[b] = l2_rotr64(r[b] ^ r[c], 24);
    r[a] = l2_flamka(r[a], r[b]); r[d] = l2_rotr64(r[d] ^ r[a], 16);
    r[c] = l2_flamka(r[c], r[d]); r[b] = l2_rotr64(r[b] ^ r[c], 63);
}
static void l2_a2_perm16(uint64_t r[128], const int *idx) {
    l2_a2_g(r,idx[0],idx[4],idx[8],idx[12]); l2_a2_g(r,idx[1],idx[5],idx[9],idx[13]);
    l2_a2_g(r,idx[2],idx[6],idx[10],idx[14]); l2_a2_g(r,idx[3],idx[7],idx[11],idx[15]);
    l2_a2_g(r,idx[0],idx[5],idx[10],idx[15]); l2_a2_g(r,idx[1],idx[6],idx[11],idx[12]);
    l2_a2_g(r,idx[2],idx[7],idx[8],idx[13]); l2_a2_g(r,idx[3],idx[4],idx[9],idx[14]);
}
static void l2_a2_fill(const uint64_t prev[128], const uint64_t refb[128], uint64_t next[128], int with_xor) {
    uint64_t r[128], z[128];
    for (int i = 0; i < 128; i++) { r[i] = prev[i] ^ refb[i]; z[i] = r[i]; }
    for (int row = 0; row < 8; row++) {
        int s = row * 16;
        int idx[16] = {s,s+1,s+2,s+3,s+4,s+5,s+6,s+7,s+8,s+9,s+10,s+11,s+12,s+13,s+14,s+15};
        l2_a2_perm16(z, idx);
    }
    for (int col = 0; col < 8; col++) {
        int s = col * 2;
        int idx[16] = {s,s+1,s+16,s+17,s+32,s+33,s+48,s+49,s+64,s+65,s+80,s+81,s+96,s+97,s+112,s+113};
        l2_a2_perm16(z, idx);
    }
    for (int i = 0; i < 128; i++) next[i] = with_xor ? (next[i] ^ r[i] ^ z[i]) : (r[i] ^ z[i]);
}

LumenVal lumen_crypto_argon2id(LumenVal pv, LumenVal sv, LumenVal mv, LumenVal itv, LumenVal olv) {
    size_t pl = 0, sl = 0;
    uint8_t *pwd = rt_extract_bytes(pv, &pl);
    uint8_t *salt = rt_extract_bytes(sv, &sl);
    int64_t m_req = lumen_to_int(mv); if (m_req < 8) m_req = 8;
    size_t seg_len = (size_t)(m_req / 4), m_blocks = seg_len * 4;
    int64_t t_cost = lumen_to_int(itv); if (t_cost < 1) t_cost = 1;
    int64_t ol = lumen_to_int(olv); if (ol < 4) ol = 4; if (ol > 1024) ol = 1024;

    uint8_t *h0_in = (uint8_t *)malloc(44 + pl + sl);
    uint32_t hdr_w[7] = {1U, (uint32_t)ol, (uint32_t)m_blocks, (uint32_t)t_cost, 0x13U, 2U, (uint32_t)pl};
    for (int i = 0; i < 7; i++) l2_w32le(h0_in + i * 4, hdr_w[i]);
    if (pl) memcpy(h0_in + 28, pwd, pl);
    l2_w32le(h0_in + 28 + pl, (uint32_t)sl);
    if (sl) memcpy(h0_in + 32 + pl, salt, sl);
    l2_w32le(h0_in + 32 + pl + sl, 0); l2_w32le(h0_in + 36 + pl + sl, 0);
    uint8_t h0[64]; l2_blake2b(64, h0_in, 40 + pl + sl, h0); free(h0_in);

    uint64_t (*mem)[128] = (uint64_t (*)[128])calloc(m_blocks, sizeof(uint64_t[128]));
    for (int idx = 0; idx < 2; idx++) {
        uint8_t seed[72] = {0}, blk[1024];
        memcpy(seed, h0, 64); l2_w32le(seed + 64, (uint32_t)idx);
        l2_argon2_h_prime(1024, seed, 72, blk);
        for (int w = 0; w < 128; w++) mem[idx][w] = l2_r64le(blk + w * 8);
    }
    uint64_t zero_blk[128] = {0};
    for (int64_t pass = 0; pass < t_cost; pass++) {
        for (size_t slice = 0; slice < 4; slice++) {
            int data_indep = (pass == 0 && slice < 2);
            size_t start_idx = (pass == 0 && slice == 0) ? 2 : 0;
            uint64_t addr_in[128] = {0}, addr_blk[128] = {0};
            if (data_indep) {
                addr_in[0] = (uint64_t)pass; addr_in[1] = 0; addr_in[2] = slice;
                addr_in[3] = m_blocks; addr_in[4] = (uint64_t)t_cost; addr_in[5] = 2;
            }
            for (size_t idx = start_idx; idx < seg_len; idx++) {
                size_t cur = slice * seg_len + idx;
                size_t prev = (cur == 0) ? (m_blocks - 1) : (cur - 1);
                uint64_t j1;
                if (data_indep) {
                    if (idx == start_idx || idx % 128 == 0) {
                        addr_in[6]++;
                        uint64_t tmp[128];
                        l2_a2_fill(zero_blk, addr_in, tmp, 0);
                        l2_a2_fill(zero_blk, tmp, addr_blk, 0);
                    }
                    j1 = addr_blk[idx % 128] & 0xffffffffULL;
                } else {
                    j1 = mem[prev][0] & 0xffffffffULL;
                }
                size_t area = (pass == 0) ? (slice * seg_len + idx - 1) : (m_blocks - seg_len + idx - 1);
                size_t start_pos = (pass == 0) ? 0 : (((slice + 1) % 4) * seg_len);
                uint64_t x = (j1 * j1) >> 32;
                uint64_t y = ((uint64_t)area * x) >> 32;
                uint64_t zz = (uint64_t)area - 1 - y;
                size_t ref_pos = (start_pos + (size_t)zz) % m_blocks;
                uint64_t prev_c[128], ref_c[128];
                memcpy(prev_c, mem[prev], sizeof prev_c); memcpy(ref_c, mem[ref_pos], sizeof ref_c);
                l2_a2_fill(prev_c, ref_c, mem[cur], pass > 0);
            }
        }
    }
    uint8_t fin[1024];
    for (int i = 0; i < 128; i++) l2_w64le(fin + i * 8, mem[m_blocks - 1][i]);
    free(mem); rt_scratch_free(pwd); rt_scratch_free(salt);
    uint8_t *out = (uint8_t *)malloc((size_t)ol);
    l2_argon2_h_prime((size_t)ol, fin, 1024, out);
    LumenVal res = l2_bytes_to_list(out, (size_t)ol);
    free(out);
    return res;
}

/* AES-128/256-GCM */
static void l2_aes_expand(const uint8_t *key, size_t klen, uint32_t rk[60], int *nr) {
    static const uint8_t SB[256] = {
        0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
        0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
        0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
        0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
        0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
        0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
        0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
        0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
        0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
        0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
        0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
        0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
        0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
        0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
        0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
        0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
    };
    static const uint32_t RCON[11] = {0,0x01000000,0x02000000,0x04000000,0x08000000,0x10000000,0x20000000,0x40000000,0x80000000,0x1b000000,0x36000000};
    int nk = (int)(klen / 4); *nr = nk + 6;
    for (int i = 0; i < nk; i++) rk[i] = l2_r32be(key + i * 4);
    for (int i = nk; i < 4 * (*nr + 1); i++) {
        uint32_t tmp = rk[i - 1];
        if (i % nk == 0) {
            uint32_t r = (tmp << 8) | (tmp >> 24);
            tmp = ((uint32_t)SB[r>>24]<<24) | ((uint32_t)SB[(r>>16)&0xff]<<16) | ((uint32_t)SB[(r>>8)&0xff]<<8) | SB[r&0xff];
            tmp ^= RCON[i / nk];
        } else if (nk > 6 && i % nk == 4) {
            tmp = ((uint32_t)SB[tmp>>24]<<24) | ((uint32_t)SB[(tmp>>16)&0xff]<<16) | ((uint32_t)SB[(tmp>>8)&0xff]<<8) | SB[tmp&0xff];
        }
        rk[i] = rk[i - nk] ^ tmp;
    }
}
static void l2_aes_encrypt_block(const uint32_t *rk, int nr, const uint8_t in[16], uint8_t out[16]) {
    static const uint8_t SB[256] = {
        0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
        0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
        0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
        0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
        0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
        0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
        0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
        0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
        0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
        0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
        0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
        0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
        0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
        0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
        0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
        0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
    };
    uint8_t s[16]; memcpy(s, in, 16);
    for (int i = 0; i < 4; i++) { uint32_t w = l2_r32be(s + i*4) ^ rk[i]; l2_w32be(s + i*4, w); }
    for (int r = 1; r <= nr; r++) {
        for (int i = 0; i < 16; i++) s[i] = SB[s[i]];
        uint8_t t = s[1]; s[1]=s[5]; s[5]=s[9]; s[9]=s[13]; s[13]=t;
        t = s[2]; s[2]=s[10]; s[10]=t; t = s[6]; s[6]=s[14]; s[14]=t;
        t = s[15]; s[15]=s[11]; s[11]=s[7]; s[7]=s[3]; s[3]=t;
        if (r < nr) {
            for (int c = 0; c < 4; c++) {
                uint8_t a0=s[c*4], a1=s[c*4+1], a2=s[c*4+2], a3=s[c*4+3];
                #define XT(x) (uint8_t)(((x) << 1) ^ (((x) & 0x80) ? 0x1b : 0))
                s[c*4]   = XT(a0)^XT(a1)^a1^a2^a3;
                s[c*4+1] = a0^XT(a1)^XT(a2)^a2^a3;
                s[c*4+2] = a0^a1^XT(a2)^XT(a3)^a3;
                s[c*4+3] = XT(a0)^a0^a1^a2^XT(a3);
                #undef XT
            }
        }
        for (int i = 0; i < 4; i++) { uint32_t w = l2_r32be(s + i*4) ^ rk[r*4 + i]; l2_w32be(s + i*4, w); }
    }
    memcpy(out, s, 16);
}
static void l2_ghash_mul(uint8_t x[16], const uint8_t y[16]) {
    uint64_t zh = 0, zl = 0;
    uint64_t vh = l2_r64be(y), vl = l2_r64be(y + 8);
    uint64_t xh = l2_r64be(x), xl = l2_r64be(x + 8);
    for (int i = 0; i < 128; i++) {
        uint64_t bit = (i < 64) ? ((xh >> (63 - i)) & 1ULL) : ((xl >> (127 - i)) & 1ULL);
        if (bit) { zh ^= vh; zl ^= vl; }
        uint64_t lsb = vl & 1ULL;
        vl = (vl >> 1) | (vh << 63); vh >>= 1;
        if (lsb) vh ^= 0xe100000000000000ULL;
    }
    l2_w64be(x, zh); l2_w64be(x + 8, zl);
}
static void l2_ghash_auth(const uint8_t h[16], const uint8_t *aad, size_t alen, const uint8_t *ct, size_t clen, uint8_t tag[16]) {
    memset(tag, 0, 16);
    for (size_t off = 0; off < alen; off += 16) {
        size_t take = alen - off < 16 ? alen - off : 16;
        for (size_t i = 0; i < take; i++) tag[i] ^= aad[off + i];
        l2_ghash_mul(tag, h);
    }
    for (size_t off = 0; off < clen; off += 16) {
        size_t take = clen - off < 16 ? clen - off : 16;
        for (size_t i = 0; i < take; i++) tag[i] ^= ct[off + i];
        l2_ghash_mul(tag, h);
    }
    uint8_t lens[16]; l2_w64be(lens, (uint64_t)alen * 8ULL); l2_w64be(lens + 8, (uint64_t)clen * 8ULL);
    for (int i = 0; i < 16; i++) tag[i] ^= lens[i];
    l2_ghash_mul(tag, h);
}

LumenVal lumen_crypto_aes_gcm_encrypt(LumenVal kv, LumenVal nv, LumenVal pv, LumenVal av) {
    size_t kl=0, nl=0, pl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl), *nonce=rt_extract_bytes(nv,&nl), *pt=rt_extract_bytes(pv,&pl), *aad=rt_extract_bytes(av,&al);
    if ((kl != 16 && kl != 24 && kl != 32) || nl != 12) { rt_scratch_free(key); free(nonce); free(pt); free(aad); lumen_die("crypto.aes_gcm: key must be 16/24/32B and nonce 12B"); }
    uint32_t rk[60]; int nr = 0; l2_aes_expand(key, kl, rk, &nr);
    uint8_t z[16] = {0}, h[16], j0[16] = {0}; l2_aes_encrypt_block(rk, nr, z, h);
    memcpy(j0, nonce, 12); j0[15] = 1;
    uint8_t *out = (uint8_t *)malloc(pl + 16);
    for (size_t off = 0, ctr = 2; off < pl; off += 16, ctr++) {
        uint8_t cb[16], ks[16]; memcpy(cb, j0, 12); l2_w32be(cb + 12, (uint32_t)ctr);
        l2_aes_encrypt_block(rk, nr, cb, ks);
        size_t take = pl - off < 16 ? pl - off : 16;
        for (size_t i = 0; i < take; i++) out[off + i] = pt[off + i] ^ ks[i];
    }
    uint8_t s[16], e0[16]; l2_ghash_auth(h, aad, al, out, pl, s); l2_aes_encrypt_block(rk, nr, j0, e0);
    for (int i = 0; i < 16; i++) out[pl + i] = s[i] ^ e0[i];
    LumenVal v = l2_bytes_to_list(out, pl + 16);
    free(out); rt_scratch_free(key); free(nonce); free(pt); free(aad); return v;
}

LumenVal lumen_crypto_aes_gcm_decrypt(LumenVal kv, LumenVal nv, LumenVal ctv, LumenVal av) {
    size_t kl=0, nl=0, ctl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl), *nonce=rt_extract_bytes(nv,&nl), *ct_tag=rt_extract_bytes(ctv,&ctl), *aad=rt_extract_bytes(av,&al);
    if ((kl != 16 && kl != 24 && kl != 32) || nl != 12 || ctl < 16) { rt_scratch_free(key); free(nonce); free(ct_tag); free(aad); lumen_die("crypto.aes_gcm: invalid key/nonce/ciphertext"); }
    uint32_t rk[60]; int nr = 0; l2_aes_expand(key, kl, rk, &nr);
    uint8_t z[16] = {0}, h[16], j0[16] = {0}; l2_aes_encrypt_block(rk, nr, z, h);
    memcpy(j0, nonce, 12); j0[15] = 1;
    size_t clen = ctl - 16;
    uint8_t exp[16], e0[16]; l2_ghash_auth(h, aad, al, ct_tag, clen, exp); l2_aes_encrypt_block(rk, nr, j0, e0);
    uint8_t diff = 0; for (int i = 0; i < 16; i++) diff |= (uint8_t)((exp[i] ^ e0[i]) ^ ct_tag[clen + i]);
    if (diff != 0) { rt_scratch_free(key); free(nonce); free(ct_tag); free(aad); return lumen_nil(); }
    uint8_t *pt = (uint8_t *)malloc(clen ? clen : 1);
    for (size_t off = 0, ctr = 2; off < clen; off += 16, ctr++) {
        uint8_t cb[16], ks[16]; memcpy(cb, j0, 12); l2_w32be(cb + 12, (uint32_t)ctr);
        l2_aes_encrypt_block(rk, nr, cb, ks);
        size_t take = clen - off < 16 ? clen - off : 16;
        for (size_t i = 0; i < take; i++) pt[off + i] = ct_tag[off + i] ^ ks[i];
    }
    LumenVal v = l2_bytes_to_list(pt, clen);
    free(pt); rt_scratch_free(key); free(nonce); free(ct_tag); free(aad); return v;
}

/* ChaCha20-Poly1305 RFC 8439 */
static void l2_cc_qr(uint32_t s[16], int a, int b, int c, int d) {
    s[a]+=s[b]; s[d]=l2_rotl32(s[d]^s[a],16); s[c]+=s[d]; s[b]=l2_rotl32(s[b]^s[c],12);
    s[a]+=s[b]; s[d]=l2_rotl32(s[d]^s[a],8);  s[c]+=s[d]; s[b]=l2_rotl32(s[b]^s[c],7);
}
static void l2_chacha20_block(const uint8_t key[32], uint32_t ctr, const uint8_t nonce[12], uint8_t out[64]) {
    uint32_t st[16] = {0x61707865U,0x3320646eU,0x79622d32U,0x6b206574U,0,0,0,0,0,0,0,0,ctr,0,0,0}, w[16];
    for (int i = 0; i < 8; i++) st[4 + i] = l2_r32le(key + i * 4);
    for (int i = 0; i < 3; i++) st[13 + i] = l2_r32le(nonce + i * 4);
    memcpy(w, st, sizeof st);
    for (int r = 0; r < 10; r++) {
        l2_cc_qr(w,0,4,8,12); l2_cc_qr(w,1,5,9,13); l2_cc_qr(w,2,6,10,14); l2_cc_qr(w,3,7,11,15);
        l2_cc_qr(w,0,5,10,15); l2_cc_qr(w,1,6,11,12); l2_cc_qr(w,2,7,8,13); l2_cc_qr(w,3,4,9,14);
    }
    for (int i = 0; i < 16; i++) l2_w32le(out + i * 4, w[i] + st[i]);
}
static void l2_poly1305_mac(const uint8_t key[32], const uint8_t *aad, size_t alen, const uint8_t *ct, size_t clen, uint8_t tag[16]) {
    uint32_t t0=l2_r32le(key)&0x0fffffffU, t1=l2_r32le(key+4)&0x0ffffffcU, t2=l2_r32le(key+8)&0x0ffffffcU, t3=l2_r32le(key+12)&0x0ffffffcU;
    uint32_t r0=t0&0x3ffffffU, r1=((t0>>26)|(t1<<6))&0x3ffff03U, r2=((t1>>20)|(t2<<12))&0x3ffc0ffU, r3=((t2>>14)|(t3<<18))&0x3f03fffU, r4=(t3>>8)&0x00fffffU;
    uint32_t s1=r1*5, s2=r2*5, s3=r3*5, s4=r4*5;
    uint32_t h0=0, h1=0, h2=0, h3=0, h4=0;
    size_t apad = (16 - (alen % 16)) % 16, cpad = (16 - (clen % 16)) % 16;
    size_t tot = alen + apad + clen + cpad + 16;
    uint8_t *buf = (uint8_t *)calloc(tot, 1);
    if (alen) memcpy(buf, aad, alen);
    if (clen) memcpy(buf + alen + apad, ct, clen);
    l2_w64le(buf + alen + apad + clen + cpad, (uint64_t)alen);
    l2_w64le(buf + alen + apad + clen + cpad + 8, (uint64_t)clen);
    for (size_t off = 0; off < tot; off += 16) {
        h0 += l2_r32le(buf + off) & 0x3ffffffU;
        h1 += (l2_r32le(buf + off + 3) >> 2) & 0x3ffffffU;
        h2 += (l2_r32le(buf + off + 6) >> 4) & 0x3ffffffU;
        h3 += (l2_r32le(buf + off + 9) >> 6) & 0x3ffffffU;
        h4 += (l2_r32le(buf + off + 12) >> 8) | (1U << 24);
        uint64_t d0 = (uint64_t)h0*r0 + (uint64_t)h1*s4 + (uint64_t)h2*s3 + (uint64_t)h3*s2 + (uint64_t)h4*s1;
        uint64_t d1 = (uint64_t)h0*r1 + (uint64_t)h1*r0 + (uint64_t)h2*s4 + (uint64_t)h3*s3 + (uint64_t)h4*s2;
        uint64_t d2 = (uint64_t)h0*r2 + (uint64_t)h1*r1 + (uint64_t)h2*r0 + (uint64_t)h3*s4 + (uint64_t)h4*s3;
        uint64_t d3 = (uint64_t)h0*r3 + (uint64_t)h1*r2 + (uint64_t)h2*r1 + (uint64_t)h3*r0 + (uint64_t)h4*s4;
        uint64_t d4 = (uint64_t)h0*r4 + (uint64_t)h1*r3 + (uint64_t)h2*r2 + (uint64_t)h3*r1 + (uint64_t)h4*r0;
        uint32_t c = (uint32_t)(d0 >> 26); h0 = (uint32_t)d0 & 0x3ffffffU;
        d1 += c; c = (uint32_t)(d1 >> 26); h1 = (uint32_t)d1 & 0x3ffffffU;
        d2 += c; c = (uint32_t)(d2 >> 26); h2 = (uint32_t)d2 & 0x3ffffffU;
        d3 += c; c = (uint32_t)(d3 >> 26); h3 = (uint32_t)d3 & 0x3ffffffU;
        d4 += c; c = (uint32_t)(d4 >> 26); h4 = (uint32_t)d4 & 0x3ffffffU;
        h0 += c * 5U; c = h0 >> 26; h0 &= 0x3ffffffU; h1 += c;
    }
    free(buf);
    uint32_t c = h1 >> 26; h1 &= 0x3ffffffU; h2 += c; c = h2 >> 26; h2 &= 0x3ffffffU;
    h3 += c; c = h3 >> 26; h3 &= 0x3ffffffU; h4 += c; c = h4 >> 26; h4 &= 0x3ffffffU;
    h0 += c * 5U; c = h0 >> 26; h0 &= 0x3ffffffU; h1 += c;
    uint32_t g0=h0+5U; c=g0>>26; g0&=0x3ffffffU; uint32_t g1=h1+c; c=g1>>26; g1&=0x3ffffffU;
    uint32_t g2=h2+c; c=g2>>26; g2&=0x3ffffffU; uint32_t g3=h3+c; c=g3>>26; g3&=0x3ffffffU;
    uint32_t g4=h4+c-(1U<<26), mask=(g4>>31)-1U;
    h0=(h0&~mask)|(g0&mask); h1=(h1&~mask)|(g1&mask); h2=(h2&~mask)|(g2&mask); h3=(h3&~mask)|(g3&mask); h4=(h4&~mask)|(g4&mask);
    uint64_t f0 = ((uint64_t)((h0)|(h1<<26))) + l2_r32le(key+16);
    uint64_t f1 = ((uint64_t)((h1>>6)|(h2<<20))) + l2_r32le(key+20) + (f0>>32);
    uint64_t f2 = ((uint64_t)((h2>>12)|(h3<<14))) + l2_r32le(key+24) + (f1>>32);
    uint64_t f3 = ((uint64_t)((h3>>18)|(h4<<8))) + l2_r32le(key+28) + (f2>>32);
    l2_w32le(tag,(uint32_t)f0); l2_w32le(tag+4,(uint32_t)f1); l2_w32le(tag+8,(uint32_t)f2); l2_w32le(tag+12,(uint32_t)f3);
}

LumenVal lumen_crypto_chacha20_poly1305_encrypt(LumenVal kv, LumenVal nv, LumenVal pv, LumenVal av) {
    size_t kl=0, nl=0, pl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl), *nonce=rt_extract_bytes(nv,&nl), *pt=rt_extract_bytes(pv,&pl), *aad=rt_extract_bytes(av,&al);
    if (kl != 32 || nl != 12) { rt_scratch_free(key); free(nonce); free(pt); free(aad); lumen_die("crypto.chacha20: key must be 32B and nonce 12B"); }
    uint8_t otk[64]; l2_chacha20_block(key, 0, nonce, otk);
    uint8_t *out = (uint8_t *)malloc(pl + 16);
    for (size_t off = 0, ctr = 1; off < pl; off += 64, ctr++) {
        uint8_t ks[64]; l2_chacha20_block(key, (uint32_t)ctr, nonce, ks);
        size_t take = pl - off < 64 ? pl - off : 64;
        for (size_t i = 0; i < take; i++) out[off + i] = pt[off + i] ^ ks[i];
    }
    l2_poly1305_mac(otk, aad, al, out, pl, out + pl);
    LumenVal v = l2_bytes_to_list(out, pl + 16);
    free(out); rt_scratch_free(key); free(nonce); free(pt); free(aad); return v;
}

LumenVal lumen_crypto_chacha20_poly1305_decrypt(LumenVal kv, LumenVal nv, LumenVal ctv, LumenVal av) {
    size_t kl=0, nl=0, ctl=0, al=0;
    uint8_t *key=rt_extract_bytes(kv,&kl), *nonce=rt_extract_bytes(nv,&nl), *ct=rt_extract_bytes(ctv,&ctl), *aad=rt_extract_bytes(av,&al);
    if (kl != 32 || nl != 12 || ctl < 16) { rt_scratch_free(key); free(nonce); free(ct); free(aad); lumen_die("crypto.chacha20: invalid key/nonce/ciphertext"); }
    uint8_t otk[64], exp[16]; l2_chacha20_block(key, 0, nonce, otk);
    size_t clen = ctl - 16; l2_poly1305_mac(otk, aad, al, ct, clen, exp);
    uint8_t diff = 0; for (int i = 0; i < 16; i++) diff |= (uint8_t)(exp[i] ^ ct[clen + i]);
    if (diff != 0) { rt_scratch_free(key); free(nonce); free(ct); free(aad); return lumen_nil(); }
    uint8_t *pt = (uint8_t *)malloc(clen ? clen : 1);
    for (size_t off = 0, ctr = 1; off < clen; off += 64, ctr++) {
        uint8_t ks[64]; l2_chacha20_block(key, (uint32_t)ctr, nonce, ks);
        size_t take = clen - off < 64 ? clen - off : 64;
        for (size_t i = 0; i < take; i++) pt[off + i] = ct[off + i] ^ ks[i];
    }
    LumenVal v = l2_bytes_to_list(pt, clen);
    free(pt); rt_scratch_free(key); free(nonce); free(ct); free(aad); return v;
}

/* Curve25519 + Ed25519 (TweetNaCl 64-bit gf) */
typedef int64_t l2_gf[16];
static void l2_gf_car(l2_gf o) {
    for (int i = 0; i < 16; i++) { o[i] += 65536LL; int64_t c = o[i] >> 16; o[(i+1)*(i<15)] += c - 1 + 37 * (c - 1) * (i == 15); o[i] -= c << 16; }
}
static void l2_gf_sel(l2_gf p, l2_gf q, int b) {
    int64_t c = ~(b - 1);
    for (int i = 0; i < 16; i++) { int64_t t = c & (p[i] ^ q[i]); p[i] ^= t; q[i] ^= t; }
}
static void l2_gf_add(l2_gf o, const l2_gf a, const l2_gf b) { for (int i = 0; i < 16; i++) o[i] = a[i] + b[i]; }
static void l2_gf_sub(l2_gf o, const l2_gf a, const l2_gf b) { for (int i = 0; i < 16; i++) o[i] = a[i] - b[i]; }
static void l2_gf_mul(l2_gf o, const l2_gf a, const l2_gf b) {
    int64_t t[31] = {0};
    for (int i = 0; i < 16; i++) for (int j = 0; j < 16; j++) t[i + j] += a[i] * b[j];
    for (int i = 0; i < 15; i++) t[i] += 38 * t[i + 16];
    for (int i = 0; i < 16; i++) o[i] = t[i];
    l2_gf_car(o); l2_gf_car(o);
}
static void l2_gf_unpack(l2_gf o, const uint8_t n[32]) {
    for (int i = 0; i < 16; i++) o[i] = (int64_t)n[2*i] + ((int64_t)n[2*i+1] << 8);
    o[15] &= 0x7fff;
}
static void l2_gf_pack(uint8_t o[32], const l2_gf n) {
    l2_gf t, m; memcpy(t, n, sizeof t); l2_gf_car(t); l2_gf_car(t); l2_gf_car(t);
    for (int j = 0; j < 2; j++) {
        m[0] = t[0] - 0xffed;
        for (int i = 1; i < 15; i++) { m[i] = t[i] - 0xffff - ((m[i-1] >> 16) & 1); m[i-1] &= 0xffff; }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        int b = (int)((m[15] >> 16) & 1); m[14] &= 0xffff;
        l2_gf_sel(t, m, 1 - b);
    }
    for (int i = 0; i < 16; i++) { o[2*i] = (uint8_t)(t[i] & 0xff); o[2*i+1] = (uint8_t)(t[i] >> 8); }
}
static void l2_gf_inv(l2_gf o, const l2_gf inp) {
    l2_gf c; memcpy(c, inp, sizeof c);
    for (int a = 253; a >= 0; a--) { l2_gf_mul(c, c, c); if (a != 2 && a != 4) l2_gf_mul(c, c, inp); }
    memcpy(o, c, sizeof c);
}
static void l2_gf_pow2523(l2_gf o, const l2_gf inp) {
    l2_gf c; memcpy(c, inp, sizeof c);
    for (int a = 250; a >= 0; a--) { l2_gf_mul(c, c, c); if (a != 1) l2_gf_mul(c, c, inp); }
    memcpy(o, c, sizeof c);
}
static int l2_gf_neq(const l2_gf a, const l2_gf b) {
    uint8_t c[32], d[32]; l2_gf_pack(c, a); l2_gf_pack(d, b);
    int r = 0; for (int i = 0; i < 32; i++) r |= (c[i] ^ d[i]); return r != 0;
}

static void l2_x25519_raw(const uint8_t n[32], const uint8_t p[32], uint8_t out[32]) {
    uint8_t z[32]; memcpy(z, n, 32); z[0] &= 248; z[31] = (z[31] & 127) | 64;
    l2_gf x, x2={1}, z2={0}, x3, z3={1}, e;
    static const l2_gf C121665 = {0xdb41, 1};
    l2_gf_unpack(x, p);
    memcpy(x3, x, sizeof x);
    for (int i = 254; i >= 0; i--) {
        int r = (z[i >> 3] >> (i & 7)) & 1;
        l2_gf_sel(x2, x3, r); l2_gf_sel(z2, z3, r);
        l2_gf_add(e, x2, z2); l2_gf_sub(x2, x2, z2); l2_gf_add(z2, x3, z3); l2_gf_sub(z3, x3, z3);
        l2_gf da, cb, aa2, bb2, ee;
        l2_gf_mul(da, z3, e); l2_gf_mul(cb, z2, x2);
        l2_gf_add(x3, da, cb); l2_gf_mul(x3, x3, x3);
        l2_gf_sub(z3, da, cb); l2_gf_mul(z3, z3, z3); l2_gf_mul(z3, z3, x);
        l2_gf_mul(aa2, e, e); l2_gf_mul(bb2, x2, x2);
        l2_gf_mul(x2, aa2, bb2);
        l2_gf_sub(ee, aa2, bb2);
        l2_gf_mul(z2, ee, C121665); l2_gf_add(z2, z2, aa2); l2_gf_mul(z2, ee, z2);
        l2_gf_sel(x2, x3, r); l2_gf_sel(z2, z3, r);
    }
    l2_gf_inv(z2, z2); l2_gf_mul(x2, x2, z2); l2_gf_pack(out, x2);
}

LumenVal lumen_crypto_x25519_keypair(void) {
    uint8_t sk[32], pk[32], bp[32] = {9};
    if (!rt_csprng(sk, 32)) lumen_die("crypto.x25519_keypair: OS CSPRNG failed");
    sk[0] &= 248; sk[31] = (sk[31] & 127) | 64;
    l2_x25519_raw(sk, bp, pk);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("public"), l2_bytes_to_list(pk, 32));
    lumen_map_set(m, lumen_str_new("secret"), l2_bytes_to_list(sk, 32));
    return m;
}
LumenVal lumen_crypto_x25519_shared(LumenVal skv, LumenVal pkv) {
    size_t skl=0, pkl=0;
    uint8_t *sk = rt_extract_bytes(skv, &skl), *pk = rt_extract_bytes(pkv, &pkl);
    if (skl != 32 || pkl != 32) { rt_scratch_free(sk); free(pk); lumen_die("crypto.x25519_shared: keys must be 32 bytes"); }
    uint8_t sh[32]; l2_x25519_raw(sk, pk, sh);
    rt_scratch_free(sk); free(pk);
    return l2_bytes_to_list(sh, 32);
}

static const l2_gf L2_GF1 = {1};
static const l2_gf L2_D  = {0x78a3,0x1359,0x4dca,0x75eb,0xd8ab,0x4141,0x0a4d,0x0070,0xe898,0x7779,0x4079,0x8cc7,0xfe73,0x2b6f,0x6cee,0x5203};
static const l2_gf L2_D2 = {0xf159,0x26b2,0x9b94,0xebd6,0xb156,0x8283,0x149a,0x00e0,0xd130,0xeef3,0x80f2,0x198e,0xfce7,0x56df,0xd9dc,0x2406};
static const l2_gf L2_X  = {0xd51a,0x8f25,0x2d60,0xc956,0xa7b2,0x9525,0xc760,0x692c,0xdc5c,0xfdd6,0xe231,0xc0a4,0x53fe,0xcd6e,0x36d3,0x2169};
static const l2_gf L2_Y  = {0x6658,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666,0x6666};
static const l2_gf L2_I  = {0xa0b0,0x4a0e,0x1b27,0xc4ee,0xe478,0xad2f,0x1806,0x2f43,0xd7a7,0x3dfb,0x0099,0x2b4d,0xdf0b,0x4fc1,0x2480,0x2b83};

static void l2_ed_cswap(l2_gf p[4], l2_gf q[4], int b) { for (int i=0;i<4;i++) l2_gf_sel(p[i],q[i],b); }
static void l2_ed_add(l2_gf p[4], l2_gf q[4]) {
    l2_gf a,b,c,d,t,e,f,g,h;
    l2_gf_sub(a,p[1],p[0]); l2_gf_sub(t,q[1],q[0]); l2_gf_mul(a,a,t);
    l2_gf_add(b,p[0],p[1]); l2_gf_add(t,q[0],q[1]); l2_gf_mul(b,b,t);
    l2_gf_mul(c,p[3],q[3]); l2_gf_mul(c,c,L2_D2);
    l2_gf_mul(d,p[2],q[2]); l2_gf_add(d,d,d);
    l2_gf_sub(e,b,a); l2_gf_sub(f,d,c); l2_gf_add(g,d,c); l2_gf_add(h,b,a);
    l2_gf_mul(p[0],e,f); l2_gf_mul(p[1],h,g); l2_gf_mul(p[2],g,f); l2_gf_mul(p[3],e,h);
}
static void l2_ed_scalarmult(l2_gf p[4], l2_gf q[4], const uint8_t s[32]) {
    memset(p[0],0,sizeof(l2_gf)); memcpy(p[1],L2_GF1,sizeof(l2_gf));
    memcpy(p[2],L2_GF1,sizeof(l2_gf)); memset(p[3],0,sizeof(l2_gf));
    for (int i = 255; i >= 0; i--) {
        int b = (s[i >> 3] >> (i & 7)) & 1;
        l2_ed_cswap(p, q, b); l2_ed_add(q, p); l2_ed_add(p, p); l2_ed_cswap(p, q, b);
    }
}
static void l2_ed_scalarbase(l2_gf p[4], const uint8_t s[32]) {
    l2_gf q[4];
    memcpy(q[0],L2_X,sizeof(l2_gf)); memcpy(q[1],L2_Y,sizeof(l2_gf));
    memcpy(q[2],L2_GF1,sizeof(l2_gf)); l2_gf_mul(q[3],L2_X,L2_Y);
    l2_ed_scalarmult(p, q, s);
}
static void l2_ed_pack(uint8_t r[32], l2_gf p[4]) {
    l2_gf tx, ty, zi; l2_gf_inv(zi, p[2]); l2_gf_mul(tx, p[0], zi); l2_gf_mul(ty, p[1], zi);
    l2_gf_pack(r, ty); uint8_t xb[32]; l2_gf_pack(xb, tx);
    r[31] ^= (uint8_t)((xb[0] & 1) << 7);
}
static int l2_ed_unpackneg(l2_gf r[4], const uint8_t p[32]) {
    l2_gf t, chk, num, den, den2, den4, den7, base;
    memcpy(r[2], L2_GF1, sizeof(l2_gf)); l2_gf_unpack(r[1], p);
    l2_gf_mul(num, r[1], r[1]); l2_gf_mul(den, num, L2_D);
    l2_gf_sub(num, num, r[2]); l2_gf_add(den, r[2], den);
    l2_gf_mul(den2, den, den); l2_gf_mul(den4, den2, den2);
    l2_gf_mul(den7, den4, den2); l2_gf_mul(den7, den7, den);
    l2_gf_mul(base, num, den7); l2_gf_pow2523(t, base);
    l2_gf_mul(r[0], num, den2); l2_gf_mul(r[0], r[0], den); l2_gf_mul(r[0], r[0], t);
    l2_gf_mul(chk, r[0], r[0]); l2_gf_mul(chk, chk, den);
    if (l2_gf_neq(chk, num)) l2_gf_mul(r[0], r[0], L2_I);
    l2_gf_mul(chk, r[0], r[0]); l2_gf_mul(chk, chk, den);
    if (l2_gf_neq(chk, num)) return 0;
    uint8_t parity[32]; l2_gf_pack(parity, r[0]);
    if ((parity[0] & 1) == (p[31] >> 7)) { l2_gf z={0}; l2_gf_sub(r[0], z, r[0]); }
    l2_gf_mul(r[3], r[0], r[1]);
    return 1;
}
static void l2_ed_modl(uint8_t r[32], int64_t x[64]) {
    static const uint8_t L[32] = {0xed,0xd3,0xf5,0x5c,0x1a,0x63,0x12,0x58,0xd6,0x9c,0xf7,0xa2,0xde,0xf9,0xde,0x14,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0x10};
    for (int i = 63; i >= 32; i--) {
        int64_t carry = 0;
        for (int j = i - 32; j < i - 12; j++) {
            x[j] += carry - 16 * x[i] * (int64_t)L[j - (i - 32)];
            carry = (x[j] + 128) >> 8; x[j] -= carry * 256;
        }
        x[i - 12] += carry; x[i] = 0;
    }
    int64_t carry = 0;
    for (int j = 0; j < 32; j++) { x[j] += carry - (x[31] >> 4) * (int64_t)L[j]; carry = x[j] >> 8; x[j] &= 255; }
    for (int j = 0; j < 32; j++) x[j] -= carry * (int64_t)L[j];
    for (int i = 0; i < 32; i++) { x[i + 1] += x[i] >> 8; r[i] = (uint8_t)(x[i] & 255); }
}
static void l2_ed_reduce(uint8_t r[64]) {
    int64_t x[64]; for (int i = 0; i < 64; i++) x[i] = r[i];
    memset(r, 0, 64); l2_ed_modl(r, x);
}

LumenVal lumen_crypto_ed25519_keypair(void) {
    uint8_t seed[32], h[64], pk[32], sk[64];
    if (!rt_csprng(seed, 32)) lumen_die("crypto.ed25519_keypair: OS CSPRNG failed");
    l2_sha512_raw(seed, 32, h);
    h[0] &= 248; h[31] = (h[31] & 63) | 64;
    l2_gf p[4]; l2_ed_scalarbase(p, h); l2_ed_pack(pk, p);
    memcpy(sk, seed, 32); memcpy(sk + 32, pk, 32);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("public"), l2_bytes_to_list(pk, 32));
    lumen_map_set(m, lumen_str_new("secret"), l2_bytes_to_list(sk, 64));
    return m;
}

LumenVal lumen_crypto_ed25519_sign(LumenVal skv, LumenVal mv) {
    size_t skl=0, ml=0; uint8_t *sk=rt_extract_bytes(skv,&skl), *msg=rt_extract_bytes(mv,&ml);
    if (skl != 32 && skl != 64) { rt_scratch_free(sk); free(msg); lumen_die("crypto.ed25519_sign: secret key must be 32 or 64 bytes"); }
    uint8_t d[64], pk[32]; l2_sha512_raw(sk, 32, d);
    d[0] &= 248; d[31] = (d[31] & 63) | 64;
    if (skl == 64) memcpy(pk, sk + 32, 32);
    else { l2_gf bp[4]; l2_ed_scalarbase(bp, d); l2_ed_pack(pk, bp); }
    uint8_t *rbuf = (uint8_t *)malloc(32 + ml);
    memcpy(rbuf, d + 32, 32); if (ml) memcpy(rbuf + 32, msg, ml);
    uint8_t r[64]; l2_sha512_raw(rbuf, 32 + ml, r); free(rbuf); l2_ed_reduce(r);
    l2_gf p[4]; l2_ed_scalarbase(p, r); uint8_t sig[64]; l2_ed_pack(sig, p);
    uint8_t *hbuf = (uint8_t *)malloc(64 + ml);
    memcpy(hbuf, sig, 32); memcpy(hbuf + 32, pk, 32); if (ml) memcpy(hbuf + 64, msg, ml);
    uint8_t h[64]; l2_sha512_raw(hbuf, 64 + ml, h); free(hbuf); l2_ed_reduce(h);
    int64_t x[64] = {0};
    for (int i = 0; i < 32; i++) x[i] = r[i];
    for (int i = 0; i < 32; i++) for (int j = 0; j < 32; j++) x[i + j] += (int64_t)h[i] * (int64_t)d[j];
    l2_ed_modl(sig + 32, x);
    rt_scratch_free(sk); free(msg);
    return l2_bytes_to_list(sig, 64);
}

LumenVal lumen_crypto_ed25519_verify(LumenVal pkv, LumenVal mv, LumenVal sigv) {
    size_t pkl=0, ml=0, sigl=0;
    uint8_t *pk=rt_extract_bytes(pkv,&pkl), *msg=rt_extract_bytes(mv,&ml), *sig=rt_extract_bytes(sigv,&sigl);
    if (pkl != 32 || sigl != 64) { rt_scratch_free(pk); free(msg); free(sig); return lumen_false(); }
    l2_gf p[4], q[4];
    if (!l2_ed_unpackneg(q, pk)) { rt_scratch_free(pk); free(msg); free(sig); return lumen_false(); }
    uint8_t *hbuf = (uint8_t *)malloc(64 + ml);
    memcpy(hbuf, sig, 32); memcpy(hbuf + 32, pk, 32); if (ml) memcpy(hbuf + 64, msg, ml);
    uint8_t h[64]; l2_sha512_raw(hbuf, 64 + ml, h); free(hbuf); l2_ed_reduce(h);
    l2_ed_scalarmult(p, q, h);
    l2_ed_scalarbase(q, sig + 32); l2_ed_add(p, q);
    uint8_t t[32]; l2_ed_pack(t, p);
    uint8_t diff = 0; for (int i = 0; i < 32; i++) diff |= (uint8_t)(t[i] ^ sig[i]);
    rt_scratch_free(pk); free(msg); free(sig);
    return lumen_bool(diff == 0);
}

LumenVal lumen_crypto_zeroize(LumenVal xv) {
    if (lumen_is_ptr(xv)) {
        LumenObj *o = (LumenObj *)unbox_ptr(xv);
        if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            for (size_t i = 0; i < l->len; i++) l->items[i] = lumen_from_int(0);
        } else if (o->kind == OBJ_CBUF) {
            LumenCBuf *cb = (LumenCBuf *)o;
            volatile uint8_t *vp = (volatile uint8_t *)cb->data;
            for (size_t i = 0; i < cb->len; i++) vp[i] = 0;
        }
    }
    return lumen_nil();
}

/* ---- datetime.* --------------------------------------------------------- */

static void l2_civil_from_days(int64_t z, int64_t *yr, int *mo, int *da) {
    z += 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    uint64_t doe = (uint64_t)(z - era * 146097);
    uint64_t yoe = (doe - doe/1460 + doe/36524 - doe/146096) / 365;
    int64_t y = (int64_t)yoe + era * 400;
    uint64_t doy = doe - (365*yoe + yoe/4 - yoe/100);
    uint64_t mp = (5*doy + 2) / 153;
    int d = (int)(doy - (153*mp + 2)/5 + 1);
    int m = (int)(mp < 10 ? mp + 3 : mp - 9);
    *yr = y + (m <= 2); *mo = m; *da = d;
}
static int64_t l2_days_from_civil(int64_t y, int m, int d) {
    y -= (m <= 2);
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    uint64_t yoe = (uint64_t)(y - era * 400);
    uint64_t doy = (uint64_t)((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1);
    uint64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + (int64_t)doe - 719468;
}
static void l2_split_unix(int64_t secs, int64_t *yr, int *mo, int *da, int *hr, int *mi, int *sc, int *wd) {
    int64_t days = secs >= 0 ? (secs / 86400) : ((secs - 86399) / 86400);
    int64_t rem = secs - days * 86400;
    *hr = (int)(rem / 3600); *mi = (int)((rem % 3600) / 60); *sc = (int)(rem % 60);
    int w = (int)((days + 4) % 7); if (w < 0) w += 7; *wd = w;
    l2_civil_from_days(days, yr, mo, da);
}

LumenVal lumen_datetime_now_ms(void) { return lumen_time_now(); }
LumenVal lumen_datetime_now_utc(void) { return lumen_from_int(lumen_to_int(lumen_time_now()) / 1000); }
LumenVal lumen_datetime_monotonic_ns(void) {
#ifdef _WIN32
    static LARGE_INTEGER freq = {{0}}, t0 = {{0}};
    if (freq.QuadPart == 0) { QueryPerformanceFrequency(&freq); QueryPerformanceCounter(&t0); }
    LARGE_INTEGER now; QueryPerformanceCounter(&now);
    int64_t dt = now.QuadPart - t0.QuadPart;
    int64_t secs = dt / freq.QuadPart, rem = dt % freq.QuadPart;
    return lumen_from_int(secs * INT64_C(1000000000) + (rem * INT64_C(1000000000)) / freq.QuadPart);
#else
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return lumen_from_int((int64_t)ts.tv_sec * INT64_C(1000000000) + (int64_t)ts.tv_nsec);
#endif
}
LumenVal lumen_datetime_format(LumenVal sv, LumenVal fv) {
    int64_t secs = lumen_to_int(sv);
    size_t fn = 0; const char *fmt = rt_str_ptr(fv, &fn);
    int64_t yr=0; int mo=0, da=0, hr=0, mi=0, sc=0, wd=0;
    l2_split_unix(secs, &yr, &mo, &da, &hr, &mi, &sc, &wd);
    if (fn == 0 || (fn == 3 && memcmp(fmt, "iso", 3) == 0)) {
        char buf[40]; snprintf(buf, sizeof buf, "%04lld-%02d-%02dT%02d:%02d:%02dZ", (long long)yr, mo, da, hr, mi, sc);
        return lumen_str_new(buf);
    }
    JBuf out; jb_init(&out);
    for (size_t i = 0; i < fn; i++) {
        if (fmt[i] == '%' && i + 1 < fn) {
            char c = fmt[++i]; char tmp[16];
            if (c == 'Y') { snprintf(tmp, sizeof tmp, "%04lld", (long long)yr); jb_puts(&out, tmp); }
            else if (c == 'm') { snprintf(tmp, sizeof tmp, "%02d", mo); jb_puts(&out, tmp); }
            else if (c == 'd') { snprintf(tmp, sizeof tmp, "%02d", da); jb_puts(&out, tmp); }
            else if (c == 'H') { snprintf(tmp, sizeof tmp, "%02d", hr); jb_puts(&out, tmp); }
            else if (c == 'M') { snprintf(tmp, sizeof tmp, "%02d", mi); jb_puts(&out, tmp); }
            else if (c == 'S') { snprintf(tmp, sizeof tmp, "%02d", sc); jb_puts(&out, tmp); }
            else if (c == '%') jb_putc(&out, '%');
            else { jb_putc(&out, '%'); jb_putc(&out, c); }
        } else {
            jb_putc(&out, fmt[i]);
        }
    }
    LumenVal res = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p); return res;
}
static int l2_p2(const char *s) { return (s[0] - '0') * 10 + (s[1] - '0'); }
static int l2_is2d(const char *s) { return l2_is_digit(s[0]) && l2_is_digit(s[1]); }
LumenVal lumen_datetime_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n); l2_trim(&s, &n);
    if (n < 10 || s[4] != '-' || s[7] != '-' || !l2_is2d(s) || !l2_is2d(s+2) || !l2_is2d(s+5) || !l2_is2d(s+8)) return lumen_nil();
    int64_t y = l2_p2(s) * 100 + l2_p2(s+2); int mo = l2_p2(s+5), da = l2_p2(s+8);
    int hr = 0, mi = 0, sc = 0; int64_t off_s = 0;
    if (n >= 19 && (s[10] == 'T' || s[10] == ' ')) {
        if (l2_is2d(s+11)) hr = l2_p2(s+11);
        if (l2_is2d(s+14)) mi = l2_p2(s+14);
        if (l2_is2d(s+17)) sc = l2_p2(s+17);
        const char *tz = s + 19; size_t tzn = n - 19;
        if (tzn >= 6 && (tz[0] == '+' || tz[0] == '-')) {
            int64_t sign = (tz[0] == '-') ? -1 : 1;
            int oh = l2_is2d(tz+1) ? l2_p2(tz+1) : 0, om = l2_is2d(tz+4) ? l2_p2(tz+4) : 0;
            off_s = sign * (oh * 3600 + om * 60);
        }
    }
    return lumen_from_int(l2_days_from_civil(y, mo, da) * 86400 + hr * 3600 + mi * 60 + sc - off_s);
}
LumenVal lumen_datetime_parts(LumenVal sv) {
    int64_t yr=0; int mo=0, da=0, hr=0, mi=0, sc=0, wd=0;
    l2_split_unix(lumen_to_int(sv), &yr, &mo, &da, &hr, &mi, &sc, &wd);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("year"), lumen_from_int(yr));
    lumen_map_set(m, lumen_str_new("month"), lumen_from_int(mo));
    lumen_map_set(m, lumen_str_new("day"), lumen_from_int(da));
    lumen_map_set(m, lumen_str_new("hour"), lumen_from_int(hr));
    lumen_map_set(m, lumen_str_new("minute"), lumen_from_int(mi));
    lumen_map_set(m, lumen_str_new("second"), lumen_from_int(sc));
    lumen_map_set(m, lumen_str_new("weekday"), lumen_from_int(wd));
    return m;
}
LumenVal lumen_datetime_from_parts(LumenVal yv, LumenVal mov, LumenVal dav, LumenVal hv, LumenVal miv, LumenVal sv) {
    int64_t y = lumen_to_int(yv), mo = lumen_to_int(mov), da = lumen_to_int(dav);
    if (mo < 1) mo = 1; if (mo > 12) mo = 12;
    if (da < 1) da = 1; if (da > 31) da = 31;
    return lumen_from_int(l2_days_from_civil(y, (int)mo, (int)da) * 86400 + lumen_to_int(hv)*3600 + lumen_to_int(miv)*60 + lumen_to_int(sv));
}
LumenVal lumen_datetime_tz_offset(void) {
#ifdef _WIN32
    long tz = 0; _get_timezone(&tz); return lumen_from_int(-(int64_t)tz);
#else
    time_t now = time(NULL);
    struct tm lt;
    if (!localtime_r(&now, &lt)) return lumen_from_int(0);
    return lumen_from_int((int64_t)lt.tm_gmtoff);
#endif
}

/* ---- math.* extras, log.*, cli.parse, uuid.* ---------------------------- */

LumenVal lumen_math_erf(LumenVal xv) { return lumen_from_double(erf(as_num(xv))); }
LumenVal lumen_math_erfc(LumenVal xv) { return lumen_from_double(erfc(as_num(xv))); }
LumenVal lumen_math_tgamma(LumenVal xv) { return lumen_from_double(tgamma(as_num(xv))); }
LumenVal lumen_math_lgamma(LumenVal xv) { return lumen_from_double(lgamma(as_num(xv))); }
LumenVal lumen_math_complex(LumenVal rv, LumenVal iv) {
    LumenVal l = lumen_list_new(2);
    lumen_list_push(l, lumen_from_double(as_num(rv)));
    lumen_list_push(l, lumen_from_double(as_num(iv)));
    return l;
}
static void l2_c_pair(LumenVal v, double *re, double *im) {
    if (!lumen_is_ptr(v) || obj_kind(v) != OBJ_LIST) lumen_die("math.complex: expected [re, im]");
    LumenList *l = (LumenList *)unbox_ptr(v);
    if (l->len < 2) lumen_die("math.complex: expected [re, im]");
    *re = as_num(l->items[0]); *im = as_num(l->items[1]);
}
LumenVal lumen_math_c_add(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar+br), lumen_from_double(ai+bi)); }
LumenVal lumen_math_c_sub(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar-br), lumen_from_double(ai-bi)); }
LumenVal lumen_math_c_mul(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar*br - ai*bi), lumen_from_double(ar*bi + ai*br)); }
LumenVal lumen_math_c_div(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); double d = br*br + bi*bi; return lumen_math_complex(lumen_from_double((ar*br+ai*bi)/d), lumen_from_double((ai*br-ar*bi)/d)); }
LumenVal lumen_math_c_abs(LumenVal a) { double ar,ai; l2_c_pair(a,&ar,&ai); return lumen_from_double(hypot(ar, ai)); }
static int l2_cmp_dbl(const void *pa, const void *pb) {
    double a = *(const double *)pa, b = *(const double *)pb;
    return (a < b) ? -1 : ((a > b) ? 1 : 0);
}
static LumenVal l2_stats(LumenVal lv, int op) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("math: expected list of numbers");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    if (l->len == 0) return lumen_from_double(0.0);
    double *xs = (double *)malloc(l->len * sizeof(double));
    double sum = 0.0;
    for (size_t i = 0; i < l->len; i++) { xs[i] = as_num(l->items[i]); sum += xs[i]; }
    double res = 0.0;
    if (op == 1) {
        qsort(xs, l->len, sizeof(double), l2_cmp_dbl);
        size_t m = l->len / 2;
        res = (l->len % 2 == 1) ? xs[m] : 0.5 * (xs[m - 1] + xs[m]);
    } else {
        double mean = sum / (double)l->len;
        if (op == 0) res = mean;
        else {
            double var = 0.0;
            for (size_t i = 0; i < l->len; i++) { double d = xs[i] - mean; var += d * d; }
            var /= (double)l->len;
            res = (op == 2) ? var : sqrt(var);
        }
    }
    free(xs);
    return lumen_from_double(res);
}
LumenVal lumen_math_mean(LumenVal lv) { return l2_stats(lv, 0); }
LumenVal lumen_math_median(LumenVal lv) { return l2_stats(lv, 1); }
LumenVal lumen_math_variance(LumenVal lv) { return l2_stats(lv, 2); }
LumenVal lumen_math_stdev(LumenVal lv) { return l2_stats(lv, 3); }

static volatile int64_t l2_log_level = 1;
LumenVal lumen_log_set_level(LumenVal lv) { l2_log_level = lumen_to_int(lv); return lumen_nil(); }
static LumenVal l2_log_emit(int64_t lvl, const char *tag, LumenVal mv) {
    if (lvl >= l2_log_level) {
        size_t n = 0; const char *s = rt_str_ptr(mv, &n);
        fprintf(stderr, "[%s] %.*s\n", tag, (int)n, s);
    }
    return lumen_nil();
}
LumenVal lumen_log_debug(LumenVal mv) { return l2_log_emit(0, "DEBUG", mv); }
LumenVal lumen_log_info(LumenVal mv) { return l2_log_emit(1, "INFO", mv); }
LumenVal lumen_log_warn(LumenVal mv) { return l2_log_emit(2, "WARN", mv); }
LumenVal lumen_log_error(LumenVal mv) { return l2_log_emit(3, "ERROR", mv); }

LumenVal lumen_cli_parse(LumenVal av, LumenVal sv) {
    if (!lumen_is_ptr(av) || obj_kind(av) != OBJ_LIST) lumen_die("cli.parse: arg 1 must be list<str>");
    LumenList *al = (LumenList *)unbox_ptr(av);
    LumenVal flag_names = lumen_list_new(0);
    LumenVal opts = lumen_map_new();
    if (lumen_is_ptr(sv) && obj_kind(sv) == OBJ_MAP) {
        LumenVal fv = lumen_map_get(sv, lumen_str_new("flags"));
        if (lumen_is_ptr(fv) && obj_kind(fv) == OBJ_LIST) {
            LumenList *fl = (LumenList *)unbox_ptr(fv);
            for (size_t i = 0; i < fl->len; i++) lumen_list_push(flag_names, lumen_to_str(fl->items[i]));
        }
        LumenVal dv = lumen_map_get(sv, lumen_str_new("defaults"));
        if (lumen_is_ptr(dv) && obj_kind(dv) == OBJ_MAP) {
            LumenMap *dm = (LumenMap *)unbox_ptr(dv);
            size_t cursor = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(dm, &cursor))) lumen_map_set(opts, e->key, e->val);
        }
    } else if (lumen_is_ptr(sv) && obj_kind(sv) == OBJ_LIST) {
        LumenList *fl = (LumenList *)unbox_ptr(sv);
        for (size_t i = 0; i < fl->len; i++) lumen_list_push(flag_names, lumen_to_str(fl->items[i]));
    }
    LumenVal flags = lumen_map_new();
    LumenList *fnl = (LumenList *)unbox_ptr(flag_names);
    for (size_t i = 0; i < fnl->len; i++) lumen_map_set(flags, fnl->items[i], lumen_false());
    LumenVal pos = lumen_list_new(0);
    int stop = 0;
    for (size_t i = 0; i < al->len; i++) {
        LumenVal csv = lumen_to_str(al->items[i]);
        size_t cl = 0; const char *cur = rt_str_ptr(csv, &cl);
        if (!stop && cl == 2 && cur[0] == '-' && cur[1] == '-') { stop = 1; continue; }
        if (!stop && cl > 2 && cur[0] == '-' && cur[1] == '-') {
            const char *body = cur + 2; size_t bl = cl - 2;
            const char *eq = (const char *)memchr(body, '=', bl);
            if (eq) {
                lumen_map_set(opts, lumen_str_new_len(body, (size_t)(eq - body)), lumen_str_new_len(eq + 1, bl - (size_t)(eq + 1 - body)));
            } else {
                int is_flag = 0;
                for (size_t k = 0; k < fnl->len; k++) {
                    size_t fkl = 0; const char *fk = rt_str_ptr(fnl->items[k], &fkl);
                    if (fkl == bl && memcmp(fk, body, bl) == 0) { is_flag = 1; break; }
                }
                if (is_flag) lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
                else if (i + 1 < al->len) lumen_map_set(opts, lumen_str_new_len(body, bl), lumen_to_str(al->items[++i]));
                else lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
            }
        } else if (!stop && cl > 1 && cur[0] == '-') {
            const char *body = cur + 1; size_t bl = cl - 1;
            int is_flag = 0;
            for (size_t k = 0; k < fnl->len; k++) {
                size_t fkl = 0; const char *fk = rt_str_ptr(fnl->items[k], &fkl);
                if (fkl == bl && memcmp(fk, body, bl) == 0) { is_flag = 1; break; }
            }
            int nxt_dash = (i + 1 >= al->len);
            if (!nxt_dash) {
                LumenVal nsv = lumen_to_str(al->items[i + 1]); size_t nl = 0; const char *np = rt_str_ptr(nsv, &nl);
                nxt_dash = (nl > 0 && np[0] == '-');
            }
            if (is_flag || nxt_dash) lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
            else lumen_map_set(opts, lumen_str_new_len(body, bl), lumen_to_str(al->items[++i]));
        } else {
            lumen_list_push(pos, csv);
        }
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("flags"), flags);
    lumen_map_set(m, lumen_str_new("options"), opts);
    lumen_map_set(m, lumen_str_new("positionals"), pos);
    return m;
}
LumenVal lumen_cli_args(void) { return lumen_os_args(); }

static LumenVal l2_format_uuid(const uint8_t b[16]) {
    static const char HEX[] = "0123456789abcdef";
    char s[37]; int j = 0;
    for (int i = 0; i < 16; i++) {
        if (i == 4 || i == 6 || i == 8 || i == 10) s[j++] = '-';
        s[j++] = HEX[b[i] >> 4]; s[j++] = HEX[b[i] & 0xf];
    }
    s[36] = 0;
    return lumen_str_new_len(s, 36);
}
LumenVal lumen_uuid_v4(void) {
    uint8_t b[16]; if (!rt_csprng(b, 16)) lumen_die("uuid.v4: OS CSPRNG failed");
    b[6] = (b[6] & 0x0fU) | 0x40U; b[8] = (b[8] & 0x3fU) | 0x80U;
    return l2_format_uuid(b);
}
LumenVal lumen_uuid_v7(void) {
    uint8_t b[16]; if (!rt_csprng(b, 16)) lumen_die("uuid.v7: OS CSPRNG failed");
    uint64_t ms = (uint64_t)lumen_to_int(lumen_time_now());
    b[0]=(uint8_t)(ms>>40); b[1]=(uint8_t)(ms>>32); b[2]=(uint8_t)(ms>>24);
    b[3]=(uint8_t)(ms>>16); b[4]=(uint8_t)(ms>>8);  b[5]=(uint8_t)ms;
    b[6] = (b[6] & 0x0fU) | 0x70U; b[8] = (b[8] & 0x3fU) | 0x80U;
    return l2_format_uuid(b);
}
LumenVal lumen_uuid_is_valid(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    if (n != 36) return lumen_false();
    for (size_t i = 0; i < 36; i++) {
        if (i == 8 || i == 13 || i == 18 || i == 23) { if (s[i] != '-') return lumen_false(); }
        else if (!l2_is_xdigit(s[i])) return lumen_false();
    }
    return lumen_true();
}

/* ========================================================================= */
/* Wave L.2b: net extras, url.*, http.*, ws.*, sqlite.*                      */
/* ========================================================================= */

static void l2b_sha1_raw(const uint8_t *d, size_t len, uint8_t out[20]) {
    size_t rem = (len + 9) % 64;
    size_t plen = len + 9 + (rem ? (64 - rem) : 0);
    uint8_t *m = (uint8_t *)calloc(plen, 1);
    if (len) memcpy(m, d, len);
    m[len] = 0x80;
    l2_w64be(m + plen - 8, (uint64_t)len * 8ULL);
    uint32_t h[5] = {0x67452301U, 0xEFCDAB89U, 0x98BADCFEU, 0x10325476U, 0xC3D2E1F0U};
    for (size_t off = 0; off < plen; off += 64) {
        uint32_t w[80];
        for (int i = 0; i < 16; i++) w[i] = l2_r32be(m + off + i * 4);
        for (int i = 16; i < 80; i++) w[i] = l2_rotl32(w[i-3] ^ w[i-8] ^ w[i-14] ^ w[i-16], 1);
        uint32_t a=h[0], b=h[1], c=h[2], d0=h[3], e=h[4];
        for (int i = 0; i < 80; i++) {
            uint32_t f, k;
            if (i < 20) { f = (b & c) | ((~b) & d0); k = 0x5A827999U; }
            else if (i < 40) { f = b ^ c ^ d0; k = 0x6ED9EBA1U; }
            else if (i < 60) { f = (b & c) | (b & d0) | (c & d0); k = 0x8F1BBCDCU; }
            else { f = b ^ c ^ d0; k = 0xCA62C1D6U; }
            uint32_t tmp = l2_rotl32(a, 5) + f + e + k + w[i];
            e = d0; d0 = c; c = l2_rotl32(b, 30); b = a; a = tmp;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d0; h[4]+=e;
    }
    free(m);
    for (int i = 0; i < 5; i++) l2_w32be(out + i * 4, h[i]);
}

static LumenVal l2b_b64_encode_str(const uint8_t *d, size_t n) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    char *out = (char *)malloc(((n + 2) / 3) * 4 + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        uint32_t a = d[i], b = (i + 1 < n) ? d[i+1] : 0, c = (i + 2 < n) ? d[i+2] : 0;
        uint32_t v = (a << 16) | (b << 8) | c;
        out[j++] = TBL[(v >> 18) & 63];
        out[j++] = TBL[(v >> 12) & 63];
        out[j++] = (i + 1 < n) ? TBL[(v >> 6) & 63] : '=';
        out[j++] = (i + 2 < n) ? TBL[v & 63] : '=';
    }
    out[j] = 0;
    LumenVal res = lumen_str_new_len(out, j);
    free(out); return res;
}

static int l2b_ci_eq(const char *a, size_t al, const char *b) {
    size_t bl = strlen(b);
    if (al != bl) return 0;
    for (size_t i = 0; i < al; i++) {
        char ca = (a[i] >= 'A' && a[i] <= 'Z') ? (char)(a[i] + 32) : a[i];
        char cb = (b[i] >= 'A' && b[i] <= 'Z') ? (char)(b[i] + 32) : b[i];
        if (ca != cb) return 0;
    }
    return 1;
}

static void l2b_fmt_ipv6(const uint8_t a[16], char out[64]) {
    uint16_t w[8];
    for (int i = 0; i < 8; i++) w[i] = ((uint16_t)a[2*i] << 8) | a[2*i + 1];
    int best_s = -1, best_l = 0, cur_s = -1, cur_l = 0;
    for (int i = 0; i < 8; i++) {
        if (w[i] == 0) { if (cur_s < 0) cur_s = i; cur_l++; if (cur_l > best_l && cur_l >= 2) { best_s = cur_s; best_l = cur_l; } }
        else { cur_s = -1; cur_l = 0; }
    }
    int p = 0;
    for (int i = 0; i < 8; ) {
        if (i == best_s) {
            out[p++] = ':'; out[p++] = ':';
            i += best_l;
            continue;
        }
        if (i > 0 && i != best_s + best_l) out[p++] = ':';
        p += snprintf(out + p, 64 - (size_t)p, "%x", w[i]);
        i++;
    }
    out[p] = 0;
}

#ifdef _WIN32
typedef struct { unsigned short sun_family; char sun_path[108]; } L2SockAddrUn;
#endif

static int l2b_addr6(const char *host, int port, struct sockaddr_in6 *sa) {
    net_start();
    memset(sa, 0, sizeof *sa);
    sa->sin6_family = AF_INET6;
    sa->sin6_port = htons((unsigned short)port);
    if (!host || !host[0]) return 1;
    size_t hl = strlen(host);
    char clean[256];
    if (hl >= 2 && host[0] == '[' && host[hl - 1] == ']' && hl - 2 < sizeof clean) {
        memcpy(clean, host + 1, hl - 2); clean[hl - 2] = 0;
    } else {
        snprintf(clean, sizeof clean, "%s", host);
    }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET6;
    if (getaddrinfo(clean, NULL, &hints, &res) != 0 || !res) return 0;
    if (res->ai_addrlen >= sizeof *sa && res->ai_addr) {
        memcpy(sa, res->ai_addr, sizeof *sa);
        sa->sin6_port = htons((unsigned short)port);
    }
    freeaddrinfo(res);
    return 1;
}

static int l2b_send_all(LumenSock s, const uint8_t *d, size_t n) {
    size_t off = 0;
    while (off < n) {
        int chunk = (n - off) > 65536 ? 65536 : (int)(n - off);
        int w = (int)send(s, (const char *)(d + off), (size_t)chunk, LUMEN_SEND_FLAGS);
        if (w <= 0) {
#ifndef _WIN32
            if (w < 0 && errno == EINTR) continue;
#endif
            return 0;
        }
        off += (size_t)w;
    }
    return 1;
}

static int l2b_recv_exact(LumenSock s, uint8_t *out, size_t need) {
    size_t got = 0;
    while (got < need) {
        int chunk = (need - got) > 65536 ? 65536 : (int)(need - got);
        int r = (int)recv(s, (char *)(out + got), (size_t)chunk, 0);
        if (r <= 0) {
#ifndef _WIN32
            if (r < 0 && errno == EINTR) continue;
#endif
            return 0;
        }
        got += (size_t)r;
    }
    return 1;
}

static LumenSock l2b_tcp_connect_any(const char *host, uint16_t port) {
    net_start();
    char pbuf[16]; snprintf(pbuf, sizeof pbuf, "%u", (unsigned)port);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM; hints.ai_protocol = IPPROTO_TCP;
    if (getaddrinfo(host, pbuf, &hints, &res) != 0 || !res) return LUMEN_BAD_SOCK;
    LumenSock ok = LUMEN_BAD_SOCK;
    for (struct addrinfo *cur = res; cur; cur = cur->ai_next) {
        LumenSock s = socket(cur->ai_family, cur->ai_socktype, cur->ai_protocol);
        if (s != LUMEN_BAD_SOCK) {
            if (connect(s, cur->ai_addr, (socklen_t)cur->ai_addrlen) == 0) { ok = s; break; }
            lumen_sock_close(s);
        }
    }
    freeaddrinfo(res);
    return ok;
}

LumenVal lumen_net_tcp_listen6(LumenVal hv, LumenVal pv) {
    struct sockaddr_in6 sa;
    if (!l2b_addr6(lumen_cstr(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int one = 1; setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one);
    if (bind(s, (struct sockaddr *)&sa, sizeof sa) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_tcp_connect6(LumenVal hv, LumenVal pv) {
    struct sockaddr_in6 sa;
    if (!l2b_addr6(lumen_cstr(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    if (connect(s, (struct sockaddr *)&sa, sizeof sa) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_udp_bind6(LumenVal hv, LumenVal pv) {
    const char *h = lumen_cstr(hv); int p = (int)lumen_to_int(pv);
    struct sockaddr_in6 sa;
    if (!l2b_addr6(h, p, &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    if ((h[0] || p != 0) && bind(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_dns_lookup(LumenVal hv) {
    net_start();
    LumenVal lst = lumen_list_new(0);
    const char *host = lumen_cstr(hv);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || !res) return lst;
    for (struct addrinfo *cur = res; cur; cur = cur->ai_next) {
        char buf[64] = {0};
        if (cur->ai_family == AF_INET && cur->ai_addr && cur->ai_addrlen >= sizeof(struct sockaddr_in)) {
            const uint8_t *b = (const uint8_t *)&((struct sockaddr_in *)cur->ai_addr)->sin_addr;
            snprintf(buf, sizeof buf, "%u.%u.%u.%u", b[0], b[1], b[2], b[3]);
        } else if (cur->ai_family == AF_INET6 && cur->ai_addr && cur->ai_addrlen >= sizeof(struct sockaddr_in6)) {
            const uint8_t *b = (const uint8_t *)&((struct sockaddr_in6 *)cur->ai_addr)->sin6_addr;
            l2b_fmt_ipv6(b, buf);
        } else continue;
        int dup = 0;
        LumenList *xl = (LumenList *)unbox_ptr(lst);
        for (size_t i = 0; i < xl->len; i++) {
            if (strcmp(lumen_cstr(xl->items[i]), buf) == 0) { dup = 1; break; }
        }
        if (!dup) lumen_list_push(lst, lumen_str_new(buf));
    }
    freeaddrinfo(res);
    return lst;
}
LumenVal lumen_net_unix_listen(LumenVal pv) {
    net_start();
    size_t pn = 0; const char *path = rt_str_ptr(pv, &pn);
    if (pn == 0 || pn >= 107) return lumen_from_int(-1);
#ifdef _WIN32
    lumen_win_unlink(path);
    L2SockAddrUn sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = 1; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(1, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int alen = (int)(2 + pn + 1);
    if (bind(s, (const struct sockaddr *)&sa, alen) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
#else
    unlink(path);
    struct sockaddr_un sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = AF_UNIX; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + pn + 1);
    if (bind(s, (struct sockaddr *)&sa, alen) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
#endif
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_unix_connect(LumenVal pv) {
    net_start();
    size_t pn = 0; const char *path = rt_str_ptr(pv, &pn);
    if (pn == 0 || pn >= 107) return lumen_from_int(-1);
#ifdef _WIN32
    L2SockAddrUn sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = 1; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(1, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int alen = (int)(2 + pn + 1);
    if (connect(s, (const struct sockaddr *)&sa, alen) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
#else
    struct sockaddr_un sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = AF_UNIX; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + pn + 1);
    if (connect(s, (struct sockaddr *)&sa, alen) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
#endif
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_poll_many(LumenVal fv, LumenVal tv) {
    LumenVal out = lumen_list_new(0);
    if (!lumen_is_ptr(fv) || obj_kind(fv) != OBJ_LIST) return out;
    LumenList *fl = (LumenList *)unbox_ptr(fv);
    if (fl->len == 0) return out;
    int64_t ms = lumen_to_int(tv);
#ifdef _WIN32
    /* WSAPoll, not select: an fd_set holds 64 sockets, and a server with more
       clients would never see the rest become readable. */
    WSAPOLLFD *pfds = (WSAPOLLFD *)calloc(fl->len, sizeof(WSAPOLLFD));
    if (!pfds) return out;
    for (size_t i = 0; i < fl->len; i++) {
        pfds[i].fd = (SOCKET)lumen_to_int(fl->items[i]);
        pfds[i].events = POLLRDNORM;
    }
    int r = WSAPoll(pfds, (ULONG)fl->len, ms < 0 ? -1 : (ms > INT_MAX ? INT_MAX : (int)ms));
    if (r > 0) {
        for (size_t i = 0; i < fl->len; i++) {
            if (pfds[i].revents & (POLLRDNORM | POLLHUP | POLLERR)) {
                lumen_list_push(out, lumen_from_int((int64_t)pfds[i].fd));
            }
        }
    }
    free(pfds);
#else
    struct pollfd *pfds = (struct pollfd *)calloc(fl->len, sizeof(struct pollfd));
    if (!pfds) return out;
    for (size_t i = 0; i < fl->len; i++) {
        pfds[i].fd = (int)lumen_to_int(fl->items[i]);
        pfds[i].events = POLLIN;
    }
    int r = poll(pfds, (nfds_t)fl->len, ms < 0 ? -1 : (ms > INT_MAX ? INT_MAX : (int)ms));
    if (r > 0) {
        for (size_t i = 0; i < fl->len; i++) {
            if (pfds[i].revents & (POLLIN | POLLHUP | POLLERR)) {
                lumen_list_push(out, lumen_from_int((int64_t)pfds[i].fd));
            }
        }
    }
    free(pfds);
#endif
    return out;
}

#ifdef _WIN32

/* Minimal Schannel TLS client over runtime-loaded secur32.dll */
typedef struct { uintptr_t dwLower, dwUpper; } L2SecHandle;
typedef struct { DWORD LowPart; LONG HighPart; } L2TimeStamp;
typedef struct { uint32_t cbBuffer; uint32_t BufferType; void *pvBuffer; } L2SecBuffer;
typedef struct { uint32_t ulVersion; uint32_t cBuffers; L2SecBuffer *pBuffers; } L2SecBufferDesc;
typedef struct {
    uint32_t dwVersion, cCreds; const void *paCred; void *hRootStore;
    uint32_t cMappers; const void *aphMappers; uint32_t cSupportedAlgs;
    const uint32_t *palgSupportedAlgs; uint32_t grbitEnabledProtocols,
    dwMinimumCipherStrength, dwMaximumCipherStrength, dwSessionLifespan,
    dwFlags, dwCredFormat;
} L2SchannelCred;
typedef struct { uint32_t cbHeader, cbTrailer, cbMaximumMessage, cBuffers, cbBlockSize; } L2StreamSizes;
typedef int32_t (WINAPI *L2_AcqCredA)(const char*,const char*,uint32_t,const void*,const void*,const void*,const void*,L2SecHandle*,L2TimeStamp*);
typedef int32_t (WINAPI *L2_InitSecA)(const L2SecHandle*,const L2SecHandle*,const char*,uint32_t,uint32_t,uint32_t,L2SecBufferDesc*,uint32_t,L2SecHandle*,L2SecBufferDesc*,uint32_t*,L2TimeStamp*);
typedef int32_t (WINAPI *L2_QryAttrA)(const L2SecHandle*,uint32_t,void*);
typedef int32_t (WINAPI *L2_Encrypt)(const L2SecHandle*,uint32_t,L2SecBufferDesc*,uint32_t);
typedef int32_t (WINAPI *L2_Decrypt)(const L2SecHandle*,L2SecBufferDesc*,uint32_t,uint32_t*);
typedef int32_t (WINAPI *L2_FreeH)(L2SecHandle*);
typedef int32_t (WINAPI *L2_FreeB)(void*);
typedef struct {
    int loaded; L2_AcqCredA acq; L2_InitSecA init; L2_QryAttrA qry;
    L2_Encrypt enc; L2_Decrypt dec; L2_FreeH del_ctx; L2_FreeH free_cred; L2_FreeB free_buf;
} L2SecApi;
static L2SecApi l2b_sec = {0};
static int l2b_load_sec(void) {
    if (l2b_sec.loaded) return l2b_sec.acq != NULL;
    l2b_sec.loaded = 1;
    HMODULE m = LoadLibraryA("secur32.dll");
    if (!m) return 0;
    l2b_sec.acq = (L2_AcqCredA)(void *)GetProcAddress(m, "AcquireCredentialsHandleA");
    l2b_sec.init = (L2_InitSecA)(void *)GetProcAddress(m, "InitializeSecurityContextA");
    l2b_sec.qry = (L2_QryAttrA)(void *)GetProcAddress(m, "QueryContextAttributesA");
    l2b_sec.enc = (L2_Encrypt)(void *)GetProcAddress(m, "EncryptMessage");
    l2b_sec.dec = (L2_Decrypt)(void *)GetProcAddress(m, "DecryptMessage");
    l2b_sec.del_ctx = (L2_FreeH)(void *)GetProcAddress(m, "DeleteSecurityContext");
    l2b_sec.free_cred = (L2_FreeH)(void *)GetProcAddress(m, "FreeCredentialsHandle");
    l2b_sec.free_buf = (L2_FreeB)(void *)GetProcAddress(m, "FreeContextBuffer");
    if (!l2b_sec.acq || !l2b_sec.init || !l2b_sec.qry || !l2b_sec.enc || !l2b_sec.dec || !l2b_sec.del_ctx || !l2b_sec.free_cred || !l2b_sec.free_buf) {
        l2b_sec.acq = NULL; return 0;
    }
    return 1;
}
typedef struct {
    int active; SOCKET sock; L2SecHandle cred; L2SecHandle ctx; L2StreamSizes sizes;
    uint8_t *extra; size_t extra_len, extra_cap;
} L2TlsSlot;
static L2TlsSlot *l2b_tls[LUMEN_HANDLE_SLOTS]; static size_t l2b_tls_cap = 0;

LumenVal lumen_net_tls_connect(LumenVal hv, LumenVal pv) {
    if (!l2b_load_sec()) return lumen_from_int(-1);
    const char *host = lumen_cstr(hv); uint16_t port = (uint16_t)lumen_to_int(pv);
    SOCKET s = l2b_tcp_connect_any(host, port);
    if (s == INVALID_SOCKET) return lumen_from_int(-1);
    L2SchannelCred cfg; memset(&cfg, 0, sizeof cfg);
    cfg.dwVersion = 4; cfg.dwFlags = 0x10U | 0x80U;
    L2SecHandle cred = {0, 0}, ctx = {0, 0}; L2TimeStamp ts = {0, 0};
    if (l2b_sec.acq(NULL, "Microsoft Unified Security Protocol Provider", 2, NULL, &cfg, NULL, NULL, &cred, &ts) != 0) {
        closesocket(s); return lumen_from_int(-1);
    }
    int has_ctx = 0, ok = 0;
    L2BBuf inb; l2b_init(&inb);
    for (;;) {
        L2SecBuffer ins[2] = { {(uint32_t)inb.len, 2, inb.len ? inb.p : NULL}, {0, 0, NULL} };
        L2SecBufferDesc ind = {0, 2, ins};
        L2SecBuffer outb = {0, 2, NULL};
        L2SecBufferDesc outd = {0, 1, &outb};
        uint32_t attrs = 0;
        int32_t st = l2b_sec.init(&cred, has_ctx ? &ctx : NULL, host, 0x0000811cU, 0, 0, has_ctx ? &ind : NULL, 0, &ctx, &outd, &attrs, &ts);
        has_ctx = 1;
        if (outb.cbBuffer > 0 && outb.pvBuffer) {
            int sent = l2b_send_all(s, (const uint8_t *)outb.pvBuffer, outb.cbBuffer);
            l2b_sec.free_buf(outb.pvBuffer);
            if (!sent) break;
        }
        if (st == (int32_t)0x80090318) {
            uint8_t tmp[4096]; int r = recv(s, (char *)tmp, sizeof tmp, 0);
            if (r <= 0) break;
            l2b_mem(&inb, tmp, (size_t)r); continue;
        }
        if (ins[1].BufferType == 5 && ins[1].cbBuffer > 0 && ins[1].cbBuffer <= inb.len) {
            size_t rem = ins[1].cbBuffer;
            memmove(inb.p, inb.p + (inb.len - rem), rem); inb.len = rem;
        } else { inb.len = 0; }
        if (st == 0) { ok = 1; break; }
        if (st != 0x00090312) break;
        if (inb.len == 0) {
            uint8_t tmp[4096]; int r = recv(s, (char *)tmp, sizeof tmp, 0);
            if (r <= 0) break;
            l2b_mem(&inb, tmp, (size_t)r);
        }
    }
    if (!ok) {
        if (has_ctx) l2b_sec.del_ctx(&ctx);
        l2b_sec.free_cred(&cred); closesocket(s); rt_scratch_free(inb.p); return lumen_from_int(-1);
    }
    L2StreamSizes sizes; memset(&sizes, 0, sizeof sizes);
    l2b_sec.qry(&ctx, 4, &sizes);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_tls_cap; i++) if (!l2b_tls[i]->active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_tls_cap ? l2b_tls_cap * 2 : 16;
        if (nc > LUMEN_HANDLE_SLOTS) nc = LUMEN_HANDLE_SLOTS;
        if (l2b_tls_cap >= nc) lumen_die("too many open handles");
        for (size_t j = l2b_tls_cap; j < nc; j++) { l2b_tls[j] = (L2TlsSlot *)calloc(1, sizeof(L2TlsSlot)); if (!l2b_tls[j]) lumen_die("out of memory"); }
        idx = l2b_tls_cap ? l2b_tls_cap : 1; l2b_tls_cap = nc;
    }
    l2b_tls[idx]->active = 1; l2b_tls[idx]->sock = s; l2b_tls[idx]->cred = cred;
    l2b_tls[idx]->ctx = ctx; l2b_tls[idx]->sizes = sizes;
    l2b_tls[idx]->extra = rt_scratch_forget(inb.p); l2b_tls[idx]->extra_len = inb.len; l2b_tls[idx]->extra_cap = inb.cap;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)idx);
}

LumenVal lumen_net_tls_send(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_tls_cap || !l2b_tls[h]->active || !l2b_load_sec()) return lumen_from_int(-1);
    L2TlsSlot *sl = l2b_tls[h];
    size_t dn = 0; const uint8_t *d = (const uint8_t *)rt_str_ptr(dv, &dn);
    size_t maxm = sl->sizes.cbMaximumMessage > 1024 ? sl->sizes.cbMaximumMessage : 1024;
    size_t off = 0;
    while (off < dn) {
        size_t ch = dn - off < maxm ? dn - off : maxm;
        size_t hsz = sl->sizes.cbHeader, tsz = sl->sizes.cbTrailer;
        uint8_t *io = (uint8_t *)malloc(hsz + ch + tsz);
        memcpy(io + hsz, d + off, ch);
        L2SecBuffer bufs[4] = {
            {(uint32_t)hsz, 7, io}, {(uint32_t)ch, 1, io + hsz},
            {(uint32_t)tsz, 6, io + hsz + ch}, {0, 0, NULL}
        };
        L2SecBufferDesc desc = {0, 4, bufs};
        if (l2b_sec.enc(&sl->ctx, 0, &desc, 0) != 0) { free(io); return lumen_from_int(-1); }
        size_t tot = bufs[0].cbBuffer + bufs[1].cbBuffer + bufs[2].cbBuffer;
        int ok = l2b_send_all(sl->sock, io, tot);
        free(io);
        if (!ok) return lumen_from_int(-1);
        off += ch;
    }
    return lumen_from_int((int64_t)dn);
}

LumenVal lumen_net_tls_recv(LumenVal hv, LumenVal mv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_tls_cap || !l2b_tls[h]->active || !l2b_load_sec()) return lumen_str_new("");
    L2TlsSlot *sl = l2b_tls[h];
    int64_t maxb = lumen_to_int(mv); if (maxb < 0) maxb = 0;
    for (;;) {
        if (sl->extra_len > 0) {
            L2SecBuffer bufs[4] = { {(uint32_t)sl->extra_len, 1, sl->extra}, {0,0,NULL}, {0,0,NULL}, {0,0,NULL} };
            L2SecBufferDesc desc = {0, 4, bufs};
            int32_t rc = l2b_sec.dec(&sl->ctx, &desc, 0, NULL);
            if (rc == 0) {
                L2BBuf out; l2b_init(&out);
                uint8_t *ne = NULL; size_t nel = 0;
                for (int i = 0; i < 4; i++) {
                    if (bufs[i].BufferType == 1 && bufs[i].cbBuffer > 0 && bufs[i].pvBuffer) l2b_mem(&out, bufs[i].pvBuffer, bufs[i].cbBuffer);
                    else if (bufs[i].BufferType == 5 && bufs[i].cbBuffer > 0 && bufs[i].pvBuffer) {
                        nel = bufs[i].cbBuffer; ne = (uint8_t *)malloc(nel); memcpy(ne, bufs[i].pvBuffer, nel);
                    }
                }
                free(sl->extra); sl->extra = ne; sl->extra_len = nel; sl->extra_cap = nel;
                size_t retl = out.len > (size_t)maxb ? (size_t)maxb : out.len;
                LumenVal v = lumen_str_new_len((const char *)out.p, retl);
                rt_scratch_free(out.p); return v;
            }
            if (rc != (int32_t)0x80090318) { sl->extra_len = 0; return lumen_str_new(""); }
        }
        uint8_t tmp[4096]; int r = recv(sl->sock, (char *)tmp, sizeof tmp, 0);
        if (r <= 0) return lumen_str_new("");
        if (sl->extra_len + (size_t)r > sl->extra_cap) {
            while (sl->extra_cap < sl->extra_len + (size_t)r) sl->extra_cap = sl->extra_cap ? sl->extra_cap * 2 : 4096;
            sl->extra = (uint8_t *)realloc(sl->extra, sl->extra_cap);
        }
        memcpy(sl->extra + sl->extra_len, tmp, (size_t)r); sl->extra_len += (size_t)r;
    }
}

LumenVal lumen_net_tls_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    if (h > 0 && (size_t)h < l2b_tls_cap && l2b_tls[h]->active && l2b_load_sec()) {
        l2b_sec.del_ctx(&l2b_tls[h]->ctx);
        l2b_sec.free_cred(&l2b_tls[h]->cred);
        closesocket(l2b_tls[h]->sock);
        free(l2b_tls[h]->extra);
        memset(l2b_tls[h], 0, sizeof(L2TlsSlot));
    }
    return lumen_nil();
}
#else
/* Runtime-loaded OpenSSL TLS client for POSIX (zero link-time external deps). */
typedef const void *(*L2SslMethodFn)(void);
typedef void *(*L2SslCtxNewFn)(const void *);
typedef void (*L2SslCtxFreeFn)(void *);
typedef int (*L2SslCtxSetPathsFn)(void *);
typedef void (*L2SslCtxSetVerifyFn)(void *, int, void *);
typedef void *(*L2SslNewFn)(void *);
typedef void (*L2SslFreeFn)(void *);
typedef int (*L2SslSetFdFn)(void *, int);
typedef int (*L2SslConnectFn)(void *);
typedef int (*L2SslReadFn)(void *, void *, int);
typedef int (*L2SslWriteFn)(void *, const void *, int);
typedef int (*L2SslShutdownFn)(void *);
typedef long (*L2SslCtrlFn)(void *, int, long, void *);
typedef int (*L2SslSet1HostFn)(void *, const char *);
typedef struct {
    int loaded;
    L2SslMethodFn tls_client_method;
    L2SslCtxNewFn ctx_new;
    L2SslCtxFreeFn ctx_free;
    L2SslCtxSetPathsFn ctx_default_paths;
    L2SslCtxSetVerifyFn ctx_set_verify;
    L2SslNewFn ssl_new;
    L2SslFreeFn ssl_free;
    L2SslSetFdFn ssl_set_fd;
    L2SslConnectFn ssl_connect;
    L2SslReadFn ssl_read;
    L2SslWriteFn ssl_write;
    L2SslShutdownFn ssl_shutdown;
    L2SslCtrlFn ssl_ctrl;
    L2SslSet1HostFn ssl_set1_host;
} L2OpenSslApi;
static L2OpenSslApi l2b_ossl = {0};
static int l2b_load_openssl(void) {
    if (l2b_ossl.loaded) return l2b_ossl.ssl_new != NULL;
    l2b_ossl.loaded = 1;
    static const char *CANDS[] = { "libssl.so.3", "libssl.so.1.1", "libssl.so", "libssl.dylib" };
    void *h = NULL;
    for (size_t i = 0; i < sizeof(CANDS)/sizeof(CANDS[0]); i++) {
        h = dlopen(CANDS[i], RTLD_LAZY);
        if (h) break;
    }
    if (!h) return 0;
    typedef int (*L2OsslInitFn)(uint64_t, const void *);
    L2OsslInitFn init_fn = (L2OsslInitFn)(uintptr_t)dlsym(h, "OPENSSL_init_ssl");
    if (init_fn) init_fn(0, NULL);
    l2b_ossl.tls_client_method = (L2SslMethodFn)(uintptr_t)dlsym(h, "TLS_client_method");
    if (!l2b_ossl.tls_client_method) l2b_ossl.tls_client_method = (L2SslMethodFn)(uintptr_t)dlsym(h, "SSLv23_client_method");
    l2b_ossl.ctx_new = (L2SslCtxNewFn)(uintptr_t)dlsym(h, "SSL_CTX_new");
    l2b_ossl.ctx_free = (L2SslCtxFreeFn)(uintptr_t)dlsym(h, "SSL_CTX_free");
    l2b_ossl.ctx_default_paths = (L2SslCtxSetPathsFn)(uintptr_t)dlsym(h, "SSL_CTX_set_default_verify_paths");
    l2b_ossl.ctx_set_verify = (L2SslCtxSetVerifyFn)(uintptr_t)dlsym(h, "SSL_CTX_set_verify");
    l2b_ossl.ssl_new = (L2SslNewFn)(uintptr_t)dlsym(h, "SSL_new");
    l2b_ossl.ssl_free = (L2SslFreeFn)(uintptr_t)dlsym(h, "SSL_free");
    l2b_ossl.ssl_set_fd = (L2SslSetFdFn)(uintptr_t)dlsym(h, "SSL_set_fd");
    l2b_ossl.ssl_connect = (L2SslConnectFn)(uintptr_t)dlsym(h, "SSL_connect");
    l2b_ossl.ssl_read = (L2SslReadFn)(uintptr_t)dlsym(h, "SSL_read");
    l2b_ossl.ssl_write = (L2SslWriteFn)(uintptr_t)dlsym(h, "SSL_write");
    l2b_ossl.ssl_shutdown = (L2SslShutdownFn)(uintptr_t)dlsym(h, "SSL_shutdown");
    l2b_ossl.ssl_ctrl = (L2SslCtrlFn)(uintptr_t)dlsym(h, "SSL_ctrl");
    l2b_ossl.ssl_set1_host = (L2SslSet1HostFn)(uintptr_t)dlsym(h, "SSL_set1_host");
    if (!l2b_ossl.tls_client_method || !l2b_ossl.ctx_new || !l2b_ossl.ctx_free ||
        !l2b_ossl.ssl_new || !l2b_ossl.ssl_free || !l2b_ossl.ssl_set_fd ||
        !l2b_ossl.ssl_connect || !l2b_ossl.ssl_read || !l2b_ossl.ssl_write) {
        l2b_ossl.ssl_new = NULL;
        return 0;
    }
    return 1;
}
typedef struct { int active; int sock; void *ctx; void *ssl; } L2PosixTlsSlot;
static L2PosixTlsSlot *l2b_ptls[LUMEN_HANDLE_SLOTS]; static size_t l2b_ptls_cap = 0;
static int l2b_posix_tls_open(const char *host, uint16_t port, int64_t timeout_ms, int *out_fd, void **out_ctx, void **out_ssl) {
    if (!l2b_load_openssl()) return 0;
    LumenSock fd = l2b_tcp_connect_any(host, port);
    if (fd == LUMEN_BAD_SOCK) return 0;
    if (timeout_ms > 0) {
        struct timeval tv;
        tv.tv_sec = (long)(timeout_ms / 1000);
        tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
    }
    void *ctx = l2b_ossl.ctx_new(l2b_ossl.tls_client_method());
    if (!ctx) { lumen_sock_close(fd); return 0; }
    if (l2b_ossl.ctx_default_paths) l2b_ossl.ctx_default_paths(ctx);
    if (l2b_ossl.ctx_set_verify) l2b_ossl.ctx_set_verify(ctx, 1, NULL);
    void *ssl = l2b_ossl.ssl_new(ctx);
    if (!ssl) { l2b_ossl.ctx_free(ctx); lumen_sock_close(fd); return 0; }
    l2b_ossl.ssl_set_fd(ssl, fd);
    if (l2b_ossl.ssl_ctrl) l2b_ossl.ssl_ctrl(ssl, 55 /* SSL_CTRL_SET_TLSEXT_HOSTNAME */, 0, (void *)(uintptr_t)host);
    if (l2b_ossl.ssl_set1_host) l2b_ossl.ssl_set1_host(ssl, host);
    if (l2b_ossl.ssl_connect(ssl) != 1) {
        l2b_ossl.ssl_free(ssl); l2b_ossl.ctx_free(ctx); lumen_sock_close(fd); return 0;
    }
    *out_fd = fd; *out_ctx = ctx; *out_ssl = ssl;
    return 1;
}
LumenVal lumen_net_tls_connect(LumenVal hv, LumenVal pv) {
    const char *host = lumen_cstr(hv); uint16_t port = (uint16_t)lumen_to_int(pv);
    int fd = -1; void *ctx = NULL, *ssl = NULL;
    if (!l2b_posix_tls_open(host, port, 0, &fd, &ctx, &ssl)) return lumen_from_int(-1);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_ptls_cap; i++) if (!l2b_ptls[i]->active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_ptls_cap ? l2b_ptls_cap * 2 : 16;
        if (nc > LUMEN_HANDLE_SLOTS) nc = LUMEN_HANDLE_SLOTS;
        if (l2b_ptls_cap >= nc) lumen_die("too many open handles");
        for (size_t j = l2b_ptls_cap; j < nc; j++) { l2b_ptls[j] = (L2PosixTlsSlot *)calloc(1, sizeof(L2PosixTlsSlot)); if (!l2b_ptls[j]) lumen_die("out of memory"); }
        idx = l2b_ptls_cap ? l2b_ptls_cap : 1; l2b_ptls_cap = nc;
    }
    l2b_ptls[idx]->active = 1; l2b_ptls[idx]->sock = fd; l2b_ptls[idx]->ctx = ctx; l2b_ptls[idx]->ssl = ssl;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)idx);
}
LumenVal lumen_net_tls_send(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_ptls_cap || !l2b_ptls[h]->active || !l2b_load_openssl()) return lumen_from_int(-1);
    size_t dn = 0; const char *d = rt_str_ptr(dv, &dn);
    size_t off = 0;
    while (off < dn) {
        int ch = (dn - off) > 16384 ? 16384 : (int)(dn - off);
        int w = l2b_ossl.ssl_write(l2b_ptls[h]->ssl, d + off, ch);
        if (w <= 0) return lumen_from_int(-1);
        off += (size_t)w;
    }
    return lumen_from_int((int64_t)dn);
}
LumenVal lumen_net_tls_recv(LumenVal hv, LumenVal mv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_ptls_cap || !l2b_ptls[h]->active || !l2b_load_openssl()) return lumen_str_new("");
    int64_t maxb = lumen_to_int(mv);
    if (maxb <= 0) return lumen_str_new("");
    if (maxb > 1048576) maxb = 1048576;
    char *buf = (char *)malloc((size_t)maxb);
    if (!buf) return lumen_str_new("");
    int r = l2b_ossl.ssl_read(l2b_ptls[h]->ssl, buf, (int)maxb);
    LumenVal v = r > 0 ? lumen_str_new_len(buf, (size_t)r) : lumen_str_new("");
    free(buf);
    return v;
}
LumenVal lumen_net_tls_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    if (h > 0 && (size_t)h < l2b_ptls_cap && l2b_ptls[h]->active) {
        if (l2b_ossl.ssl_shutdown && l2b_ptls[h]->ssl) l2b_ossl.ssl_shutdown(l2b_ptls[h]->ssl);
        if (l2b_ossl.ssl_free && l2b_ptls[h]->ssl) l2b_ossl.ssl_free(l2b_ptls[h]->ssl);
        if (l2b_ossl.ctx_free && l2b_ptls[h]->ctx) l2b_ossl.ctx_free(l2b_ptls[h]->ctx);
        lumen_sock_close(l2b_ptls[h]->sock);
        memset(l2b_ptls[h], 0, sizeof(L2PosixTlsSlot));
    }
    return lumen_nil();
}
#endif

/* ---- url.* -------------------------------------------------------------- */

LumenVal lumen_url_encode(LumenVal sv) { return lumen_http_url_encode(sv); }
LumenVal lumen_url_decode(LumenVal sv) { return lumen_http_url_decode(sv); }

LumenVal lumen_url_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    l2_trim(&s, &n);
    const char *hash = (const char *)memchr(s, '#', n);
    LumenVal frag = lumen_str_new("");
    if (hash) { frag = lumen_str_new_len(hash + 1, n - (size_t)(hash + 1 - s)); n = (size_t)(hash - s); }
    const char *qm = (const char *)memchr(s, '?', n);
    LumenVal query = lumen_str_new("");
    if (qm) { query = lumen_str_new_len(qm + 1, n - (size_t)(qm + 1 - s)); n = (size_t)(qm - s); }
    const char *sc = NULL;
    for (size_t i = 0; i + 2 < n; i++) {
        if (s[i] == ':' && s[i+1] == '/' && s[i+2] == '/') { sc = s + i; break; }
    }
    LumenVal scheme = lumen_str_new(""), userinfo = lumen_str_new(""), host = lumen_str_new(""), port = lumen_nil(), path;
    if (sc) {
        size_t sn = (size_t)(sc - s);
        char *ls = (char *)malloc(sn + 1);
        for (size_t i = 0; i < sn; i++) ls[i] = (s[i] >= 'A' && s[i] <= 'Z') ? (char)(s[i] + 32) : s[i];
        ls[sn] = 0; scheme = lumen_str_new_len(ls, sn); free(ls);
        const char *rest = sc + 3; size_t rn = n - (size_t)(rest - s);
        const char *slash = (const char *)memchr(rest, '/', rn);
        size_t auth_n = slash ? (size_t)(slash - rest) : rn;
        path = slash ? lumen_str_new_len(slash, rn - auth_n) : lumen_str_new("");
        const char *at = NULL;
        for (size_t i = auth_n; i > 0; i--) if (rest[i - 1] == '@') { at = rest + i - 1; break; }
        const char *hp = at ? (at + 1) : rest;
        size_t hpn = at ? (auth_n - (size_t)(hp - rest)) : auth_n;
        if (at) userinfo = lumen_str_new_len(rest, (size_t)(at - rest));
        if (hpn > 0 && hp[0] == '[') {
            const char *rb = (const char *)memchr(hp + 1, ']', hpn - 1);
            if (rb) {
                host = lumen_str_new_len(hp + 1, (size_t)(rb - (hp + 1)));
                size_t tn = hpn - (size_t)(rb + 1 - hp);
                if (tn >= 2 && rb[1] == ':') port = lumen_from_int(strtoll(rb + 2, NULL, 10));
            } else { host = lumen_str_new_len(hp, hpn); }
        } else {
            const char *col = NULL;
            for (size_t i = hpn; i > 0; i--) if (hp[i - 1] == ':') { col = hp + i - 1; break; }
            if (col) {
                size_t pn = hpn - (size_t)(col + 1 - hp); int alld = (pn > 0);
                for (size_t i = 0; i < pn; i++) if (!l2_is_digit(col[1 + i])) { alld = 0; break; }
                if (alld) {
                    host = lumen_str_new_len(hp, (size_t)(col - hp));
                    char pb[16]; if (pn < 15) { memcpy(pb, col + 1, pn); pb[pn] = 0; port = lumen_from_int(strtoll(pb, NULL, 10)); }
                } else host = lumen_str_new_len(hp, hpn);
            } else host = lumen_str_new_len(hp, hpn);
        }
    } else {
        path = lumen_str_new_len(s, n);
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("scheme"), scheme);
    lumen_map_set(m, lumen_str_new("userinfo"), userinfo);
    lumen_map_set(m, lumen_str_new("host"), host);
    lumen_map_set(m, lumen_str_new("port"), port);
    lumen_map_set(m, lumen_str_new("path"), path);
    lumen_map_set(m, lumen_str_new("query"), query);
    lumen_map_set(m, lumen_str_new("fragment"), frag);
    return m;
}

LumenVal lumen_url_build(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("url.build: expected map");
    JBuf b; jb_init(&b);
    LumenVal sc = lumen_map_get(mv, lumen_str_new("scheme"));
    LumenVal ui = lumen_map_get(mv, lumen_str_new("userinfo"));
    LumenVal ho = lumen_map_get(mv, lumen_str_new("host"));
    LumenVal po = lumen_map_get(mv, lumen_str_new("port"));
    LumenVal pa = lumen_map_get(mv, lumen_str_new("path"));
    LumenVal qu = lumen_map_get(mv, lumen_str_new("query"));
    LumenVal fr = lumen_map_get(mv, lumen_str_new("fragment"));
    size_t scn = 0, uin = 0, hon = 0, pan = 0, qun = 0, frn = 0;
    const char *scs = lumen_is_nil(sc) ? "" : rt_str_ptr(sc, &scn);
    const char *uis = lumen_is_nil(ui) ? "" : rt_str_ptr(ui, &uin);
    const char *hos = lumen_is_nil(ho) ? "" : rt_str_ptr(ho, &hon);
    const char *pas = lumen_is_nil(pa) ? "" : rt_str_ptr(pa, &pan);
    const char *qus = lumen_is_nil(qu) ? "" : rt_str_ptr(qu, &qun);
    const char *frs = lumen_is_nil(fr) ? "" : rt_str_ptr(fr, &frn);
    if (scn > 0) { jb_put_mem(&b, scs, scn); jb_puts(&b, "://"); }
    if (uin > 0) { jb_put_mem(&b, uis, uin); jb_putc(&b, '@'); }
    if (hon > 0 && memchr(hos, ':', hon) && hos[0] != '[') { jb_putc(&b, '['); jb_put_mem(&b, hos, hon); jb_putc(&b, ']'); }
    else if (hon > 0) jb_put_mem(&b, hos, hon);
    if (is_int(po) && lumen_to_int(po) > 0) { char pb[32]; snprintf(pb, sizeof pb, ":%lld", (long long)lumen_to_int(po)); jb_puts(&b, pb); }
    if (pan > 0) { if (hon > 0 && pas[0] != '/') jb_putc(&b, '/'); jb_put_mem(&b, pas, pan); }
    if (qun > 0) { if (qus[0] == '?') { qus++; qun--; } if (qun > 0) { jb_putc(&b, '?'); jb_put_mem(&b, qus, qun); } }
    if (frn > 0) { if (frs[0] == '#') { frs++; frn--; } if (frn > 0) { jb_putc(&b, '#'); jb_put_mem(&b, frs, frn); } }
    LumenVal v = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p); return v;
}

LumenVal lumen_url_query_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    if (n > 0 && s[0] == '?') { s++; n--; }
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos < n) {
        size_t amp = pos; while (amp < n && s[amp] != '&') amp++;
        if (amp > pos) {
            const char *eq = (const char *)memchr(s + pos, '=', amp - pos);
            LumenVal rk = eq ? lumen_str_new_len(s + pos, (size_t)(eq - (s + pos))) : lumen_str_new_len(s + pos, amp - pos);
            LumenVal rv = eq ? lumen_str_new_len(eq + 1, amp - (size_t)(eq + 1 - s)) : lumen_str_new("");
            LumenVal dk = lumen_http_url_decode(rk);
            LumenVal dv = lumen_http_url_decode(rv);
            LumenVal lst = lumen_map_get(m, dk);
            if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                lst = lumen_list_new(1); lumen_map_set(m, dk, lst);
            }
            lumen_list_push(lst, dv);
        }
        pos = (amp < n) ? (amp + 1) : amp;
    }
    return m;
}

LumenVal lumen_url_query_build(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("url.query_build: expected map");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    JBuf b; jb_init(&b);
    size_t cursor = 0; const LumenMapEntry *e; int first = 1;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ek = lumen_http_url_encode(lumen_to_str(e->key));
        size_t ekn = 0; const char *eks = rt_str_ptr(ek, &ekn);
        if (lumen_is_ptr(e->val) && obj_kind(e->val) == OBJ_LIST) {
            LumenList *xl = (LumenList *)unbox_ptr(e->val);
            for (size_t i = 0; i < xl->len; i++) {
                if (!first) jb_putc(&b, '&'); first = 0;
                LumenVal ev = lumen_http_url_encode(lumen_to_str(xl->items[i]));
                size_t evn = 0; const char *evs = rt_str_ptr(ev, &evn);
                jb_put_mem(&b, eks, ekn); jb_putc(&b, '='); jb_put_mem(&b, evs, evn);
            }
        } else {
            if (!first) jb_putc(&b, '&'); first = 0;
            LumenVal ev = lumen_http_url_encode(lumen_to_str(e->val));
            size_t evn = 0; const char *evs = rt_str_ptr(ev, &evn);
            jb_put_mem(&b, eks, ekn); jb_putc(&b, '='); jb_put_mem(&b, evs, evn);
        }
    }
    LumenVal v = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p); return v;
}

/* ---- http.* Wave L.2b extensions & ws.* -------------------------------- */

#ifndef _WIN32
static LumenVal rt_posix_http_err(const char *msg, int wrap_result) {
    if (!wrap_result) return lumen_nil();
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(msg ? msg : "http error"));
    return m;
}
static int rt_posix_http_io_send(int fd, void *ssl, const char *p, size_t n) {
    size_t off = 0;
    while (off < n) {
        int ch = (n - off) > 32768 ? 32768 : (int)(n - off);
        int w = ssl ? l2b_ossl.ssl_write(ssl, p + off, ch)
                    : (int)send(fd, p + off, (size_t)ch, LUMEN_SEND_FLAGS);
        if (w <= 0) {
            if (!ssl && w < 0 && errno == EINTR) continue;
            return 0;
        }
        off += (size_t)w;
    }
    return 1;
}
static int rt_posix_http_io_recv(int fd, void *ssl, char *buf, int cap) {
    for (;;) {
        int r = ssl ? l2b_ossl.ssl_read(ssl, buf, cap)
                    : (int)recv(fd, buf, (size_t)cap, 0);
        if (!ssl && r < 0 && errno == EINTR) continue;
        return r;
    }
}
static int rt_posix_decode_chunked(const char *in, size_t len, L2BBuf *out) {
    size_t pos = 0;
    while (pos < len) {
        size_t le = pos;
        while (le + 1 < len && !(in[le] == '\r' && in[le + 1] == '\n')) le++;
        if (le + 1 >= len) return 0;
        size_t clen = 0; int any = 0;
        for (size_t k = pos; k < le; k++) {
            char c = in[k];
            if (c == ';') break;
            int d = -1;
            if (c >= '0' && c <= '9') d = c - '0';
            else if (c >= 'a' && c <= 'f') d = 10 + (c - 'a');
            else if (c >= 'A' && c <= 'F') d = 10 + (c - 'A');
            else if (c == ' ' || c == '\t') continue;
            else return 0;
            any = 1; clen = (clen << 4) | (size_t)d;
        }
        if (!any) return 0;
        pos = le + 2;
        if (clen == 0) return 1;
        if (pos + clen + 2 > len) return 0;
        l2b_mem(out, in + pos, clen);
        pos += clen + 2;
    }
    return 1;
}
static LumenVal rt_posix_http_request_ex_impl(const char *method, const char *url, LumenVal headers_val,
                                              const char *body, size_t body_len, int64_t timeout_ms, int wrap_result) {
    char *cur_url = strdup(url ? url : "");
    char *cur_method = strdup(method ? method : "GET");
    const char *cur_body = body;
    size_t cur_blen = body_len;
    for (int hop = 0; hop <= 5; hop++) {
        LumenVal pm = lumen_url_parse(lumen_str_new(cur_url));
        const char *scheme = lumen_cstr(lumen_map_get(pm, lumen_str_new("scheme")));
        const char *host = lumen_cstr(lumen_map_get(pm, lumen_str_new("host")));
        LumenVal pv = lumen_map_get(pm, lumen_str_new("port"));
        const char *path = lumen_cstr(lumen_map_get(pm, lumen_str_new("path")));
        const char *query = lumen_cstr(lumen_map_get(pm, lumen_str_new("query")));
        int is_https = strcmp(scheme, "https") == 0;
        int is_http = strcmp(scheme, "http") == 0;
        if ((!is_https && !is_http) || !host[0]) {
            free(cur_url); free(cur_method);
            return rt_posix_http_err("unsupported or invalid URL scheme", wrap_result);
        }
        uint16_t port = (is_int(pv) && lumen_to_int(pv) > 0) ? (uint16_t)lumen_to_int(pv) : (is_https ? 443 : 80);
        int fd = LUMEN_BAD_SOCK; void *ctx = NULL, *ssl = NULL;
        if (is_https) {
            if (!l2b_posix_tls_open(host, port, timeout_ms, &fd, &ctx, &ssl)) {
                free(cur_url); free(cur_method);
                return rt_posix_http_err("TLS handshake or connect failed", wrap_result);
            }
        } else {
            fd = l2b_tcp_connect_any(host, port);
            if (fd == LUMEN_BAD_SOCK) {
                free(cur_url); free(cur_method);
                return rt_posix_http_err("TCP connect failed", wrap_result);
            }
            if (timeout_ms > 0) {
                struct timeval tv;
                tv.tv_sec = (long)(timeout_ms / 1000);
                tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
                setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
                setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
            }
        }
        JBuf req; jb_init(&req);
        jb_puts(&req, cur_method); jb_putc(&req, ' ');
        jb_puts(&req, path[0] ? path : "/");
        if (query[0]) { jb_putc(&req, '?'); jb_puts(&req, query); }
        jb_puts(&req, " HTTP/1.1\r\nHost: "); jb_puts(&req, host);
        if ((is_https && port != 443) || (!is_https && port != 80)) {
            char pb[16]; snprintf(pb, sizeof pb, ":%u", (unsigned)port); jb_puts(&req, pb);
        }
        jb_puts(&req, "\r\nUser-Agent: Lumen-HTTP/1.0\r\nConnection: close\r\n");
        int has_cl = 0;
        if (lumen_is_ptr(headers_val) && obj_kind(headers_val) == OBJ_MAP) {
            LumenMap *hm = (LumenMap *)unbox_ptr(headers_val);
            size_t cur = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(hm, &cur))) {
                LumenVal ks = lumen_to_str(e->key), vs = lumen_to_str(e->val);
                size_t kn = 0, vn = 0; const char *kp = rt_str_ptr(ks, &kn), *vp = rt_str_ptr(vs, &vn);
                if (l2b_ci_eq(kp, kn, "content-length")) has_cl = 1;
                if (l2b_ci_eq(kp, kn, "host") || l2b_ci_eq(kp, kn, "connection")) continue;
                jb_put_mem(&req, kp, kn); jb_puts(&req, ": "); jb_put_mem(&req, vp, vn); jb_puts(&req, "\r\n");
            }
        }
        if (cur_blen > 0 && !has_cl) {
            char cl[48]; snprintf(cl, sizeof cl, "Content-Length: %zu\r\n", cur_blen); jb_puts(&req, cl);
        }
        jb_puts(&req, "\r\n");
        int ok = rt_posix_http_io_send(fd, ssl, req.p, req.len) &&
                 (cur_blen == 0 || rt_posix_http_io_send(fd, ssl, cur_body, cur_blen));
        rt_scratch_xfree(req.p);
        L2BBuf raw; l2b_init(&raw);
        if (ok) {
            char tmp[8192];
            for (;;) {
                int r = rt_posix_http_io_recv(fd, ssl, tmp, sizeof tmp);
                if (r > 0) l2b_mem(&raw, tmp, (size_t)r);
                else { if (r < 0 && raw.len == 0) ok = 0; break; }
            }
        }
        if (ssl) {
            if (l2b_ossl.ssl_shutdown) l2b_ossl.ssl_shutdown(ssl);
            l2b_ossl.ssl_free(ssl); l2b_ossl.ctx_free(ctx);
        }
        lumen_sock_close(fd);
        if (!ok || raw.len == 0) {
            rt_scratch_free(raw.p); free(cur_url); free(cur_method);
            return rt_posix_http_err("HTTP transport error", wrap_result);
        }
        size_t hdr_end = (size_t)-1;
        for (size_t i = 0; i + 4 <= raw.len; i++) {
            if (raw.p[i] == '\r' && raw.p[i+1] == '\n' && raw.p[i+2] == '\r' && raw.p[i+3] == '\n') { hdr_end = i; break; }
        }
        if (hdr_end == (size_t)-1) {
            rt_scratch_free(raw.p); free(cur_url); free(cur_method);
            return rt_posix_http_err("malformed HTTP response", wrap_result);
        }
        char *head = (char *)malloc(hdr_end + 1);
        memcpy(head, raw.p, hdr_end); head[hdr_end] = 0;
        const char *sp = strchr(head, ' ');
        int status = sp ? atoi(sp + 1) : 0;
        LumenVal resp_hdrs = lumen_map_new();
        LumenVal resp_hdrs_all = lumen_map_new();
        int is_chunked = 0;
        char *location = NULL;
        char *crlf = strstr(head, "\r\n");
        char *cur_h = crlf ? crlf + 2 : NULL;
        while (cur_h && *cur_h) {
            char *nxt = strstr(cur_h, "\r\n");
            size_t ll = nxt ? (size_t)(nxt - cur_h) : strlen(cur_h);
            char *col = (char *)memchr(cur_h, ':', ll);
            if (col) {
                size_t kl = (size_t)(col - cur_h);
                while (kl > 0 && (cur_h[kl - 1] == ' ' || cur_h[kl - 1] == '\t')) kl--;
                const char *vp = col + 1; size_t vl = ll - (size_t)(col + 1 - cur_h);
                l2_trim(&vp, &vl);
                char *lk = (char *)malloc(kl + 1);
                for (size_t i = 0; i < kl; i++) lk[i] = (cur_h[i] >= 'A' && cur_h[i] <= 'Z') ? (char)(cur_h[i] + 32) : cur_h[i];
                lk[kl] = 0;
                LumenVal ks = lumen_str_new_len(lk, kl);
                LumenVal vs = lumen_str_new_len(vp, vl);
                lumen_map_set(resp_hdrs, ks, vs);
                LumenVal lst = lumen_map_get(resp_hdrs_all, ks);
                if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                    lst = lumen_list_new(1); lumen_map_set(resp_hdrs_all, ks, lst);
                }
                lumen_list_push(lst, vs);
                if (strcmp(lk, "transfer-encoding") == 0 && strstr(lumen_cstr(vs), "chunked")) is_chunked = 1;
                if (strcmp(lk, "location") == 0 && !location) {
                    location = (char *)malloc(vl + 1); memcpy(location, vp, vl); location[vl] = 0;
                }
                free(lk);
            }
            cur_h = nxt ? (nxt + 2) : NULL;
        }
        free(head);
        if ((status == 301 || status == 302 || status == 303 || status == 307 || status == 308) && location && hop < 5) {
            if (is_https && strncmp(location, "http://", 7) == 0) {
                free(location); rt_scratch_free(raw.p); free(cur_url); free(cur_method);
                return rt_posix_http_err("blocked https->http redirect downgrade", wrap_result);
            }
            free(cur_url); cur_url = location;
            if (status == 301 || status == 302 || status == 303) {
                free(cur_method); cur_method = strdup("GET"); cur_body = ""; cur_blen = 0;
            }
            rt_scratch_free(raw.p);
            continue;
        }
        free(location);
        const char *rb = (const char *)(raw.p + hdr_end + 4);
        size_t rblen = raw.len - (hdr_end + 4);
        L2BBuf dec; l2b_init(&dec);
        const char *out_p = rb; size_t out_n = rblen;
        if (is_chunked && rt_posix_decode_chunked(rb, rblen, &dec)) {
            out_p = (const char *)dec.p; out_n = dec.len;
        }
        LumenVal res = lumen_map_new();
        lumen_map_set(res, lumen_str_new("status"), lumen_from_int((int64_t)status));
        lumen_map_set(res, lumen_str_new("body"), lumen_str_new_len(out_p, out_n));
        lumen_map_set(res, lumen_str_new("headers"), resp_hdrs);
        if (wrap_result) {
            lumen_map_set(res, lumen_str_new("headers_all"), resp_hdrs_all);
            lumen_map_set(res, lumen_str_new("ok"), lumen_true());
        } else {
            lumen_map_set(res, lumen_str_new("ok"), lumen_bool(status >= 200 && status < 300));
        }
        rt_scratch_free(dec.p); rt_scratch_free(raw.p); free(cur_url); free(cur_method);
        return res;
    }
    free(cur_url); free(cur_method);
    return rt_posix_http_err("too many redirects", wrap_result);
}
#endif

LumenVal lumen_http_request_ex(LumenVal mv, LumenVal uv, LumenVal hv, LumenVal bv, LumenVal tv) {
    const char *method = lumen_cstr(mv);
    const char *url = lumen_cstr(uv);
    int64_t tmo = lumen_to_int(tv);
    const char *bp = NULL; size_t bn = 0; uint8_t *alloc_bp = NULL;
    if (lumen_is_ptr(bv) && obj_kind(bv) == OBJ_STR) {
        bp = rt_str_ptr(bv, &bn);
    } else {
        alloc_bp = rt_extract_bytes(bv, &bn);
        bp = (const char *)alloc_bp;
    }
#ifdef _WIN32
    LumenVal r = rt_winhttp_request_ex_impl(method, url, hv, bp, bn, tmo, 1);
#else
    LumenVal r = rt_posix_http_request_ex_impl(method, url, hv, bp, bn, tmo, 1);
#endif
    rt_scratch_free(alloc_bp);
    return r;
}

LumenVal lumen_http_server_listen(LumenVal hv, LumenVal pv) { return lumen_net_listen(hv, pv); }

#define L2B_HTTP_MAX_BODY ((size_t)64 << 20) /* 64 MiB request body cap */

/* Standard reason phrase for an HTTP status; empty (allowed by HTTP/1.1)
   for codes not listed. */
static const char *l2b_http_reason(int64_t st) {
    switch (st) {
        case 100: return "Continue"; case 101: return "Switching Protocols";
        case 200: return "OK"; case 201: return "Created"; case 202: return "Accepted";
        case 204: return "No Content"; case 206: return "Partial Content";
        case 301: return "Moved Permanently"; case 302: return "Found"; case 303: return "See Other";
        case 304: return "Not Modified"; case 307: return "Temporary Redirect"; case 308: return "Permanent Redirect";
        case 400: return "Bad Request"; case 401: return "Unauthorized"; case 403: return "Forbidden";
        case 404: return "Not Found"; case 405: return "Method Not Allowed"; case 408: return "Request Timeout";
        case 409: return "Conflict"; case 410: return "Gone"; case 413: return "Content Too Large";
        case 415: return "Unsupported Media Type"; case 422: return "Unprocessable Content";
        case 429: return "Too Many Requests";
        case 500: return "Internal Server Error"; case 501: return "Not Implemented"; case 502: return "Bad Gateway";
        case 503: return "Service Unavailable"; case 504: return "Gateway Timeout";
        default: return "";
    }
}

static int l2b_read_http_msg(LumenSock s, char **out_first, LumenVal *out_hdrs, char **out_sec_ws_key, char **out_body, size_t *out_blen) {
    L2BBuf raw; l2b_init(&raw);
    char tmp[4096]; size_t hdr_end = (size_t)-1;
    for (;;) {
        for (size_t i = 0; i + 4 <= raw.len; i++) {
            if (raw.p[i] == '\r' && raw.p[i+1] == '\n' && raw.p[i+2] == '\r' && raw.p[i+3] == '\n') { hdr_end = i; break; }
        }
        if (hdr_end != (size_t)-1) break;
        int r = (int)recv(s, tmp, sizeof tmp, 0);
        if (r <= 0 || raw.len + (size_t)r > 262144) { rt_scratch_free(raw.p); return 0; }
        l2b_mem(&raw, tmp, (size_t)r);
    }
    char *head = (char *)malloc(hdr_end + 1);
    memcpy(head, raw.p, hdr_end); head[hdr_end] = 0;
    size_t body_have = raw.len - (hdr_end + 4);
    L2BBuf body; l2b_init(&body);
    if (body_have > 0) l2b_mem(&body, raw.p + hdr_end + 4, body_have);
    rt_scratch_free(raw.p);

    LumenVal hdrs = lumen_map_new();
    size_t clen = 0;
    char *wskey = NULL;
    char *crlf = strstr(head, "\r\n");
    size_t fl = crlf ? (size_t)(crlf - head) : strlen(head);
    char *first = (char *)malloc(fl + 1); memcpy(first, head, fl); first[fl] = 0;
    char *cur = crlf ? (crlf + 2) : NULL;
    while (cur && *cur) {
        char *nxt = strstr(cur, "\r\n");
        size_t ll = nxt ? (size_t)(nxt - cur) : strlen(cur);
        char *col = (char *)memchr(cur, ':', ll);
        if (col) {
            size_t kl = (size_t)(col - cur);
            while (kl > 0 && (cur[kl - 1] == ' ' || cur[kl - 1] == '\t')) kl--;
            const char *vp = col + 1; size_t vl = ll - (size_t)(col + 1 - cur);
            l2_trim(&vp, &vl);
            char *lk = (char *)malloc(kl + 1);
            for (size_t i = 0; i < kl; i++) lk[i] = (cur[i] >= 'A' && cur[i] <= 'Z') ? (char)(cur[i] + 32) : cur[i];
            lk[kl] = 0;
            lumen_map_set(hdrs, lumen_str_new_len(lk, kl), lumen_str_new_len(vp, vl));
            if (strcmp(lk, "content-length") == 0) {
                char cb[32]; size_t cc = vl < 31 ? vl : 31; memcpy(cb, vp, cc); cb[cc] = 0;
                clen = (size_t)strtoull(cb, NULL, 10);
            } else if (strcmp(lk, "sec-websocket-key") == 0 && !wskey) {
                wskey = (char *)malloc(vl + 1); memcpy(wskey, vp, vl); wskey[vl] = 0;
            }
            free(lk);
        }
        cur = nxt ? (nxt + 2) : NULL;
    }
    free(head);
    /* A declared body larger than the cap is refused before reading it, so a
       client cannot make the server buffer an unbounded body. */
    if (clen > L2B_HTTP_MAX_BODY) {
        free(first); free(wskey); rt_scratch_free(body.p);
        return 0;
    }
    while (body.len < clen) {
        size_t want = clen - body.len; if (want > sizeof tmp) want = sizeof tmp;
        int r = (int)recv(s, tmp, (size_t)want, 0);
        if (r <= 0) break;
        l2b_mem(&body, tmp, (size_t)r);
    }
    if (body.len > clen) body.len = clen;
    *out_first = first; *out_hdrs = hdrs;
    if (out_sec_ws_key) *out_sec_ws_key = wskey; else free(wskey);
    if (out_body) { *out_body = (char *)rt_scratch_forget(body.p); *out_blen = body.len; }
    else rt_scratch_free(body.p);
    return 1;
}

/* Read one request from connection c and return it as a request map; on EOF
   or a malformed or oversized request, close c and return nil. */
static LumenVal l2b_http_request(LumenSock c) {
    char *first = NULL, *body = NULL; size_t blen = 0; LumenVal hdrs = lumen_nil();
    if (!l2b_read_http_msg(c, &first, &hdrs, NULL, &body, &blen)) { lumen_sock_close(c); return lumen_nil(); }
    char *sp1 = strchr(first, ' ');
    char *sp2 = sp1 ? strchr(sp1 + 1, ' ') : NULL;
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("conn"), lumen_from_int((int64_t)c));
    lumen_map_set(m, lumen_str_new("method"), sp1 ? lumen_str_new_len(first, (size_t)(sp1 - first)) : lumen_str_new(first));
    lumen_map_set(m, lumen_str_new("path"), (sp1 && sp2) ? lumen_str_new_len(sp1 + 1, (size_t)(sp2 - (sp1 + 1))) : lumen_str_new(sp1 ? sp1 + 1 : "/"));
    lumen_map_set(m, lumen_str_new("version"), lumen_str_new(sp2 ? sp2 + 1 : "HTTP/1.1"));
    lumen_map_set(m, lumen_str_new("headers"), hdrs);
    lumen_map_set(m, lumen_str_new("body"), lumen_str_new_len(body, blen));
    free(first); free(body); return m;
}
LumenVal lumen_http_server_accept(LumenVal lv) {
    LumenSock c = accept((LumenSock)lumen_to_int(lv), NULL, NULL);
    if (c == LUMEN_BAD_SOCK) return lumen_nil();
    return l2b_http_request(c);
}
/* Next request on a kept-alive connection (the response to the previous one
   sent `Connection: keep-alive`). Requests must not be pipelined: bytes past
   the current request are not kept. */
LumenVal lumen_http_server_next(LumenVal cv) {
    return l2b_http_request((LumenSock)lumen_to_int(cv));
}

LumenVal lumen_http_server_respond(LumenVal cv, LumenVal sv, LumenVal hv, LumenVal bv) {
    LumenSock conn = (LumenSock)lumen_to_int(cv);
    int64_t st = lumen_to_int(sv);
    uint8_t *bd = NULL; size_t bl = 0; int free_bd = 0;
    if (lumen_is_ptr(bv) && obj_kind(bv) == OBJ_STR) { bd = (uint8_t *)(uintptr_t)rt_str_ptr(bv, &bl); }
    else { bd = rt_extract_bytes(bv, &bl); free_bd = 1; }
    int keep = 0, has_cl = 0;
    JBuf hl; jb_init(&hl);
    if (lumen_is_ptr(hv) && obj_kind(hv) == OBJ_MAP) {
        LumenMap *mp = (LumenMap *)unbox_ptr(hv);
        size_t cur = 0; const LumenMapEntry *e;
        while ((e = map_next_entry(mp, &cur))) {
            LumenVal ks = lumen_to_str(e->key), vs = lumen_to_str(e->val);
            size_t kn = 0, vn = 0; const char *kp = rt_str_ptr(ks, &kn), *vp = rt_str_ptr(vs, &vn);
            /* A CR or LF in a header would end the header early and let the
               value inject headers or a body (response splitting). */
            if (memchr(kp, '\r', kn) || memchr(kp, '\n', kn) || memchr(vp, '\r', vn) || memchr(vp, '\n', vn)) {
                rt_scratch_xfree(hl.p);
                if (free_bd) rt_scratch_free(bd);
                lumen_die("http.server_respond: header name or value contains CR or LF");
            }
            if (l2b_ci_eq(kp, kn, "content-length")) has_cl = 1;
            if (l2b_ci_eq(kp, kn, "connection") && l2b_ci_eq(vp, vn, "keep-alive")) keep = 1;
            jb_put_mem(&hl, kp, kn); jb_puts(&hl, ": "); jb_put_mem(&hl, vp, vn); jb_puts(&hl, "\r\n");
        }
    }
    const char *rsn = l2b_http_reason(st);
    JBuf hdr; jb_init(&hdr);
    char sl[96]; snprintf(sl, sizeof sl, "HTTP/1.1 %lld %s\r\n", (long long)st, rsn); jb_puts(&hdr, sl);
    if (!has_cl) { char cl[64]; snprintf(cl, sizeof cl, "Content-Length: %zu\r\n", bl); jb_puts(&hdr, cl); }
    if (!keep) jb_puts(&hdr, "Connection: close\r\n");
    jb_put_mem(&hdr, hl.p, hl.len); jb_puts(&hdr, "\r\n");
    /* One send for a small response: separate header and body writes arrive
       as two segments, so a client's single recv could see only the headers,
       and each response costs an extra system call. */
    int ok;
    if (bl <= 65536) {
        jb_put_mem(&hdr, (const char *)bd, bl);
        ok = l2b_send_all(conn, (const uint8_t *)hdr.p, hdr.len);
    } else {
        ok = l2b_send_all(conn, (const uint8_t *)hdr.p, hdr.len) && l2b_send_all(conn, bd, bl);
    }
    if (!keep) lumen_sock_close(conn);
    rt_scratch_xfree(hl.p); rt_scratch_xfree(hdr.p); if (free_bd) rt_scratch_free(bd);
    return lumen_bool(ok);
}

LumenVal lumen_http_server_close(LumenVal lv) { lumen_sock_close((LumenSock)lumen_to_int(lv)); return lumen_nil(); }

typedef struct { int active, is_client; LumenSock sock; } L2WsSlot;
/* Handle table shared by every thread: ws.accept on a server thread and
   ws.connect on another once picked the same free slot, so both ends used
   one socket and ws.recv waited forever. Every access holds the lock, and
   readers copy the slot out, because growing the table moves it. */
static L2WsSlot *l2b_ws = NULL; static size_t l2b_ws_cap = 0;
static LumenLock l2b_ws_lock = LUMEN_LOCK_INIT;
static int l2b_ws_get(int64_t h, LumenSock *sock, int *is_client) {
    lumen_lock_acq(&l2b_ws_lock);
    int ok = h > 0 && (size_t)h < l2b_ws_cap && l2b_ws[h].active;
    if (ok) { *sock = l2b_ws[h].sock; if (is_client) *is_client = l2b_ws[h].is_client; }
    lumen_lock_rel(&l2b_ws_lock);
    return ok;
}
static int64_t l2b_ws_alloc(LumenSock s, int is_client) {
    lumen_lock_acq(&l2b_ws_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_ws_cap; i++) if (!l2b_ws[i].active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_ws_cap ? l2b_ws_cap * 2 : 16;
        l2b_ws = (L2WsSlot *)realloc(l2b_ws, nc * sizeof(L2WsSlot));
        for (size_t i = l2b_ws_cap; i < nc; i++) memset(&l2b_ws[i], 0, sizeof(L2WsSlot));
        idx = l2b_ws_cap ? l2b_ws_cap : 1; l2b_ws_cap = nc;
    }
    l2b_ws[idx].active = 1; l2b_ws[idx].sock = s; l2b_ws[idx].is_client = is_client;
    lumen_lock_rel(&l2b_ws_lock);
    return (int64_t)idx;
}
static LumenVal l2b_ws_accept_str(const char *k) {
    size_t kl = strlen(k); while (kl > 0 && l2_is_ws(k[kl-1])) kl--;
    const char *guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    char *buf = (char *)malloc(kl + 36);
    memcpy(buf, k, kl); memcpy(buf + kl, guid, 36);
    uint8_t dig[20]; l2b_sha1_raw((const uint8_t *)buf, kl + 36, dig);
    free(buf);
    return l2b_b64_encode_str(dig, 20);
}

LumenVal lumen_ws_connect(LumenVal uv) {
    LumenVal pm = lumen_url_parse(uv);
    LumenVal hv = lumen_map_get(pm, lumen_str_new("host"));
    LumenVal pv = lumen_map_get(pm, lumen_str_new("port"));
    LumenVal pav = lumen_map_get(pm, lumen_str_new("path"));
    LumenVal qv = lumen_map_get(pm, lumen_str_new("query"));
    size_t hn = 0; const char *host = rt_str_ptr(hv, &hn);
    if (hn == 0) return lumen_from_int(-1);
    uint16_t port = (is_int(pv) && lumen_to_int(pv) > 0) ? (uint16_t)lumen_to_int(pv) : 80;
    LumenSock sock = l2b_tcp_connect_any(host, port);
    if (sock == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    uint8_t nonce[16];
    if (!rt_csprng(nonce, 16)) { lumen_sock_close(sock); return lumen_from_int(-1); }
    LumenVal kv = l2b_b64_encode_str(nonce, 16);
    size_t kn = 0; const char *ks = rt_str_ptr(kv, &kn);
    LumenVal exp_acc = l2b_ws_accept_str(ks);
    size_t pan = 0, qn = 0; const char *pa = rt_str_ptr(pav, &pan), *qs = rt_str_ptr(qv, &qn);
    JBuf req; jb_init(&req);
    jb_puts(&req, "GET "); jb_puts(&req, pan ? pa : "/");
    if (qn > 0) { jb_putc(&req, '?'); jb_put_mem(&req, qs, qn); }
    jb_puts(&req, " HTTP/1.1\r\nHost: "); jb_put_mem(&req, host, hn);
    char pb[16]; snprintf(pb, sizeof pb, ":%u", (unsigned)port); jb_puts(&req, pb);
    jb_puts(&req, "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ");
    jb_put_mem(&req, ks, kn); jb_puts(&req, "\r\nSec-WebSocket-Version: 13\r\n\r\n");
    int sent = l2b_send_all(sock, (const uint8_t *)req.p, req.len);
    rt_scratch_xfree(req.p);
    if (!sent) { lumen_sock_close(sock); return lumen_from_int(-1); }
    char *first = NULL; LumenVal hdrs = lumen_nil();
    if (!l2b_read_http_msg(sock, &first, &hdrs, NULL, NULL, NULL)) { lumen_sock_close(sock); return lumen_from_int(-1); }
    LumenVal got_acc = lumen_map_get(hdrs, lumen_str_new("sec-websocket-accept"));
    int ok = (strstr(first, "101") != NULL) && !lumen_is_nil(got_acc) && strcmp(lumen_cstr(got_acc), lumen_cstr(exp_acc)) == 0;
    free(first);
    if (!ok) { lumen_sock_close(sock); return lumen_from_int(-1); }
    return lumen_from_int(l2b_ws_alloc(sock, 1));
}

LumenVal lumen_ws_accept(LumenVal lv) {
    LumenSock sock = accept((LumenSock)lumen_to_int(lv), NULL, NULL);
    if (sock == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    char *first = NULL, *wskey = NULL; LumenVal hdrs = lumen_nil();
    if (!l2b_read_http_msg(sock, &first, &hdrs, &wskey, NULL, NULL) || !wskey) {
        free(first); free(wskey); lumen_sock_close(sock); return lumen_from_int(-1);
    }
    free(first);
    LumenVal acc = l2b_ws_accept_str(wskey); free(wskey);
    size_t an = 0; const char *as = rt_str_ptr(acc, &an);
    JBuf resp; jb_init(&resp);
    jb_puts(&resp, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ");
    jb_put_mem(&resp, as, an); jb_puts(&resp, "\r\n\r\n");
    int ok = l2b_send_all(sock, (const uint8_t *)resp.p, resp.len);
    rt_scratch_xfree(resp.p);
    if (!ok) { lumen_sock_close(sock); return lumen_from_int(-1); }
    return lumen_from_int(l2b_ws_alloc(sock, 0));
}

static int l2b_ws_send_frame(int64_t h, uint8_t opcode, const uint8_t *pay, size_t len) {
    LumenSock sock; int is_cli = 0;
    if (!l2b_ws_get(h, &sock, &is_cli)) return 0;
    L2BBuf f; l2b_init(&f);
    l2b_push(&f, (uint8_t)(0x80U | (opcode & 0x0fU)));
    uint8_t mb = is_cli ? 0x80U : 0U;
    if (len <= 125) l2b_push(&f, (uint8_t)(mb | len));
    else if (len <= 65535) { l2b_push(&f, mb | 126); uint8_t b2[2] = {(uint8_t)(len>>8),(uint8_t)len}; l2b_mem(&f, b2, 2); }
    else { l2b_push(&f, mb | 127); uint8_t b8[8]; l2_w64be(b8, (uint64_t)len); l2b_mem(&f, b8, 8); }
    if (is_cli) {
        uint8_t mk[4] = {0}; rt_csprng(mk, 4); l2b_mem(&f, mk, 4);
        for (size_t i = 0; i < len; i++) l2b_push(&f, pay[i] ^ mk[i & 3]);
    } else l2b_mem(&f, pay, len);
    int ok = l2b_send_all(sock, f.p, f.len);
    rt_scratch_free(f.p); return ok;
}

LumenVal lumen_ws_send_text(LumenVal hv, LumenVal tv) {
    size_t n = 0; const char *s = rt_str_ptr(tv, &n);
    return lumen_bool(l2b_ws_send_frame(lumen_to_int(hv), 1, (const uint8_t *)s, n));
}
LumenVal lumen_ws_send_binary(LumenVal hv, LumenVal dv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(dv, &n);
    int ok = l2b_ws_send_frame(lumen_to_int(hv), 2, d, n);
    rt_scratch_free(d); return lumen_bool(ok);
}
LumenVal lumen_ws_recv(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    LumenSock sock;
    if (!l2b_ws_get(h, &sock, NULL)) return lumen_nil();
    uint8_t h2[2];
    if (!l2b_recv_exact(sock, h2, 2)) return lumen_nil();
    uint8_t op = h2[0] & 0x0fU; int masked = (h2[1] & 0x80U) != 0; size_t plen = h2[1] & 0x7fU;
    if (plen == 126) { uint8_t b2[2]; if (!l2b_recv_exact(sock, b2, 2)) return lumen_nil(); plen = ((size_t)b2[0]<<8)|b2[1]; }
    else if (plen == 127) { uint8_t b8[8]; if (!l2b_recv_exact(sock, b8, 8)) return lumen_nil(); plen = (size_t)l2_r64be(b8); }
    uint8_t mk[4] = {0};
    if (masked && !l2b_recv_exact(sock, mk, 4)) return lumen_nil();
    uint8_t *pay = (uint8_t *)malloc(plen ? plen : 1);
    if (plen > 0 && !l2b_recv_exact(sock, pay, plen)) { free(pay); return lumen_nil(); }
    if (masked) for (size_t i = 0; i < plen; i++) pay[i] ^= mk[i & 3];
    const char *kind = (op==2)?"binary":(op==8)?"close":(op==9)?"ping":(op==10)?"pong":"text";
    LumenVal data = (op == 2) ? l2_bytes_to_list(pay, plen) : lumen_str_new_len((const char *)pay, plen);
    free(pay);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("type"), lumen_str_new(kind));
    lumen_map_set(m, lumen_str_new("data"), data);
    return m;
}
LumenVal lumen_ws_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    LumenSock sock;
    if (l2b_ws_get(h, &sock, NULL)) {
        l2b_ws_send_frame(h, 8, (const uint8_t *)"", 0);
        lumen_lock_acq(&l2b_ws_lock);
        l2b_ws[h].active = 0;
        lumen_lock_rel(&l2b_ws_lock);
        lumen_sock_close(sock);
    }
    return lumen_nil();
}

/* ---- sqlite.* (runtime LoadLibraryA / dlopen) --------------------------- */

typedef int (*L2SqOpen)(const char*, void**);
typedef int (*L2SqClose)(void*);
typedef int (*L2SqExec)(void*, const char*, void*, void*, char**);
typedef int (*L2SqPrep)(void*, const char*, int, void**, const char**);
typedef int (*L2SqStep)(void*);
typedef int (*L2SqColCnt)(void*);
typedef const char* (*L2SqColName)(void*, int);
typedef int (*L2SqColType)(void*, int);
typedef int64_t (*L2SqColI64)(void*, int);
typedef double (*L2SqColF64)(void*, int);
typedef const unsigned char* (*L2SqColTxt)(void*, int);
typedef int (*L2SqFin)(void*);
typedef void (*L2SqFree)(void*);
typedef int (*L2SqBindI64)(void*, int, int64_t);
typedef int (*L2SqBindF64)(void*, int, double);
typedef int (*L2SqBindTxt)(void*, int, const char*, int, void*);
typedef int (*L2SqBindNull)(void*, int);
typedef const char* (*L2SqErrMsg)(void*);
static struct {
    int tried, ok;
    L2SqOpen open; L2SqClose close; L2SqExec exec; L2SqPrep prep; L2SqStep step;
    L2SqColCnt col_cnt; L2SqColName col_name; L2SqColType col_type;
    L2SqColI64 col_i64; L2SqColF64 col_f64; L2SqColTxt col_txt; L2SqFin fin; L2SqFree sfree;
    /* Parameter binding and error text; optional so an old library still
       serves exec/query. */
    L2SqBindI64 bind_i64; L2SqBindF64 bind_f64; L2SqBindTxt bind_txt; L2SqBindNull bind_null;
    L2SqErrMsg errmsg;
} l2b_sq = {0};

static int l2b_load_sqlite(void) {
    if (l2b_sq.tried) return l2b_sq.ok;
    l2b_sq.tried = 1;
#ifdef _WIN32
    /* Windows' own copy first, as the hosted engines do: some other program's
       sqlite3.dll on PATH may be any version or build. */
    HMODULE m = LoadLibraryA("winsqlite3.dll");
    if (!m) m = LoadLibraryA("sqlite3.dll");
    if (!m) return 0;
    #define SQ_SYM(n) (void *)GetProcAddress(m, n)
#else
    void *m = dlopen("libsqlite3.so.0", RTLD_LAZY);
    if (!m) m = dlopen("libsqlite3.so", RTLD_LAZY);
    if (!m) m = dlopen("libsqlite3.dylib", RTLD_LAZY);
    if (!m) return 0;
    #define SQ_SYM(n) dlsym(m, n)
#endif
    l2b_sq.open = (L2SqOpen)SQ_SYM("sqlite3_open");
    l2b_sq.close = (L2SqClose)SQ_SYM("sqlite3_close");
    l2b_sq.exec = (L2SqExec)SQ_SYM("sqlite3_exec");
    l2b_sq.prep = (L2SqPrep)SQ_SYM("sqlite3_prepare_v2");
    l2b_sq.step = (L2SqStep)SQ_SYM("sqlite3_step");
    l2b_sq.col_cnt = (L2SqColCnt)SQ_SYM("sqlite3_column_count");
    l2b_sq.col_name = (L2SqColName)SQ_SYM("sqlite3_column_name");
    l2b_sq.col_type = (L2SqColType)SQ_SYM("sqlite3_column_type");
    l2b_sq.col_i64 = (L2SqColI64)SQ_SYM("sqlite3_column_int64");
    l2b_sq.col_f64 = (L2SqColF64)SQ_SYM("sqlite3_column_double");
    l2b_sq.col_txt = (L2SqColTxt)SQ_SYM("sqlite3_column_text");
    l2b_sq.fin = (L2SqFin)SQ_SYM("sqlite3_finalize");
    l2b_sq.sfree = (L2SqFree)SQ_SYM("sqlite3_free");
    l2b_sq.bind_i64 = (L2SqBindI64)SQ_SYM("sqlite3_bind_int64");
    l2b_sq.bind_f64 = (L2SqBindF64)SQ_SYM("sqlite3_bind_double");
    l2b_sq.bind_txt = (L2SqBindTxt)SQ_SYM("sqlite3_bind_text");
    l2b_sq.bind_null = (L2SqBindNull)SQ_SYM("sqlite3_bind_null");
    l2b_sq.errmsg = (L2SqErrMsg)SQ_SYM("sqlite3_errmsg");
    #undef SQ_SYM
    l2b_sq.ok = (l2b_sq.open && l2b_sq.close && l2b_sq.exec && l2b_sq.prep && l2b_sq.step &&
                 l2b_sq.col_cnt && l2b_sq.col_name && l2b_sq.col_type && l2b_sq.col_i64 &&
                 l2b_sq.col_f64 && l2b_sq.col_txt && l2b_sq.fin && l2b_sq.sfree);
    return l2b_sq.ok;
}
static void **l2b_dbs = NULL; static size_t l2b_dbs_cap = 0;

LumenVal lumen_sqlite_available(void) { return lumen_bool(l2b_load_sqlite()); }
LumenVal lumen_sqlite_open(LumenVal pv) {
    if (!l2b_load_sqlite()) return lumen_from_int(-1);
    void *db = NULL;
    if (l2b_sq.open(lumen_cstr(pv), &db) != 0 || !db) return lumen_from_int(-1);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_dbs_cap; i++) if (!l2b_dbs[i]) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_dbs_cap ? l2b_dbs_cap * 2 : 16;
        l2b_dbs = (void **)realloc(l2b_dbs, nc * sizeof(void *));
        for (size_t i = l2b_dbs_cap; i < nc; i++) l2b_dbs[i] = NULL;
        idx = l2b_dbs_cap ? l2b_dbs_cap : 1; l2b_dbs_cap = nc;
    }
    l2b_dbs[idx] = db; return lumen_from_int((int64_t)idx);
}
LumenVal lumen_sqlite_exec(LumenVal dv, LumenVal sv) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) return lumen_false();
    char *err = NULL;
    int rc = l2b_sq.exec(l2b_dbs[h], lumen_cstr(sv), NULL, NULL, &err);
    if (err) l2b_sq.sfree(err);
    return lumen_bool(rc == 0);
}
/* Collect every result row of a prepared statement as a list of maps, then
   finalize it. */
static LumenVal l2b_sq_rows(void *stmt) {
    int ncols = l2b_sq.col_cnt(stmt);
    LumenVal rows = lumen_list_new(0);
    while (l2b_sq.step(stmt) == 100) {
        LumenVal row = lumen_map_new();
        for (int c = 0; c < ncols; c++) {
            const char *cn = l2b_sq.col_name(stmt, c);
            int ty = l2b_sq.col_type(stmt, c);
            LumenVal val = lumen_nil();
            if (ty == 1) val = lumen_from_int(l2b_sq.col_i64(stmt, c));
            else if (ty == 2) val = lumen_from_double(l2b_sq.col_f64(stmt, c));
            else if (ty == 3 || ty == 4) { const char *t = (const char *)l2b_sq.col_txt(stmt, c); if (t) val = lumen_str_new(t); }
            lumen_map_set(row, lumen_str_new(cn ? cn : ""), val);
        }
        lumen_list_push(rows, row);
    }
    l2b_sq.fin(stmt);
    return rows;
}
LumenVal lumen_sqlite_query(LumenVal dv, LumenVal sv) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) lumen_die("sqlite.query: unavailable or invalid handle");
    void *stmt = NULL;
    if (l2b_sq.prep(l2b_dbs[h], lumen_cstr(sv), -1, &stmt, NULL) != 0 || !stmt) lumen_die("sqlite.query: prepare failed");
    return l2b_sq_rows(stmt);
}

/* Prepare `sql` and bind `params` (a list) to its `?` placeholders in order.
   Values are passed to SQLite as data, never spliced into the SQL text, so a
   parameter cannot change the statement. Returns NULL with a message in
   *err (static or library-owned) on failure. */
static void *l2b_sq_prepare_bound(void *db, LumenVal sv, LumenVal params, const char **err) {
    if (!l2b_sq.bind_i64 || !l2b_sq.bind_f64 || !l2b_sq.bind_txt || !l2b_sq.bind_null) {
        *err = "sqlite library has no parameter binding";
        return NULL;
    }
    if (obj_kind(params) != OBJ_LIST) { *err = "params must be a list"; return NULL; }
    void *stmt = NULL;
    if (l2b_sq.prep(db, lumen_cstr(sv), -1, &stmt, NULL) != 0 || !stmt) {
        *err = l2b_sq.errmsg ? l2b_sq.errmsg(db) : "prepare failed";
        return NULL;
    }
    LumenList *l = (LumenList *)unbox_ptr(params);
    for (size_t i = 0; i < l->len; i++) {
        LumenVal v = l->items[i];
        int idx = (int)i + 1, rc;
        if (lumen_is_nil(v)) rc = l2b_sq.bind_null(stmt, idx);
        else if (lumen_is_bool(v)) rc = l2b_sq.bind_i64(stmt, idx, (v & 1) ? 1 : 0);
        else if (is_int(v)) rc = l2b_sq.bind_i64(stmt, idx, lumen_to_int(v));
        else if (!is_boxed(v)) rc = l2b_sq.bind_f64(stmt, idx, lumen_to_double(v));
        else if (obj_kind(v) == OBJ_STR) {
            LumenStr *st = (LumenStr *)unbox_ptr(v);
            /* (void *)-1 is SQLITE_TRANSIENT: SQLite copies the bytes. */
            rc = l2b_sq.bind_txt(stmt, idx, st->data, (int)st->len, (void *)(intptr_t)-1);
        } else {
            l2b_sq.fin(stmt);
            *err = "params may hold only int, float, str, bool or nil";
            return NULL;
        }
        if (rc != 0) {
            *err = l2b_sq.errmsg ? l2b_sq.errmsg(db) : "bind failed";
            l2b_sq.fin(stmt);
            return NULL;
        }
    }
    return stmt;
}
LumenVal lumen_sqlite_query_params(LumenVal dv, LumenVal sv, LumenVal params) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) lumen_die("sqlite.query_params: unavailable or invalid handle");
    const char *err = NULL;
    void *stmt = l2b_sq_prepare_bound(l2b_dbs[h], sv, params, &err);
    if (!stmt) {
        char msg[512];
        snprintf(msg, sizeof msg, "sqlite.query_params: %s", err ? err : "failed");
        lumen_die(msg);
    }
    return l2b_sq_rows(stmt);
}
LumenVal lumen_sqlite_exec_params(LumenVal dv, LumenVal sv, LumenVal params) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) return lumen_false();
    const char *err = NULL;
    void *stmt = l2b_sq_prepare_bound(l2b_dbs[h], sv, params, &err);
    if (!stmt) return lumen_false();
    int rc;
    while ((rc = l2b_sq.step(stmt)) == 100) {}
    l2b_sq.fin(stmt);
    return lumen_bool(rc == 101); /* SQLITE_DONE */
}
LumenVal lumen_sqlite_error(LumenVal dv) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || !l2b_sq.errmsg || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h])
        return lumen_str_new("");
    const char *m = l2b_sq.errmsg(l2b_dbs[h]);
    return lumen_str_new(m ? m : "");
}
LumenVal lumen_sqlite_close(LumenVal dv) {
    int64_t h = lumen_to_int(dv);
    if (l2b_load_sqlite() && h > 0 && (size_t)h < l2b_dbs_cap && l2b_dbs[h]) {
        l2b_sq.close(l2b_dbs[h]); l2b_dbs[h] = NULL;
    }
    return lumen_nil();
}

/* ========================================================================= */
/* Wave L.2c: tensor.nd_* N-D multi-dtype autograd engine                    */
/* ========================================================================= */

typedef enum {
    L2C_F32 = 0, L2C_F64 = 1, L2C_I32 = 2, L2C_I64 = 3, L2C_F16 = 4, L2C_BF16 = 5
} L2CDType;

typedef enum {
    OP_LEAF = 0, OP_ADD, OP_SUB, OP_MUL, OP_DIV, OP_EXP, OP_LOG,
    OP_RELU, OP_SOFTMAX, OP_SUM, OP_MEAN, OP_MATMUL,
    OP_RESHAPE, OP_TRANSPOSE, OP_SLICE, OP_CAST
} L2CTapeOp;

typedef struct {
    int active;
    size_t ndim;
    size_t *shape;
    L2CDType dtype;
    size_t numel;
    double *data;
    int requires_grad;
    double *grad;
    int has_grad;
    L2CTapeOp op;
    int64_t p0, p1;
    size_t *axes;
    size_t slice_dim, slice_start;
} L2CNdTensor;

static L2CNdTensor *l2c_tab = NULL;
static size_t l2c_cap = 0, l2c_len = 1;

static int l2c_parse_dtype(const char *s, L2CDType *out) {
    if (!strcmp(s, "f32")) { *out = L2C_F32; return 1; }
    if (!strcmp(s, "f64")) { *out = L2C_F64; return 1; }
    if (!strcmp(s, "i32")) { *out = L2C_I32; return 1; }
    if (!strcmp(s, "i64")) { *out = L2C_I64; return 1; }
    if (!strcmp(s, "f16")) { *out = L2C_F16; return 1; }
    if (!strcmp(s, "bf16")) { *out = L2C_BF16; return 1; }
    return 0;
}
static const char *l2c_dtype_name(L2CDType dt) {
    switch (dt) {
        case L2C_F32: return "f32"; case L2C_F64: return "f64";
        case L2C_I32: return "i32"; case L2C_I64: return "i64";
        case L2C_F16: return "f16"; case L2C_BF16: return "bf16";
    }
    return "f64";
}
static int l2c_dtype_is_int(L2CDType dt) { return dt == L2C_I32 || dt == L2C_I64; }
static int l2c_dtype_rank(L2CDType dt) {
    switch (dt) {
        case L2C_F64: return 5; case L2C_F32: return 4; case L2C_F16: return 3;
        case L2C_BF16: return 2; case L2C_I64: return 1; case L2C_I32: return 0;
    }
    return 5;
}
static L2CDType l2c_promote(L2CDType a, L2CDType b) {
    return l2c_dtype_rank(a) >= l2c_dtype_rank(b) ? a : b;
}

static uint16_t l2c_f64_to_f16(double v) {
    float x = (float)v; uint32_t b = 0; memcpy(&b, &x, 4);
    uint16_t sign = (uint16_t)((b >> 16) & 0x8000U);
    int32_t exp = (int32_t)((b >> 23) & 0xffU);
    uint32_t mant = b & 0x7fffffU;
    if (exp == 255) {
        if (mant == 0) return (uint16_t)(sign | 0x7c00U);
        return (uint16_t)(sign | 0x7e00U | (uint16_t)(mant >> 13));
    }
    int32_t hexp = exp - 127 + 15;
    if (hexp >= 31) return (uint16_t)(sign | 0x7c00U);
    if (hexp <= 0) {
        if (hexp < -10) return sign;
        uint32_t m = (mant | 0x800000U) >> (1 - hexp + 13);
        return (uint16_t)(sign | (uint16_t)m);
    }
    uint32_t hm = (mant + 0x1000U) >> 13;
    if (hm >= 0x400U) {
        int32_t ne = hexp + 1;
        return (ne >= 31) ? (uint16_t)(sign | 0x7c00U) : (uint16_t)(sign | ((uint16_t)ne << 10));
    }
    return (uint16_t)(sign | ((uint16_t)hexp << 10) | (uint16_t)hm);
}
static double l2c_f16_to_f64(uint16_t h) {
    uint32_t sign = ((uint32_t)h & 0x8000U) << 16;
    uint32_t exp = (h >> 10) & 0x1fU, mant = h & 0x3ffU, bits;
    if (exp == 0) {
        if (mant == 0) bits = sign;
        else {
            uint32_t m = mant, e = 127 - 14;
            while ((m & 0x400U) == 0) { m <<= 1; e--; }
            bits = sign | (e << 23) | ((m & 0x3ffU) << 13);
        }
    } else if (exp == 31) {
        bits = sign | 0x7f800000U | (mant << 13);
    } else {
        bits = sign | ((exp - 15 + 127) << 23) | (mant << 13);
    }
    float f = 0; memcpy(&f, &bits, 4); return (double)f;
}
static uint16_t l2c_f64_to_bf16(double v) {
    float x = (float)v; uint32_t b = 0; memcpy(&b, &x, 4);
    if ((b & 0x7fffffffU) > 0x7f800000U) return (uint16_t)((b >> 16) | 0x0040U);
    uint32_t lsb = (b >> 16) & 1U;
    return (uint16_t)((b + 0x7fffU + lsb) >> 16);
}
static double l2c_bf16_to_f64(uint16_t bf) {
    uint32_t bits = (uint32_t)bf << 16; float f = 0; memcpy(&f, &bits, 4); return (double)f;
}
static double l2c_quantize(L2CDType dt, double v) {
    switch (dt) {
        case L2C_F64: return v;
        case L2C_F32: return (double)(float)v;
        case L2C_I32: return (double)(int32_t)v;
        case L2C_I64: return (double)(int64_t)v;
        case L2C_F16: return l2c_f16_to_f64(l2c_f64_to_f16(v));
        case L2C_BF16: return l2c_bf16_to_f64(l2c_f64_to_bf16(v));
    }
    return v;
}

static size_t l2c_shape_numel(const size_t *sh, size_t nd) {
    size_t p = 1; for (size_t i = 0; i < nd; i++) p *= sh[i]; return p;
}
static void l2c_strides(const size_t *sh, size_t nd, size_t *st) {
    if (nd == 0) return;
    st[nd - 1] = 1;
    for (size_t i = nd - 1; i > 0; i--) st[i - 1] = st[i] * sh[i];
}
static size_t *l2c_parse_shape(LumenVal lv, size_t *out_nd, const char *who) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die(who);
    LumenList *l = (LumenList *)unbox_ptr(lv);
    *out_nd = l->len;
    size_t *sh = (size_t *)malloc((l->len ? l->len : 1) * sizeof(size_t));
    for (size_t i = 0; i < l->len; i++) {
        int64_t d = lumen_to_int(l->items[i]);
        if (d < 0) { free(sh); lumen_die("tensor.nd: negative dimension"); }
        sh[i] = (size_t)d;
    }
    return sh;
}
static int64_t l2c_alloc(size_t nd, const size_t *sh, L2CDType dt, size_t numel, double *data, int rg, L2CTapeOp op, int64_t p0, int64_t p1) {
    if (l2c_len >= l2c_cap) {
        size_t nc = l2c_cap ? l2c_cap * 2 : 64;
        l2c_tab = (L2CNdTensor *)realloc(l2c_tab, nc * sizeof(L2CNdTensor));
        if (l2c_cap == 0) memset(&l2c_tab[0], 0, sizeof(L2CNdTensor));
        l2c_cap = nc;
    }
    int64_t id = (int64_t)l2c_len++;
    L2CNdTensor *t = &l2c_tab[id];
    memset(t, 0, sizeof *t);
    t->active = 1; t->ndim = nd; t->dtype = dt; t->numel = numel; t->requires_grad = rg; t->op = op; t->p0 = p0; t->p1 = p1;
    t->shape = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    if (nd) memcpy(t->shape, sh, nd * sizeof(size_t));
    t->data = data;
    return id;
}
static L2CNdTensor *l2c_get(int64_t h, const char *who) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active) lumen_die(who);
    return &l2c_tab[h];
}

static size_t *l2c_broadcast_shape(const size_t *a, size_t na, const size_t *b, size_t nb, size_t *out_nd, const char *who) {
    size_t nd = na > nb ? na : nb;
    *out_nd = nd;
    size_t *out = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    for (size_t k = 0; k < nd; k++) {
        size_t da = (k + na >= nd) ? a[k + na - nd] : 1;
        size_t db = (k + nb >= nd) ? b[k + nb - nd] : 1;
        if (da != db && da != 1 && db != 1) { free(out); lumen_die(who); }
        out[k] = (da == 0 || db == 0) ? 0 : (da > db ? da : db);
    }
    return out;
}

static void l2c_bcast_pair(const size_t *osh, size_t ond, const size_t *ash, size_t na, const size_t *bsh, size_t nb, size_t *ia_out, size_t *ib_out) {
    size_t n = l2c_shape_numel(osh, ond);
    size_t *pa = (size_t *)malloc((ond ? ond : 1) * sizeof(size_t));
    size_t *pb = (size_t *)malloc((ond ? ond : 1) * sizeof(size_t));
    size_t *sa = (size_t *)malloc((ond ? ond : 1) * sizeof(size_t));
    size_t *sb = (size_t *)malloc((ond ? ond : 1) * sizeof(size_t));
    size_t *so = (size_t *)malloc((ond ? ond : 1) * sizeof(size_t));
    for (size_t k = 0; k < ond; k++) {
        pa[k] = (k + na >= ond) ? ash[k + na - ond] : 1;
        pb[k] = (k + nb >= ond) ? bsh[k + nb - ond] : 1;
    }
    l2c_strides(pa, ond, sa); l2c_strides(pb, ond, sb); l2c_strides(osh, ond, so);
    for (size_t flat = 0; flat < n; flat++) {
        size_t rem = flat, ia = 0, ib = 0;
        for (size_t k = 0; k < ond; k++) {
            size_t coord = so[k] ? (rem / so[k]) : 0;
            rem = so[k] ? (rem % so[k]) : 0;
            if (pa[k] > 1) ia += coord * sa[k];
            if (pb[k] > 1) ib += coord * sb[k];
        }
        ia_out[flat] = ia; ib_out[flat] = ib;
    }
    free(pa); free(pb); free(sa); free(sb); free(so);
}

LumenVal lumen_tensor_nd_zeros(LumenVal sv, LumenVal dv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_zeros");
    L2CDType dt; if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) { free(sh); lumen_die("tensor.nd_zeros: unknown dtype"); }
    size_t n = l2c_shape_numel(sh, nd);
    double *data = (double *)calloc(n ? n : 1, sizeof(double));
    int64_t id = l2c_alloc(nd, sh, dt, n, data, 0, OP_LEAF, 0, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_ones(LumenVal sv, LumenVal dv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_ones");
    L2CDType dt; if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) { free(sh); lumen_die("tensor.nd_ones: unknown dtype"); }
    size_t n = l2c_shape_numel(sh, nd); double one = l2c_quantize(dt, 1.0);
    double *data = (double *)malloc((n ? n : 1) * sizeof(double));
    for (size_t i = 0; i < n; i++) data[i] = one;
    int64_t id = l2c_alloc(nd, sh, dt, n, data, 0, OP_LEAF, 0, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_from_list(LumenVal sv, LumenVal dv, LumenVal vv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_from_list");
    L2CDType dt; if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) { free(sh); lumen_die("tensor.nd_from_list: unknown dtype"); }
    if (!lumen_is_ptr(vv) || obj_kind(vv) != OBJ_LIST) { free(sh); lumen_die("tensor.nd_from_list: expected list"); }
    LumenList *vs = (LumenList *)unbox_ptr(vv);
    size_t n = l2c_shape_numel(sh, nd);
    if (vs->len != n) { free(sh); lumen_die("tensor.nd_from_list: element count mismatch"); }
    double *data = (double *)malloc((n ? n : 1) * sizeof(double));
    for (size_t i = 0; i < n; i++) data[i] = l2c_quantize(dt, as_num(vs->items[i]));
    int64_t id = l2c_alloc(nd, sh, dt, n, data, 0, OP_LEAF, 0, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_shape(LumenVal hv) {
    L2CNdTensor *t = l2c_get(lumen_to_int(hv), "tensor.nd_shape");
    LumenVal lst = lumen_list_new((int64_t)t->ndim);
    for (size_t i = 0; i < t->ndim; i++) lumen_list_push(lst, lumen_from_int((int64_t)t->shape[i]));
    return lst;
}
LumenVal lumen_tensor_nd_ndim(LumenVal hv) { return lumen_from_int((int64_t)l2c_get(lumen_to_int(hv), "tensor.nd_ndim")->ndim); }
LumenVal lumen_tensor_nd_dtype(LumenVal hv) { return lumen_str_new(l2c_dtype_name(l2c_get(lumen_to_int(hv), "tensor.nd_dtype")->dtype)); }
LumenVal lumen_tensor_nd_numel(LumenVal hv) { return lumen_from_int((int64_t)l2c_get(lumen_to_int(hv), "tensor.nd_numel")->numel); }
LumenVal lumen_tensor_nd_to_list(LumenVal hv) {
    L2CNdTensor *t = l2c_get(lumen_to_int(hv), "tensor.nd_to_list");
    LumenVal lst = lumen_list_new((int64_t)t->numel);
    int is_int_dt = l2c_dtype_is_int(t->dtype);
    for (size_t i = 0; i < t->numel; i++) lumen_list_push(lst, is_int_dt ? lumen_from_int((int64_t)t->data[i]) : lumen_from_double(t->data[i]));
    return lst;
}
LumenVal lumen_tensor_nd_free(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    if (h > 0 && (size_t)h < l2c_len && l2c_tab[h].active) {
        free(l2c_tab[h].shape); free(l2c_tab[h].data); free(l2c_tab[h].grad); free(l2c_tab[h].axes);
        l2c_tab[h].active = 0;
    }
    return lumen_nil();
}

LumenVal lumen_tensor_nd_reshape(LumenVal hv, LumenVal sv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_reshape");
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_reshape");
    if (l2c_shape_numel(sh, nd) != t->numel) { free(sh); lumen_die("tensor.nd_reshape: numel mismatch"); }
    double *data = (double *)malloc((t->numel ? t->numel : 1) * sizeof(double));
    if (t->numel) memcpy(data, t->data, t->numel * sizeof(double));
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, sh, t->dtype, t->numel, data, rg, rg ? OP_RESHAPE : OP_LEAF, h, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_transpose(LumenVal hv, LumenVal av) {
    int64_t h = lumen_to_int(hv);
    size_t axn = 0; size_t *axes = l2c_parse_shape(av, &axn, "tensor.nd_transpose");
    L2CNdTensor *t = l2c_get(h, "tensor.nd_transpose");
    size_t nd = t->ndim;
    if (axn == 0) {
        free(axes); axes = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
        for (size_t i = 0; i < nd; i++) axes[i] = nd - 1 - i;
    } else if (axn != nd) { free(axes); lumen_die("tensor.nd_transpose: axes length mismatch"); }
    size_t *osh = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ist = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ost = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    for (size_t k = 0; k < nd; k++) {
        if (axes[k] >= nd) { free(osh); free(ist); free(ost); free(axes); lumen_die("tensor.nd_transpose: invalid axis"); }
        osh[k] = t->shape[axes[k]];
    }
    l2c_strides(t->shape, nd, ist); l2c_strides(osh, nd, ost);
    double *data = (double *)malloc((t->numel ? t->numel : 1) * sizeof(double));
    for (size_t flat = 0; flat < t->numel; flat++) {
        size_t rem = flat, ii = 0;
        for (size_t k = 0; k < nd; k++) {
            size_t c = ost[k] ? (rem / ost[k]) : 0; rem = ost[k] ? (rem % ost[k]) : 0;
            ii += c * ist[axes[k]];
        }
        data[flat] = t->data[ii];
    }
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, osh, t->dtype, t->numel, data, rg, rg ? OP_TRANSPOSE : OP_LEAF, h, 0);
    if (rg) l2c_tab[id].axes = axes; else free(axes);
    free(osh); free(ist); free(ost);
    return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_slice(LumenVal hv, LumenVal dv, LumenVal sv, LumenVal ev) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_slice");
    int64_t di = lumen_to_int(dv), si = lumen_to_int(sv), ei = lumen_to_int(ev);
    if (di < 0 || (size_t)di >= t->ndim) lumen_die("tensor.nd_slice: dim out of range");
    size_t dim = (size_t)di, dlen = t->shape[dim];
    size_t s = (si < 0) ? 0 : ((size_t)si > dlen ? dlen : (size_t)si);
    size_t e = (ei < (int64_t)s) ? s : ((size_t)ei > dlen ? dlen : (size_t)ei);
    size_t nd = t->ndim;
    size_t *osh = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    memcpy(osh, t->shape, nd * sizeof(size_t)); osh[dim] = e - s;
    size_t n = l2c_shape_numel(osh, nd);
    size_t *ist = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ost = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    l2c_strides(t->shape, nd, ist); l2c_strides(osh, nd, ost);
    double *data = (double *)malloc((n ? n : 1) * sizeof(double));
    for (size_t flat = 0; flat < n; flat++) {
        size_t rem = flat, ii = 0;
        for (size_t k = 0; k < nd; k++) {
            size_t c = ost[k] ? (rem / ost[k]) : 0; rem = ost[k] ? (rem % ost[k]) : 0;
            if (k == dim) c += s;
            ii += c * ist[k];
        }
        data[flat] = t->data[ii];
    }
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, osh, t->dtype, n, data, rg, rg ? OP_SLICE : OP_LEAF, h, 0);
    if (rg) { l2c_tab[id].slice_dim = dim; l2c_tab[id].slice_start = s; }
    free(osh); free(ist); free(ost); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_cast(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv); L2CDType dt;
    if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) lumen_die("tensor.nd_cast: unknown dtype");
    L2CNdTensor *t = l2c_get(h, "tensor.nd_cast");
    double *data = (double *)malloc((t->numel ? t->numel : 1) * sizeof(double));
    for (size_t i = 0; i < t->numel; i++) data[i] = l2c_quantize(dt, t->data[i]);
    int rg = t->requires_grad && !l2c_dtype_is_int(dt);
    size_t nd = t->ndim; size_t *sh = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    if (nd) memcpy(sh, t->shape, nd * sizeof(size_t));
    int64_t id = l2c_alloc(nd, sh, dt, t->numel, data, rg, rg ? OP_CAST : OP_LEAF, h, 0);
    free(sh); return lumen_from_int(id);
}

static LumenVal l2c_binop_impl(L2CTapeOp op, LumenVal av, LumenVal bv) {
    int64_t ah = lumen_to_int(av), bh = lumen_to_int(bv);
    L2CNdTensor *ta = l2c_get(ah, "tensor.nd_binop"), *tb = l2c_get(bh, "tensor.nd_binop");
    size_t ond = 0; size_t *osh = l2c_broadcast_shape(ta->shape, ta->ndim, tb->shape, tb->ndim, &ond, "tensor.nd: broadcast mismatch");
    L2CDType dt = l2c_promote(ta->dtype, tb->dtype);
    size_t n = l2c_shape_numel(osh, ond);
    size_t *ia = (size_t *)malloc((n ? n : 1) * sizeof(size_t));
    size_t *ib = (size_t *)malloc((n ? n : 1) * sizeof(size_t));
    l2c_bcast_pair(osh, ond, ta->shape, ta->ndim, tb->shape, tb->ndim, ia, ib);
    double *data = (double *)malloc((n ? n : 1) * sizeof(double));
    for (size_t i = 0; i < n; i++) {
        double x = ta->data[ia[i]], y = tb->data[ib[i]], r = 0;
        if (op == OP_ADD) r = x + y;
        else if (op == OP_SUB) r = x - y;
        else if (op == OP_MUL) r = x * y;
        else r = x / y;
        data[i] = l2c_quantize(dt, r);
    }
    int rg = ta->requires_grad || tb->requires_grad;
    int64_t id = l2c_alloc(ond, osh, dt, n, data, rg, rg ? op : OP_LEAF, ah, bh);
    free(osh); free(ia); free(ib); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_add(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_ADD, a, b); }
LumenVal lumen_tensor_nd_sub(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_SUB, a, b); }
LumenVal lumen_tensor_nd_mul(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_MUL, a, b); }
LumenVal lumen_tensor_nd_div(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_DIV, a, b); }

static LumenVal l2c_unary_impl(L2CTapeOp op, LumenVal hv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_unary");
    L2CDType dt = (l2c_dtype_is_int(t->dtype) && (op == OP_EXP || op == OP_LOG)) ? L2C_F64 : t->dtype;
    double *data = (double *)malloc((t->numel ? t->numel : 1) * sizeof(double));
    if (op == OP_EXP) for (size_t i = 0; i < t->numel; i++) data[i] = l2c_quantize(dt, exp(t->data[i]));
    else if (op == OP_LOG) for (size_t i = 0; i < t->numel; i++) data[i] = l2c_quantize(dt, log(t->data[i]));
    else if (op == OP_RELU) for (size_t i = 0; i < t->numel; i++) data[i] = t->data[i] > 0.0 ? l2c_quantize(dt, t->data[i]) : 0.0;
    else {
        size_t last = (t->ndim > 0 && t->shape[t->ndim - 1] > 0) ? t->shape[t->ndim - 1] : 1;
        size_t rows = last ? (t->numel / last) : 0;
        for (size_t r = 0; r < rows; r++) {
            double mx = t->data[r * last], s = 0.0;
            for (size_t j = 1; j < last; j++) if (t->data[r * last + j] > mx) mx = t->data[r * last + j];
            for (size_t j = 0; j < last; j++) { data[r * last + j] = exp(t->data[r * last + j] - mx); s += data[r * last + j]; }
            for (size_t j = 0; j < last; j++) data[r * last + j] = l2c_quantize(dt, data[r * last + j] / s);
        }
    }
    int rg = t->requires_grad;
    size_t nd = t->ndim; size_t *sh = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
    if (nd) memcpy(sh, t->shape, nd * sizeof(size_t));
    int64_t id = l2c_alloc(nd, sh, dt, t->numel, data, rg, rg ? op : OP_LEAF, h, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_exp(LumenVal h) { return l2c_unary_impl(OP_EXP, h); }
LumenVal lumen_tensor_nd_log(LumenVal h) { return l2c_unary_impl(OP_LOG, h); }
LumenVal lumen_tensor_nd_relu(LumenVal h) { return l2c_unary_impl(OP_RELU, h); }
LumenVal lumen_tensor_nd_softmax(LumenVal h) { return l2c_unary_impl(OP_SOFTMAX, h); }

static LumenVal l2c_reduce_impl(L2CTapeOp op, LumenVal hv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_reduce");
    double s = 0.0; for (size_t i = 0; i < t->numel; i++) s += t->data[i];
    if (op == OP_MEAN && t->numel > 0) s /= (double)t->numel;
    L2CDType dt = l2c_dtype_is_int(t->dtype) ? L2C_F64 : t->dtype;
    double *data = (double *)malloc(sizeof(double)); data[0] = l2c_quantize(dt, s);
    int rg = t->requires_grad; size_t sh = 0;
    return lumen_from_int(l2c_alloc(0, &sh, dt, 1, data, rg, rg ? op : OP_LEAF, h, 0));
}
LumenVal lumen_tensor_nd_sum(LumenVal h) { return l2c_reduce_impl(OP_SUM, h); }
LumenVal lumen_tensor_nd_mean(LumenVal h) { return l2c_reduce_impl(OP_MEAN, h); }

typedef struct {
    const double *a, *b;
    double *out;
    size_t k, n;
    L2CDType dt;
} L2CMatmulJob;

/* Rows [lo, hi) of out = a * b, i-p-j order: the inner loop walks a row of B
   and of the output contiguously (cache-friendly, vectorizable) instead of a
   column of B. Each element still sums its products in ascending p, so
   results are bit-identical to the old i-j-p loop. `out` starts zeroed. */
static void l2c_matmul_rows(int64_t lo, int64_t hi, void *ctx) {
    const L2CMatmulJob *jb = (const L2CMatmulJob *)ctx;
    size_t k = jb->k, n = jb->n;
    for (int64_t i = lo; i < hi; i++) {
        double *restrict row = jb->out + (size_t)i * n;
        for (size_t p = 0; p < k; p++) {
            double a = jb->a[(size_t)i * k + p];
            const double *restrict brow = jb->b + p * n;
            for (size_t j = 0; j < n; j++) row[j] += a * brow[j];
        }
        for (size_t j = 0; j < n; j++) row[j] = l2c_quantize(jb->dt, row[j]);
    }
}

LumenVal lumen_tensor_nd_matmul(LumenVal av, LumenVal bv) {
    int64_t ah = lumen_to_int(av), bh = lumen_to_int(bv);
    L2CNdTensor *ta = l2c_get(ah, "tensor.nd_matmul"), *tb = l2c_get(bh, "tensor.nd_matmul");
    if (ta->ndim < 2 || tb->ndim < 2) lumen_die("tensor.nd_matmul: both operands must be at least 2-D");
    size_t m = ta->shape[ta->ndim - 2], k = ta->shape[ta->ndim - 1], kb = tb->shape[tb->ndim - 2], n = tb->shape[tb->ndim - 1];
    if (k != kb) lumen_die("tensor.nd_matmul: inner dim mismatch");
    size_t bnd = 0;
    size_t *bsh = l2c_broadcast_shape(ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, &bnd, "tensor.nd_matmul: batch mismatch");
    size_t bn = l2c_shape_numel(bsh, bnd);
    size_t *ia = (size_t *)malloc((bn ? bn : 1) * sizeof(size_t));
    size_t *ib = (size_t *)malloc((bn ? bn : 1) * sizeof(size_t));
    l2c_bcast_pair(bsh, bnd, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, ia, ib);
    L2CDType dt = l2c_promote(ta->dtype, tb->dtype);
    double *data = (double *)calloc((bn * m * n ? bn * m * n : 1), sizeof(double));
    if (!data) lumen_die("tensor.nd_matmul: out of memory");
    for (size_t bi = 0; bi < bn; bi++) {
        size_t aoff = ia[bi] * m * k, boff = ib[bi] * k * n, ooff = bi * m * n;
        L2CMatmulJob job = { ta->data + aoff, tb->data + boff, data + ooff, k, n, dt };
        /* Rows are independent, so large products split them across the
           runtime's worker pool; each row is computed exactly as in the
           serial loop, so the result does not depend on the thread count. */
        if ((double)m * (double)n * (double)k >= 2097152.0 && m > 1)
            lumen_raw_parallel_for(0, (int64_t)m, (void *)l2c_matmul_rows, &job);
        else
            l2c_matmul_rows(0, (int64_t)m, &job);
    }
    size_t ond = bnd + 2;
    size_t *osh = (size_t *)malloc(ond * sizeof(size_t));
    if (bnd) memcpy(osh, bsh, bnd * sizeof(size_t));
    osh[bnd] = m; osh[bnd + 1] = n;
    int rg = ta->requires_grad || tb->requires_grad;
    int64_t id = l2c_alloc(ond, osh, dt, bn * m * n, data, rg, rg ? OP_MATMUL : OP_LEAF, ah, bh);
    free(osh); free(bsh); free(ia); free(ib); return lumen_from_int(id);
}

LumenVal lumen_tensor_nd_set_requires_grad(LumenVal hv, LumenVal fv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_set_requires_grad");
    t->requires_grad = lumen_is_bool(fv) ? (int)(fv & 1) : (lumen_to_int(fv) != 0);
    return lumen_from_int(h);
}
LumenVal lumen_tensor_nd_requires_grad(LumenVal hv) {
    return lumen_bool(l2c_get(lumen_to_int(hv), "tensor.nd_requires_grad")->requires_grad);
}
LumenVal lumen_tensor_nd_zero_grad(LumenVal hv) {
    L2CNdTensor *t = l2c_get(lumen_to_int(hv), "tensor.nd_zero_grad");
    free(t->grad); t->grad = NULL; t->has_grad = 0;
    return lumen_nil();
}
LumenVal lumen_tensor_nd_grad(LumenVal hv) {
    L2CNdTensor *t = l2c_get(lumen_to_int(hv), "tensor.nd_grad");
    if (!t->has_grad || !t->grad) return lumen_nil();
    L2CDType gd = l2c_dtype_is_int(t->dtype) ? L2C_F64 : t->dtype;
    double *data = (double *)malloc((t->numel ? t->numel : 1) * sizeof(double));
    if (t->numel) memcpy(data, t->grad, t->numel * sizeof(double));
    return lumen_from_int(l2c_alloc(t->ndim, t->shape, gd, t->numel, data, 0, OP_LEAF, 0, 0));
}

static void l2c_add_grad(int64_t h, const double *d) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active || !l2c_tab[h].requires_grad) return;
    L2CNdTensor *t = &l2c_tab[h];
    if (!t->has_grad) { t->grad = (double *)calloc(t->numel ? t->numel : 1, sizeof(double)); t->has_grad = 1; }
    for (size_t i = 0; i < t->numel; i++) t->grad[i] += d[i];
}
static void l2c_dfs(int64_t h, uint8_t *vis, int64_t *topo, size_t *tn) {
    if (h <= 0 || (size_t)h >= l2c_len || vis[h] || !l2c_tab[h].active) return;
    vis[h] = 1;
    L2CNdTensor *t = &l2c_tab[h];
    if (t->p0 > 0) l2c_dfs(t->p0, vis, topo, tn);
    if (t->p1 > 0) l2c_dfs(t->p1, vis, topo, tn);
    topo[(*tn)++] = h;
}
LumenVal lumen_tensor_nd_backward(LumenVal hv) {
    int64_t lh = lumen_to_int(hv); L2CNdTensor *loss = l2c_get(lh, "tensor.nd_backward");
    free(loss->grad); loss->grad = (double *)malloc((loss->numel ? loss->numel : 1) * sizeof(double));
    for (size_t i = 0; i < loss->numel; i++) loss->grad[i] = 1.0;
    loss->has_grad = 1;
    uint8_t *vis = (uint8_t *)calloc(l2c_len, 1);
    int64_t *topo = (int64_t *)malloc(l2c_len * sizeof(int64_t));
    size_t tn = 0; l2c_dfs(lh, vis, topo, &tn); free(vis);
    for (size_t ti = tn; ti > 0; ti--) {
        L2CNdTensor *node = &l2c_tab[topo[ti - 1]];
        if (!node->has_grad || !node->grad) continue;
        const double *dout = node->grad;
        if (node->op == OP_ADD || node->op == OP_SUB || node->op == OP_MUL || node->op == OP_DIV) {
            L2CNdTensor *ta = &l2c_tab[node->p0], *tb = &l2c_tab[node->p1];
            size_t *ia = (size_t *)malloc((node->numel ? node->numel : 1) * sizeof(size_t));
            size_t *ib = (size_t *)malloc((node->numel ? node->numel : 1) * sizeof(size_t));
            l2c_bcast_pair(node->shape, node->ndim, ta->shape, ta->ndim, tb->shape, tb->ndim, ia, ib);
            double *ga = (double *)calloc(ta->numel ? ta->numel : 1, sizeof(double));
            double *gb = (double *)calloc(tb->numel ? tb->numel : 1, sizeof(double));
            for (size_t i = 0; i < node->numel; i++) {
                double dy = dout[i];
                if (node->op == OP_ADD) { ga[ia[i]] += dy; gb[ib[i]] += dy; }
                else if (node->op == OP_SUB) { ga[ia[i]] += dy; gb[ib[i]] -= dy; }
                else if (node->op == OP_MUL) { ga[ia[i]] += dy * tb->data[ib[i]]; gb[ib[i]] += dy * ta->data[ia[i]]; }
                else { double y = tb->data[ib[i]]; ga[ia[i]] += dy / y; gb[ib[i]] -= dy * ta->data[ia[i]] / (y * y); }
            }
            l2c_add_grad(node->p0, ga); l2c_add_grad(node->p1, gb);
            free(ga); free(gb); free(ia); free(ib);
        } else if (node->op == OP_EXP || node->op == OP_LOG || node->op == OP_RELU) {
            L2CNdTensor *tx = &l2c_tab[node->p0];
            double *d = (double *)malloc((node->numel ? node->numel : 1) * sizeof(double));
            for (size_t i = 0; i < node->numel; i++) {
                if (node->op == OP_EXP) d[i] = dout[i] * node->data[i];
                else if (node->op == OP_LOG) d[i] = dout[i] / tx->data[i];
                else d[i] = tx->data[i] > 0.0 ? dout[i] : 0.0;
            }
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_SOFTMAX) {
            size_t last = (node->ndim > 0 && node->shape[node->ndim - 1] > 0) ? node->shape[node->ndim - 1] : 1;
            size_t rows = last ? (node->numel / last) : 0;
            double *d = (double *)malloc((node->numel ? node->numel : 1) * sizeof(double));
            for (size_t r = 0; r < rows; r++) {
                double dot = 0.0;
                for (size_t j = 0; j < last; j++) dot += node->data[r * last + j] * dout[r * last + j];
                for (size_t j = 0; j < last; j++) d[r * last + j] = node->data[r * last + j] * (dout[r * last + j] - dot);
            }
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_SUM || node->op == OP_MEAN) {
            L2CNdTensor *tx = &l2c_tab[node->p0];
            double sc = (node->op == OP_MEAN && tx->numel > 0) ? (dout[0] / (double)tx->numel) : dout[0];
            double *d = (double *)malloc((tx->numel ? tx->numel : 1) * sizeof(double));
            for (size_t i = 0; i < tx->numel; i++) d[i] = sc;
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_MATMUL) {
            L2CNdTensor *ta = &l2c_tab[node->p0], *tb = &l2c_tab[node->p1];
            size_t m = ta->shape[ta->ndim - 2], k = ta->shape[ta->ndim - 1], n = tb->shape[tb->ndim - 1];
            size_t bnd = node->ndim - 2, bn = l2c_shape_numel(node->shape, bnd);
            size_t *ia = (size_t *)malloc((bn ? bn : 1) * sizeof(size_t));
            size_t *ib = (size_t *)malloc((bn ? bn : 1) * sizeof(size_t));
            l2c_bcast_pair(node->shape, bnd, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, ia, ib);
            double *ga = (double *)calloc(ta->numel ? ta->numel : 1, sizeof(double));
            double *gb = (double *)calloc(tb->numel ? tb->numel : 1, sizeof(double));
            for (size_t bi = 0; bi < bn; bi++) {
                size_t aoff = ia[bi] * m * k, boff = ib[bi] * k * n, ooff = bi * m * n;
                for (size_t i = 0; i < m; i++) for (size_t p = 0; p < k; p++) {
                    double s = 0.0; for (size_t j = 0; j < n; j++) s += dout[ooff + i * n + j] * tb->data[boff + p * n + j];
                    ga[aoff + i * k + p] += s;
                }
                for (size_t p = 0; p < k; p++) for (size_t j = 0; j < n; j++) {
                    double s = 0.0; for (size_t i = 0; i < m; i++) s += ta->data[aoff + i * k + p] * dout[ooff + i * n + j];
                    gb[boff + p * n + j] += s;
                }
            }
            l2c_add_grad(node->p0, ga); l2c_add_grad(node->p1, gb);
            free(ga); free(gb); free(ia); free(ib);
        } else if (node->op == OP_RESHAPE || node->op == OP_CAST) {
            l2c_add_grad(node->p0, dout);
        } else if (node->op == OP_TRANSPOSE && node->axes) {
            L2CNdTensor *tx = &l2c_tab[node->p0]; size_t nd = tx->ndim;
            size_t *ist = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
            size_t *ost = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
            l2c_strides(tx->shape, nd, ist); l2c_strides(node->shape, nd, ost);
            double *gx = (double *)calloc(tx->numel ? tx->numel : 1, sizeof(double));
            for (size_t flat = 0; flat < node->numel; flat++) {
                size_t rem = flat, ii = 0;
                for (size_t k = 0; k < nd; k++) {
                    size_t c = ost[k] ? (rem / ost[k]) : 0; rem = ost[k] ? (rem % ost[k]) : 0;
                    ii += c * ist[node->axes[k]];
                }
                gx[ii] += dout[flat];
            }
            l2c_add_grad(node->p0, gx); free(gx); free(ist); free(ost);
        } else if (node->op == OP_SLICE) {
            L2CNdTensor *tx = &l2c_tab[node->p0]; size_t nd = tx->ndim;
            size_t *ist = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
            size_t *ost = (size_t *)malloc((nd ? nd : 1) * sizeof(size_t));
            l2c_strides(tx->shape, nd, ist); l2c_strides(node->shape, nd, ost);
            double *gx = (double *)calloc(tx->numel ? tx->numel : 1, sizeof(double));
            for (size_t flat = 0; flat < node->numel; flat++) {
                size_t rem = flat, ii = 0;
                for (size_t k = 0; k < nd; k++) {
                    size_t c = ost[k] ? (rem / ost[k]) : 0; rem = ost[k] ? (rem % ost[k]) : 0;
                    if (k == node->slice_dim) c += node->slice_start;
                    ii += c * ist[k];
                }
                gx[ii] += dout[flat];
            }
            l2c_add_grad(node->p0, gx); free(gx); free(ist); free(ost);
        }
    }
    free(topo);
    return lumen_nil();
}

