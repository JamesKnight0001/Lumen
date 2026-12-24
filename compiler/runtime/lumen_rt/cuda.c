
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
    HMODULE h = system_library("nvcuda.dll");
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
    int ord = (int)lumen_require_int(idv, "gpu.device_name: id must be an int");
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
    int ord = (int)lumen_require_int(idv, "gpu.init: id must be an int");
    return lumen_bool(lumen_gpu_activate_device(ord));
}
LumenVal lumen_gpu_set_device(LumenVal idv) {
    int ord = (int)lumen_require_int(idv, "gpu.set_device: id must be an int");
    return lumen_bool(lumen_gpu_activate_device(ord));
}
LumenVal lumen_gpu_alloc(LumenVal szv) {
    if (!lumen_cu.initialized && !lumen_gpu_load_driver()) return lumen_from_int(0);
    size_t sz = (size_t)lumen_require_int(szv, "gpu.alloc: size must be an int");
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
    size_t sz = (size_t)lumen_require_int(szv, "gpu.alloc_managed: size must be an int");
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
    int h = (int)lumen_require_int(hv, "gpu.free: handle must be an int");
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
    int h = (int)lumen_require_int(hv, "gpu.buf_ptr: handle must be an int");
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
    const char *kname = rt_text_arg(namev);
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
    const char *ptx = rt_text_arg(ptxv);
    if (!ptx || !ptx[0]) return lumen_from_int(0);
    void *mod = NULL;
    if (lumen_cu.cuModuleLoadData(&mod, ptx) != 0) return lumen_from_int(0);
    if (mod) rt_handle_add(mod, RT_GPU_MODULE);
    return lumen_from_int((int64_t)(uintptr_t)mod);
}
/* A handle that the driver gave out. Any other number is taken as none, since
   the driver reads through what it is given. */
static void *rt_gpu_handle(LumenVal v, int kind, const char *who) {
    uintptr_t a = (uintptr_t)lumen_require_int(v, who);
    return rt_handle_live(a, kind) ? (void *)a : NULL;
}

LumenVal lumen_gpu_unload_module(LumenVal mv) {
    void *m = rt_gpu_handle(mv, RT_GPU_MODULE, "gpu.unload_module");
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
    if (m) rt_handle_remove(m, RT_GPU_MODULE);
    return lumen_nil();
}
LumenVal lumen_gpu_set_module(LumenVal mv) {
    void *m = rt_gpu_handle(mv, RT_GPU_MODULE, "gpu.set_module");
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
    if (s) rt_handle_add(s, RT_GPU_STREAM);
    return lumen_from_int((int64_t)(uintptr_t)s);
}
LumenVal lumen_gpu_stream_destroy(LumenVal sv) {
    void *s = rt_gpu_handle(sv, RT_GPU_STREAM, "gpu.stream_destroy");
    if (s && lumen_cu.cuStreamDestroy) lumen_cu.cuStreamDestroy(s);
    if (s == lumen_gpu_cur_stream) lumen_gpu_cur_stream = NULL;
    if (s) rt_handle_remove(s, RT_GPU_STREAM);
    return lumen_nil();
}
LumenVal lumen_gpu_stream_sync(LumenVal sv) {
    void *s = rt_gpu_handle(sv, RT_GPU_STREAM, "gpu.stream_sync");
    if (!lumen_cu.initialized || !lumen_cu.cuStreamSynchronize) return lumen_bool(0);
    return lumen_bool(lumen_cu.cuStreamSynchronize(s) == 0);
}
LumenVal lumen_gpu_set_stream(LumenVal sv) {
    int64_t h = lumen_require_int(sv, "gpu.set_stream");
    lumen_gpu_cur_stream = rt_handle_live((uintptr_t)h, RT_GPU_STREAM) ? (void *)(uintptr_t)h : NULL;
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
    if (ev) rt_handle_add(ev, RT_GPU_EVENT);
    return lumen_from_int((int64_t)(uintptr_t)ev);
}
LumenVal lumen_gpu_event_record(LumenVal evv) {
    void *ev = rt_gpu_handle(evv, RT_GPU_EVENT, "gpu.event_record");
    if (!lumen_cu.initialized || !ev || !lumen_cu.cuEventRecord) return lumen_bool(0);
    int rc = lumen_cu.cuEventRecord(ev, lumen_gpu_cur_stream);
    if (rc != 0) { lumen_gpu_record_error("cuEventRecord", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_event_sync(LumenVal evv) {
    void *ev = rt_gpu_handle(evv, RT_GPU_EVENT, "gpu.event_sync");
    if (!lumen_cu.initialized || !ev || !lumen_cu.cuEventSynchronize) return lumen_bool(0);
    int rc = lumen_cu.cuEventSynchronize(ev);
    if (rc != 0) { lumen_gpu_record_error("cuEventSynchronize", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_event_elapsed_ms(LumenVal sv, LumenVal ev) {
    void *a = rt_gpu_handle(sv, RT_GPU_EVENT, "gpu.event_elapsed_ms: start");
    void *b = rt_gpu_handle(ev, RT_GPU_EVENT, "gpu.event_elapsed_ms: end");
    if (!lumen_cu.initialized || !a || !b || !lumen_cu.cuEventElapsedTime) return lumen_from_double(0.0);
    float ms = 0.0f;
    int rc = lumen_cu.cuEventElapsedTime(&ms, a, b);
    if (rc != 0) { lumen_gpu_record_error("cuEventElapsedTime", rc); return lumen_from_double(0.0); }
    return lumen_from_double((double)ms);
}
LumenVal lumen_gpu_event_destroy(LumenVal evv) {
    void *ev = rt_gpu_handle(evv, RT_GPU_EVENT, "gpu.event_destroy");
    if (ev && lumen_cu.cuEventDestroy) lumen_cu.cuEventDestroy(ev);
    if (ev) rt_handle_remove(ev, RT_GPU_EVENT);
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
    if (exec) rt_handle_add(exec, RT_GPU_GRAPH);
    return lumen_from_int((int64_t)(uintptr_t)exec);
}
LumenVal lumen_gpu_graph_launch(LumenVal gv) {
    void *exec = rt_gpu_handle(gv, RT_GPU_GRAPH, "gpu.graph_launch");
    if (!lumen_cu.initialized || !exec || !lumen_cu.cuGraphLaunch) return lumen_bool(0);
    int rc = lumen_cu.cuGraphLaunch(exec, lumen_gpu_cur_stream);
    if (rc != 0) { lumen_gpu_record_error("cuGraphLaunch", rc); return lumen_bool(0); }
    return lumen_bool(1);
}
LumenVal lumen_gpu_graph_destroy(LumenVal gv) {
    void *exec = rt_gpu_handle(gv, RT_GPU_GRAPH, "gpu.graph_destroy");
    if (exec && lumen_cu.cuGraphExecDestroy) lumen_cu.cuGraphExecDestroy(exec);
    if (exec) rt_handle_remove(exec, RT_GPU_GRAPH);
    return lumen_nil();
}
