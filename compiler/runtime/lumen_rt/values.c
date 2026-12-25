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

/* malloc, calloc and realloc that never return NULL: a program without memory
   ends with a message, not with a write through a null pointer. For buffers of
   the runtime itself; `free` releases them. Call the C functions only where
   the code after them handles NULL. */
static void *rt_memory(void *p) {
    if (!p) { fprintf(stderr, "lumen: out of memory\n"); exit(1); }
    return p;
}
static void *rt_alloc(size_t n) { return rt_memory(malloc(n ? n : 1)); }
static void *rt_alloc_zero(size_t n, size_t each) { return rt_memory(calloc(n ? n : 1, each)); }
static void *rt_grow(void *p, size_t n) { return rt_memory(realloc(p, n ? n : 1)); }

#ifdef _WIN32
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
/* `long` has 32 bits on Windows, too few for a position past 2 GiB. */
#define lumen_fseek(f, off, whence) _fseeki64((f), (off), (whence))
#define lumen_ftell(f) _ftelli64(f)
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
    if (!s || len == 0) return (wchar_t *)rt_alloc_zero(1, sizeof(wchar_t));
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
    char *s = need > 0 ? (char *)rt_alloc((size_t)need) : NULL;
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
/* The C `rename` refuses an existing target on Windows. Everywhere else it
 * replaces the file in one step, and so does this. */
static int lumen_win_rename(const char *from, const char *to) {
    wchar_t *wf = lumen_wide(from), *wt = lumen_wide(to);
    int rc = (wf && wt) && MoveFileExW(wf, wt, MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH)
        ? 0 : -1;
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
/* A command in quotes, which cmd removes; it leaves those in the command. */
static wchar_t *lumen_win_command(const char *cmd) {
    size_t n = strlen(cmd);
    char *quoted = (char *)malloc(n + 3);
    if (!quoted) return NULL;
    quoted[0] = '"';
    memcpy(quoted + 1, cmd, n);
    memcpy(quoted + 1 + n, "\"", 2);
    wchar_t *wide = lumen_wide(quoted);
    free(quoted);
    return wide;
}
static int lumen_win_system(const char *cmd) {
    wchar_t *w = lumen_win_command(cmd);
    int code = w ? _wsystem(w) : -1;
    free(w);
    return code;
}
static FILE *lumen_win_popen(const char *cmd, const char *mode) {
    wchar_t *wc = lumen_win_command(cmd), *wm = lumen_wide(mode);
    FILE *f = (wc && wm) ? _wpopen(wc, wm) : NULL;
    free(wc);
    free(wm);
    return f;
}
/* The narrow function takes the name in the code page of the computer, which
   loses `münchen.de`; both use the same structure except for the canonical
   name, which nobody asks for. */
static int lumen_win_getaddrinfo(const char *host, const char *port, const struct addrinfo *hints, struct addrinfo **res) {
    wchar_t *wh = host ? lumen_wide(host) : NULL, *wp = port ? lumen_wide(port) : NULL;
    int failed = GetAddrInfoW(wh, wp, (const ADDRINFOW *)hints, (ADDRINFOW **)res);
    free(wh);
    free(wp);
    return failed;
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
#undef getaddrinfo
#undef freeaddrinfo
#define getaddrinfo lumen_win_getaddrinfo
#define freeaddrinfo(list) FreeAddrInfoW((ADDRINFOW *)(list))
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
#define lumen_fseek(f, off, whence) fseeko((f), (off_t)(off), (whence))
#define lumen_ftell(f) ((int64_t)ftello(f))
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
/* A library that belongs to Windows. LoadLibrary with a bare name looks beside
   the program first, where anybody may have put a file of that name. */
static HMODULE system_library(const char *name) {
    return LoadLibraryExA(name, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
}

typedef SRWLOCK LumenLock;
typedef CONDITION_VARIABLE LumenCond;
#define LUMEN_LOCK_INIT SRWLOCK_INIT
#define LUMEN_COND_INIT CONDITION_VARIABLE_INIT
static inline void lumen_lock_init(LumenLock *l) { InitializeSRWLock(l); }
static inline void lumen_lock_acq(LumenLock *l) { AcquireSRWLockExclusive(l); }
static inline void lumen_lock_rel(LumenLock *l) { ReleaseSRWLockExclusive(l); }
static inline int lumen_lock_try(LumenLock *l) { return TryAcquireSRWLockExclusive(l) != 0; }
static inline void lumen_cond_init(LumenCond *c) { InitializeConditionVariable(c); }
static inline void lumen_cond_wait(LumenCond *c, LumenLock *l) { SleepConditionVariableSRW(c, l, INFINITE, 0); }
static inline void lumen_cond_wait_ms(LumenCond *c, LumenLock *l, int ms) { SleepConditionVariableSRW(c, l, (DWORD)ms, 0); }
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
static inline int lumen_lock_try(LumenLock *l) { return pthread_mutex_trylock(l) == 0; }
static inline void lumen_cond_init(LumenCond *c) { pthread_cond_init(c, NULL); }
static inline void lumen_cond_wait(LumenCond *c, LumenLock *l) { pthread_cond_wait(c, l); }
static inline void lumen_cond_wait_ms(LumenCond *c, LumenLock *l, int ms) {
    struct timespec until;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_nsec += ms * 1000000L;
    until.tv_sec += until.tv_nsec / 1000000000L;
    until.tv_nsec %= 1000000000L;
    pthread_cond_timedwait(c, l, &until);
}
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
    /* The hash as a map key, 0 until it is needed (hash.c). */
    uint64_t hash;
} LumenStr;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    uint32_t state;  // see changes.c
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

/* The name a struct has in its source file: `name` without the prefix
   `__lm_m<id>__` that keeps the names of different modules apart, and without
   the types of an instance of a generic one (`Pair__lm_g2__int__str`). Such a
   name is valid until the fourth next call on this thread. */
static const char *lumen_source_name(const char *name) {
    if (strncmp(name, "__lm_m", 6) == 0) {
        const char *p = name + 6;
        while (*p >= '0' && *p <= '9') p++;
        if (p[0] == '_' && p[1] == '_') name = p + 2;
    }
    const char *types = strstr(name, "__lm_g");
    if (!types) return name;
    static __thread char names[4][128];
    static __thread unsigned next;
    char *out = names[next++ % 4];
    snprintf(out, sizeof names[0], "%.*s", (int)(types - name), name);
    return out;
}

typedef struct {
    uint32_t slot; // 0 = empty, otherwise one plus the entry's order slot
    uint32_t frag; // the top half of the hash
} LumenMapBucket;

typedef struct {
    LumenVal key;
    LumenVal val;
} LumenMapEntry;

typedef struct {
    int kind;
    int rc;
    int gc_mark;
    uint32_t state;  // see changes.c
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
    const char *text; // `<fn area>`; it lives as long as the program
} LumenFunc;

// A hardware NaN has all QNAN bits set, which collides with the "boxed value"
// tag space (boxed == (v & QNAN) == QNAN). Legit boxed values always carry a
// nonzero tag (int/bool/nil) or the SIGN bit (pointers), so the one QNAN pattern
// with tag==0 and SIGN==0 is free - we reserve it as the canonical NaN and treat
// it as a real double. lumen_from_double folds every NaN onto it so NaN results
// (log/sqrt of a negative, 0.0/0.0, ...) round-trip as doubles, matching interp.
#define LUMEN_CANON_NAN 0x7FF8000000000000ULL
static inline int is_double(LumenVal v) { return (v & QNAN) != QNAN || v == LUMEN_CANON_NAN; }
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

/* What overflowed, in the order of `IntOp` in int_ops.rs. */
enum { INT_ADD, INT_SUB, INT_MUL, INT_POW, INT_FLOORDIV, INT_DIV, INT_NEG, INT_ABS, INT_SUM, INT_LCM };

/* Raises "integer overflow". `line` is the source line, or 0 for the current one. */
__attribute__((noreturn, noinline, cold)) void lumen_int_overflow(int op, int line);

static inline int64_t lumen_i64_add(int64_t a, int64_t b, int op) {
    int64_t r;
    if (__builtin_add_overflow(a, b, &r)) lumen_int_overflow(op, 0);
    return r;
}

static inline int64_t lumen_i64_sub(int64_t a, int64_t b, int op) {
    int64_t r;
    if (__builtin_sub_overflow(a, b, &r)) lumen_int_overflow(op, 0);
    return r;
}

static inline int64_t lumen_i64_mul(int64_t a, int64_t b, int op) {
    int64_t r;
    if (__builtin_mul_overflow(a, b, &r)) lumen_int_overflow(op, 0);
    return r;
}

int64_t lumen_to_int(LumenVal v) {
    if (is_double(v)) {
        /* Toward zero, and saturating, as `as i64` in the Rust engines. */
        double d = lumen_to_double(v);
        if (d != d) return 0;
        if (d >= 9223372036854775807.0) return INT64_MAX;
        if (d <= -9223372036854775808.0) return INT64_MIN;
        return (int64_t)d;
    }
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

/* The line of the statement that this thread runs, for errors. Generated code
   stores it before most statements, so that has to be cheap, also for a program
   with many threads. On Windows the thread-locals of a compiler take three
   loads (Clang) or a call (GCC). A slot from TlsAlloc is a field of the block
   that `gs` points to: the first 64 are at 0x1480. Without a free one the field
   for any use by the program, at 0x28, takes its place. Go stores its `g` the
   same way. The slot is chosen before any generated code runs. */
#if defined(_WIN32) && defined(__x86_64__)
uint64_t lumen_line_slot = 0x28;
static DWORD lumen_line_index = TLS_OUT_OF_INDEXES;
__attribute__((constructor)) static void lumen_line_begin(void) {
    DWORD i = TlsAlloc();
    if (i < 64) {
        lumen_line_index = i;
        lumen_line_slot = 0x1480 + (uint64_t)i * 8;
    } else if (i != TLS_OUT_OF_INDEXES) {
        TlsFree(i);
    }
}
/* A host may load and unload a DLL many times. */
__attribute__((destructor)) static void lumen_line_end(void) {
    lumen_line_slot = 0x28;
    if (lumen_line_index != TLS_OUT_OF_INDEXES) TlsFree(lumen_line_index);
}
static inline uint32_t lumen_line(void) {
    uint32_t line;
    __asm__ volatile("movl %%gs:(%1), %0" : "=r"(line) : "r"(lumen_line_slot) : "memory");
    return line;
}
static inline void lumen_line_put(uint32_t line) {
    __asm__ volatile("movl %0, %%gs:(%1)" : : "r"(line), "r"(lumen_line_slot) : "memory");
}
#else
#if defined(__ELF__)
__attribute__((tls_model("initial-exec")))
#endif
LUMEN_TLS volatile uint32_t lumen_current_line = 0;
static inline uint32_t lumen_line(void) { return lumen_current_line; }
static inline void lumen_line_put(uint32_t line) { lumen_current_line = line; }
#endif

/* For functions with `try`. A call cannot be moved across the setjmp, as a
   store in the caller could be; not inlined, so that it stays a call with LTO. */
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void lumen_set_line(uint32_t n) { lumen_line_put(n); }

/* The runtime runs Lumen code through these: operators and methods that a
   struct defines, and functions passed to `map`, `sort_by` and others. That
   code stores lines of its own, so the line of the statement that asked for it
   is put back. An error leaves with a longjmp and keeps the line it names. */
static LumenVal run1(void *fn, LumenVal a) {
    uint32_t line = lumen_line();
    LumenVal v = ((LumenVal (*)(LumenVal))fn)(a);
    lumen_line_put(line);
    return v;
}

static LumenVal run2(void *fn, LumenVal a, LumenVal b) {
    uint32_t line = lumen_line();
    LumenVal v = ((LumenVal (*)(LumenVal, LumenVal))fn)(a, b);
    lumen_line_put(line);
    return v;
}

static LumenVal run3(void *fn, LumenVal a, LumenVal b, LumenVal c) {
    uint32_t line = lumen_line();
    LumenVal v = ((LumenVal (*)(LumenVal, LumenVal, LumenVal))fn)(a, b, c);
    lumen_line_put(line);
    return v;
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
/* An error may be caught, so a lock must not stay taken when one is raised. */
static void lumen_die_unlock(LumenLock *held, const char *msg) {
    lumen_lock_rel(held);
    lumen_die(msg);
}

LumenVal lumen_str_new(const char *cstr);           /* NUL-terminated (FFI) */
LumenVal lumen_str_new_len(const char *p, size_t n); /* exact bytes, NUL-safe */
LumenVal lumen_str_lit(const char *p, size_t n, LumenVal *slot); /* cached literal */
const char *lumen_cstr(LumenVal v);                  /* FFI boundary: NUL-terminated */
static const char *rt_text_arg(LumenVal v);          /* the same for a library function; no string raises */
int64_t lumen_ffi_argint(LumenVal v);
int64_t lumen_ffi_argdouble(LumenVal v);
int64_t lumen_ffi_argf32(LumenVal v);
int64_t lumen_ffi_argvar(LumenVal v);
uint16_t lumen_raw_f32_to_f16(float f);
uint16_t lumen_raw_f32_to_bf16(float f);
float lumen_raw_f16_to_f32(uint16_t h);
float lumen_raw_bf16_to_f32(uint16_t b);
int64_t lumen_ffi_argint_of(LumenVal v, const char *what);
int64_t lumen_ffi_argdouble_of(LumenVal v, const char *what);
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

/* The bytes "LUMENFN1" that end the name record codegen.rs (fn_name_record)
   and llvmgen.rs (fn_name_prefix) place before a function's entry:
   [zero padding][name][u16 length][u64 magic]. */
#define LUMEN_FN_NAME_MAGIC 0x314E464E454D554CULL

/* The name in the record before a function's entry. The bytes before `entry`
   must be mapped. */
static inline int lumen_name_before(const unsigned char *entry, const char **name, unsigned *len) {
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

#ifdef _WIN32
typedef USHORT(WINAPI *LumenCaptureStackBackTrace)(ULONG, ULONG, PVOID *, PULONG);
typedef PRUNTIME_FUNCTION(WINAPI *LumenLookupFunctionEntry)(DWORD64, PDWORD64, PVOID);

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
    return lumen_name_before((const unsigned char *)(uintptr_t)(base + fe->BeginAddress), name, len);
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
#define LUMEN_TRACE_FRAMES 64
static int lumen_capture_frames(void **frames) {
    return backtrace(frames, LUMEN_TRACE_FRAMES);
}

/* From the unwinder that backtrace() uses: the entry of the function around a
   code address, or NULL. */
extern void *_Unwind_FindEnclosingFunction(void *pc);

static int lumen_frame_name(void *ret, const char **name, unsigned *len) {
    /* ret - 1: a call that ends a function returns past its last byte. */
    const unsigned char *entry = _Unwind_FindEnclosingFunction((char *)ret - 1);
    Dl_info self, at;
    /* Read only this module's code. Code starts at least a page into the
       image, so the record bytes before an entry are mapped. */
    if (!entry || !dladdr((void *)&lumen_frame_name, &self) || !dladdr((void *)entry, &at) ||
        self.dli_fbase != at.dli_fbase || entry - (const unsigned char *)at.dli_fbase < 4096)
        return 0;
    return lumen_name_before(entry, name, len);
}

static void lumen_print_stack_trace(void **frames, int n) {
    const char *off = getenv("LUMEN_NO_STACKTRACE");
    if (off && off[0] == '1') return;
    const char *bt = getenv("LUMEN_BACKTRACE");
    int full = bt && strcmp(bt, "full") == 0;
    unsigned named = 0;
    for (int i = 0; i < n && (full || named < 16); i++) {
        const char *name = "";
        unsigned len = 0;
        int has_name = lumen_frame_name(frames[i], &name, &len);
        if (!full && !has_name) continue;
        if (named == 0) fprintf(stderr, "stack trace:\n");
        fprintf(stderr, "  #%u", named++);
        if (full) {
            Dl_info at;
            fprintf(stderr, " %p", frames[i]);
            if (dladdr(frames[i], &at) && at.dli_fname) {
                const char *base = strrchr(at.dli_fname, '/');
                fprintf(stderr, "  %s+0x%llx", base ? base + 1 : at.dli_fname,
                        (unsigned long long)((const char *)frames[i] - (const char *)at.dli_fbase));
            }
        }
        if (has_name) fprintf(stderr, "%s%.*s", full ? "  " : " ", (int)len, name);
        fputc('\n', stderr);
    }
}
#else
#define LUMEN_TRACE_FRAMES 1
static int lumen_capture_frames(void **frames) { (void)frames; return 0; }
static void lumen_print_stack_trace(void **frames, int n) { (void)frames; (void)n; }
#endif
#endif
