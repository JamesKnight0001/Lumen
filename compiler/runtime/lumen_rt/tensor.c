
/* ---- Wave D: tensor.* aligned f32 tensor engine ------------------------- */

typedef struct {
    size_t rows;
    size_t cols;
    float *data;
} LumenTensor;

#define RT_TENSOR_MAX ((size_t)1 << 28)

/* The number of elements of a tensor, or an error when it is too large. */
static size_t rt_tensor_len(size_t rows, size_t cols, const char *who) {
    if (rows > RT_TENSOR_MAX || cols > RT_TENSOR_MAX || (cols && rows > RT_TENSOR_MAX / cols))
        rt_handle_die(who, "a tensor has at most 268435456 elements");
    return rows * cols;
}

static double rt_tensor_number(LumenVal v, const char *who) {
    if (!is_double(v) && !is_int(v)) rt_handle_die(who, "expected a number");
    return lumen_export_f64(v);
}

static LumenTensor *rt_alloc_tensor(size_t rows, size_t cols) {
    LumenTensor *t = (LumenTensor *)malloc(sizeof(LumenTensor));
    if (!t) lumen_die("tensor: out of memory");
    size_t n = rt_tensor_len(rows, cols, "tensor");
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
    rt_handle_add(t, RT_TENSOR);
    return t;
}

static LumenTensor *rt_req_tensor(LumenVal tv, const char *who) {
    uintptr_t a = is_int(tv) ? (uintptr_t)lumen_to_int(tv) : 0;
    if (!a || !rt_handle_live(a, RT_TENSOR)) rt_handle_die(who, "invalid or freed tensor handle");
    return (LumenTensor *)a;
}

LumenVal lumen_tensor_zeros(LumenVal rv, LumenVal cv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    rt_tensor_len((size_t)r, (size_t)c, "tensor.zeros");
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    memset(t->data, 0, t->rows * t->cols * sizeof(float));
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_ones(LumenVal rv, LumenVal cv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    rt_tensor_len((size_t)r, (size_t)c, "tensor.ones");
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    size_t n = t->rows * t->cols;
    for (size_t i = 0; i < n; i++) t->data[i] = 1.0f;
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_full(LumenVal rv, LumenVal cv, LumenVal vv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    float f = (float)rt_tensor_number(vv, "tensor.full");
    rt_tensor_len((size_t)r, (size_t)c, "tensor.full");
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    size_t n = t->rows * t->cols;
    for (size_t i = 0; i < n; i++) t->data[i] = f;
    return lumen_from_int((int64_t)(uintptr_t)t);
}

LumenVal lumen_tensor_from_list(LumenVal rv, LumenVal cv, LumenVal lv) {
    int64_t r = lumen_to_int(rv); if (r < 0) r = 0;
    int64_t c = lumen_to_int(cv); if (c < 0) c = 0;
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("tensor.from_list: expected list");
    LumenList *lst = list_steady(lv);
    size_t n = rt_tensor_len((size_t)r, (size_t)c, "tensor.from_list");
    if (lst->len != n) lumen_die("tensor.from_list: element count mismatch");
    LumenTensor *t = rt_alloc_tensor((size_t)r, (size_t)c);
    for (size_t i = 0; i < n; i++) t->data[i] = (float)rt_tensor_number(lst->items[i], "tensor.from_list");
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
    if (!is_int(tv)) rt_handle_die("tensor.free", "invalid or freed tensor handle");
    uint64_t addr = (uint64_t)lumen_to_int(tv);
    if (addr && rt_handle_live((uintptr_t)addr, RT_TENSOR)) {
        rt_handle_remove((void *)(uintptr_t)addr, RT_TENSOR);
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
    t->data[(size_t)r * t->cols + (size_t)c] = (float)rt_tensor_number(vv, "tensor.set");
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
    float s = (float)rt_tensor_number(sv, "tensor.scale");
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
    LumenList *args = list_steady(args_v);
    if (args->len > 16) lumen_die("cffi.call_raw: max 16 arguments");
    int64_t argc = (int64_t)args->len;
    int64_t words[16] = {0};
    for (int64_t i = 0; i < argc; i++) {
        LumenVal item = args->items[i];
        if (!is_int(item)) {
            if (is_double(item))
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
