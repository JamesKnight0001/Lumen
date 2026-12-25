
// --- handles: the sync, thread, arena and tensor modules give a program the
// address of a record. A call checks that it got such an address, so that a
// number made up or freed earlier raises an error instead of a crash.
// Lookups take no lock. Each segment is twice as large as the one before it,
// and at least half of its slots stay empty, so a probe ends.
enum { RT_ARENA = 1, RT_MUTEX, RT_SPINLOCK, RT_BARRIER, RT_CHANNEL, RT_THREAD, RT_TENSOR,
       RT_GPU_MODULE, RT_GPU_STREAM, RT_GPU_EVENT, RT_GPU_GRAPH };
/* A table entry is an address with its kind above the bits that addresses use. */
#define RT_HANDLE_KEY(address, kind) ((uintptr_t)(address) | ((uintptr_t)(kind) << 56))
#define RT_HANDLE_GONE ((uintptr_t)1)
#define RT_HANDLE_SEGMENTS 26
static uintptr_t *rt_handle_table[RT_HANDLE_SEGMENTS];
static size_t rt_handle_used[RT_HANDLE_SEGMENTS];
static int rt_handle_lock;

static uintptr_t *rt_handle_slot(uintptr_t key) {
    for (int s = 0; s < RT_HANDLE_SEGMENTS; s++) {
        uintptr_t *table = __atomic_load_n(&rt_handle_table[s], __ATOMIC_ACQUIRE);
        if (!table) break;
        size_t mask = ((size_t)64 << s) - 1;
        for (size_t i = (size_t)(key >> 4) & mask;; i = (i + 1) & mask) {
            uintptr_t e = __atomic_load_n(&table[i], __ATOMIC_ACQUIRE);
            if (e == key) return &table[i];
            if (!e) break;
        }
    }
    return NULL;
}
static void rt_handle_add(void *record, int kind) {
    uintptr_t key = RT_HANDLE_KEY(record, kind);
    while (__atomic_exchange_n(&rt_handle_lock, 1, __ATOMIC_ACQUIRE)) {}
    for (int s = 0; s < RT_HANDLE_SEGMENTS; s++) {
        size_t size = (size_t)64 << s;
        if (!rt_handle_table[s]) {
            uintptr_t *table = (uintptr_t *)calloc(size, sizeof(uintptr_t));
            if (!table) break;
            __atomic_store_n(&rt_handle_table[s], table, __ATOMIC_RELEASE);
        }
        uintptr_t *table = rt_handle_table[s];
        size_t i = (size_t)(key >> 4) & (size - 1);
        while (table[i] && table[i] != RT_HANDLE_GONE) i = (i + 1) & (size - 1);
        if (!table[i]) {
            if (rt_handle_used[s] >= size / 2) continue;
            rt_handle_used[s]++;
        }
        __atomic_store_n(&table[i], key, __ATOMIC_RELEASE);
        __atomic_store_n(&rt_handle_lock, 0, __ATOMIC_RELEASE);
        return;
    }
    __atomic_store_n(&rt_handle_lock, 0, __ATOMIC_RELEASE);
    lumen_die("out of memory");
}
static void rt_handle_remove(void *record, int kind) {
    uintptr_t *slot = rt_handle_slot(RT_HANDLE_KEY(record, kind));
    if (slot) __atomic_store_n(slot, RT_HANDLE_GONE, __ATOMIC_RELEASE);
}
static int rt_handle_live(uintptr_t record, int kind) {
    return !(record >> 56) && rt_handle_slot(RT_HANDLE_KEY(record, kind)) != NULL;
}
static void rt_handle_die(const char *who, const char *what) {
    static __thread char message[96];
    snprintf(message, sizeof message, "%s: %s", who, what);
    lumen_die(message);
}
/* The record behind the handle `v`. The handle 0 gives NULL. */
static void *rt_handle(LumenVal v, int kind, const char *who) {
    if (!is_int(v)) rt_handle_die(who, "handle must be int");
    uintptr_t a = (uintptr_t)lumen_to_int(v);
    if (a && !rt_handle_live(a, kind)) rt_handle_die(who, "invalid or freed handle");
    return (void *)a;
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

/* The address of an inline `mem` or `atomic` access of the LLVM backend, when
   its value is not an int that is stored in the value itself. */
int64_t lumen_mem_checked(LumenVal v) {
    return (int64_t)(uintptr_t)lumen_mem_ptr(v, "mem: expected int");
}

int64_t lumen_mem_int(LumenVal v) {
    return lumen_require_int(v, "mem: expected int");
}

LumenVal lumen_mem_alloc(LumenVal szv) {
    int64_t sz = lumen_require_int(szv, "mem.alloc: size must be an int");
    if (sz <= 0) return lumen_from_int(0);
    void *p = malloc((size_t)sz);
    if (!p) lumen_die("mem.alloc: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)p);
}
LumenVal lumen_mem_realloc(LumenVal pv, LumenVal szv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.realloc: ptr must be an int");
    int64_t sz = lumen_require_int(szv, "mem.realloc: size must be an int");
    if (sz <= 0) {
        free(p);
        return lumen_from_int(0);
    }
    void *q = realloc(p, (size_t)sz);
    if (!q) lumen_die("mem.realloc: out of memory");
    return lumen_from_int((int64_t)(uintptr_t)q);
}
LumenVal lumen_mem_free(LumenVal pv) {
    void *p = (void *)lumen_mem_addr(pv, "mem.free: ptr must be an int");
    free(p);
    return lumen_nil();
}
LumenVal lumen_mem_copy(LumenVal dstv, LumenVal srcv, LumenVal nv) {
    int64_t n = lumen_require_int(nv, "mem.copy: size must be an int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.copy: dst must be an int");
    uintptr_t src = lumen_mem_addr(srcv, "mem.copy: src must be an int");
    if (n > 0 && (!dst || !src)) lumen_die("mem.copy: null pointer dereference");
    if (n > 0) memmove((void *)dst, (const void *)src, (size_t)n);
    return lumen_nil();
}
LumenVal lumen_mem_set(LumenVal dstv, LumenVal bv, LumenVal nv) {
    int64_t b = lumen_require_int(bv, "mem.set: byte must be an int");
    int64_t n = lumen_require_int(nv, "mem.set: size must be an int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.set: dst must be an int");
    if (n > 0 && (!dst)) lumen_die("mem.set: null pointer dereference");
    if (n > 0) memset((void *)dst, (int)(unsigned char)b, (size_t)n);
    return lumen_nil();
}
LumenVal lumen_mem_cmp(LumenVal av, LumenVal bv, LumenVal nv) {
    int64_t n = lumen_require_int(nv, "mem.cmp: size must be an int");
    uintptr_t a = lumen_mem_addr(av, "mem.cmp: ptr a must be an int");
    uintptr_t b = lumen_mem_addr(bv, "mem.cmp: ptr b must be an int");
    if (n > 0 && (!a || !b)) lumen_die("mem.cmp: null pointer dereference");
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
    ctype x = (ctype)lumen_require_int(v, "mem.write_" #suffix ": value must be an int"); \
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
    ctype x = (ctype)lumen_require_int(v, "mem.vwrite_" #suffix ": value must be an int"); \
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
    uint64_t x = (uint64_t)lumen_require_int(v, "mem.write_u64: value must be an int");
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
    uintptr_t p = lumen_mem_addr(v, "mem.write_ptr: value must be an int");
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
    uint64_t x = (uint64_t)lumen_require_int(v, "mem.vwrite_u64: value must be an int");
    *(volatile uint64_t *)lumen_mem_ptr(a, "mem.vwrite_u64") = x;
    return lumen_nil();
}
LUMEN_MEM_VWRITE_INT(i32, int32_t)
LUMEN_MEM_VWRITE_INT(i64, int64_t)

LumenVal lumen_mem_alloc_aligned(LumenVal szv, LumenVal alv) {
    int64_t sz = lumen_require_int(szv, "mem.alloc_aligned: size must be an int");
    int64_t al = lumen_require_int(alv, "mem.alloc_aligned: align must be an int");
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
    void *p = (void *)lumen_mem_addr(pv, "mem.free_aligned: ptr must be an int");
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
    int64_t sz = lumen_require_int(szv, "mem.virtual_alloc: size must be an int");
    int64_t prot = lumen_require_int(protv, "mem.virtual_alloc: prot must be an int");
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
    void *p = (void *)lumen_mem_addr(pv, "mem.virtual_free: ptr must be an int");
    int64_t sz = lumen_require_int(szv, "mem.virtual_free: size must be an int");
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
    void *p = (void *)lumen_mem_addr(pv, "mem.protect: ptr must be an int");
    int64_t sz = lumen_require_int(szv, "mem.protect: size must be an int");
    int64_t prot = lumen_require_int(protv, "mem.protect: prot must be an int");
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
    if (!lumen_is_ptr(pathv) || obj_kind(pathv) != OBJ_STR) lumen_die("mem.mmap_ro: expected a string");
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
    if (!lumen_is_ptr(pathv) || obj_kind(pathv) != OBJ_STR) lumen_die("mem.mmap_rw: expected a string");
    LumenStr *ps = as_str(pathv);
    const char *path = (ps && ps->data) ? ps->data : "";
    int64_t req = lumen_require_int(szv, "mem.mmap_rw: size must be an int");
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
    void *p = (void *)lumen_mem_addr(pv, "mem.mmap_size: ptr must be an int");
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
    void *p = (void *)lumen_mem_addr(pv, "mem.munmap: ptr must be an int");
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
    int64_t req = lumen_require_int(capv, "arena.new: capacity must be an int");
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
    rt_handle_add(a, RT_ARENA);
    return lumen_from_int((int64_t)(uintptr_t)a);
}

LumenVal lumen_bump_arena_alloc(LumenVal av, LumenVal szv) {
    uintptr_t ap = (uintptr_t)rt_handle(av, RT_ARENA, "arena.alloc");
    int64_t sz = lumen_require_int(szv, "arena.alloc: size must be an int");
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
    uintptr_t ap = (uintptr_t)rt_handle(av, RT_ARENA, "arena.reset");
    if (ap) ((LumenBumpArena *)ap)->used = 0;
    return lumen_nil();
}

LumenVal lumen_bump_arena_used(LumenVal av) {
    uintptr_t ap = (uintptr_t)rt_handle(av, RT_ARENA, "arena.used");
    return lumen_from_int(ap ? (int64_t)((LumenBumpArena *)ap)->used : 0);
}

LumenVal lumen_bump_arena_free(LumenVal av) {
    uintptr_t ap = (uintptr_t)rt_handle(av, RT_ARENA, "arena.free");
    if (ap) {
        LumenBumpArena *a = (LumenBumpArena *)ap;
        rt_handle_remove(a, RT_ARENA);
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
    rt_handle_add(a, RT_ARENA);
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
        rt_handle_remove(a, RT_ARENA);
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
    int64_t n = lumen_require_int(nv, "mem.zero: size must be an int");
    uintptr_t dst = lumen_mem_addr(dstv, "mem.zero: dst must be an int");
    if (n > 0 && (!dst)) lumen_die("mem.zero: null pointer dereference");
    if (n > 0) memset((void *)dst, 0, (size_t)n);
    return lumen_nil();
}

LumenVal lumen_mem_ptr_add(LumenVal pv, LumenVal ov) {
    uintptr_t p = lumen_mem_addr(pv, "mem.ptr_add: ptr must be an int");
    int64_t off = lumen_require_int(ov, "mem.ptr_add: offset must be an int");
    return lumen_from_int((int64_t)((uintptr_t)((int64_t)p + off)));
}

LumenVal lumen_mem_ptr_sub(LumenVal av, LumenVal bv) {
    uintptr_t a = lumen_mem_addr(av, "mem.ptr_sub: ptr a must be an int");
    uintptr_t b = lumen_mem_addr(bv, "mem.ptr_sub: ptr b must be an int");
    return lumen_from_int((int64_t)a - (int64_t)b);
}

LumenVal lumen_gc_pause(void) { gc_pause_depth++; return lumen_nil(); }
LumenVal lumen_gc_resume(void) { if (gc_pause_depth > 0) gc_pause_depth--; return lumen_nil(); }
LumenVal lumen_gc_force(void) {
    size_t since = alloc_counts.since_gc;
    alloc_counts.since_gc = SIZE_MAX / 2;
    gc_shared_now = 1;
    lumen_gc_collect();
    gc_shared_now = 0;
    if (gc_pause_depth > 0) alloc_counts.since_gc = since;
    return lumen_nil();
}
/* Note: boxed i64 wrapper for lumen_live_count() when called from hosted Lumen */
LumenVal lumen_gc_live_val(void) { return lumen_from_int(lumen_live_count()); }
