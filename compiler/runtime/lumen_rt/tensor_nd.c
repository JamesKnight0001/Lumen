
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

/* The elements of a tensor are floats for f32 ("narrow") and doubles for every
   other type. A gradient keeps the precision of its computation, so the
   gradient of an f32 tensor is made of doubles although its type is f32. */
typedef struct {
    int active;
    size_t ndim;
    size_t *shape;
    L2CDType dtype;
    size_t numel;
    void *data;
    int narrow;
    int requires_grad;
    double *grad;
    int has_grad;
    L2CTapeOp op;
    int64_t p0, p1;
    size_t *axes;
    size_t slice_dim, slice_start;
} L2CNdTensor;

/* Kernels take `narrow` as an argument and are inlined where it is a
   constant, so each kind of storage gets a loop of its own. */
#define L2C_INLINE static inline __attribute__((always_inline))

L2C_INLINE double l2c_load(const void *data, int narrow, size_t i) {
    return narrow ? (double)((const float *)data)[i] : ((const double *)data)[i];
}
L2C_INLINE void l2c_store(void *data, int narrow, size_t i, double v) {
    if (narrow) ((float *)data)[i] = (float)v;
    else ((double *)data)[i] = v;
}
static size_t l2c_width(int narrow) { return narrow ? sizeof(float) : sizeof(double); }
static int l2c_is_narrow(L2CDType dt) { return dt == L2C_F32; }
static const void *l2c_from(const void *data, int narrow, size_t i) {
    return (const char *)data + i * l2c_width(narrow);
}

/* Buffers that a caught error releases: elements, gradients and shapes. */
static void *l2c_buffer(size_t n, int narrow) { return rt_tensor_buffer(n, l2c_width(narrow), 0, "tensor.nd"); }
static double *l2c_gradient(size_t n) { return (double *)rt_tensor_buffer(n, sizeof(double), 1, "tensor.nd"); }
static size_t *l2c_sizes(size_t n) { return (size_t *)rt_scratch_add(rt_alloc((n ? n : 1) * sizeof(size_t))); }

static L2CNdTensor *l2c_tab = NULL;
static size_t l2c_cap = 0, l2c_len = 1;

/* The type that `dv` names. */
static L2CDType l2c_dtype_arg(LumenVal dv, const char *who) {
    static const struct { const char *name; L2CDType type; } types[] = {
        {"f32", L2C_F32}, {"f64", L2C_F64}, {"i32", L2C_I32}, {"i64", L2C_I64}, {"f16", L2C_F16}, {"bf16", L2C_BF16}
    };
    const char *name = rt_text_arg(dv);
    for (size_t i = 0; i < sizeof types / sizeof *types; i++)
        if (!strcmp(name, types[i].name)) return types[i].type;
    char text[200];
    snprintf(text, sizeof text, "%s: unknown dtype '%.80s'; use f32, f64, i32, i64, f16 or bf16", who, name);
    lumen_die(text);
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
        /* Toward zero, and saturating, as in tensor_nd.rs. */
        case L2C_I32: return v != v ? 0 : v >= 2147483647.0 ? 2147483647.0 : v <= -2147483648.0 ? -2147483648.0 : (double)(int32_t)v;
        case L2C_I64: return (double)lumen_double_to_i64_sat(v);
        case L2C_F16: return l2c_f16_to_f64(l2c_f64_to_f16(v));
        case L2C_BF16: return l2c_bf16_to_f64(l2c_f64_to_bf16(v));
    }
    return v;
}

/* The number of elements of a shape that an existing tensor has. */
static size_t l2c_shape_numel(const size_t *sh, size_t nd) {
    size_t p = 1;
    for (size_t i = 0; i < nd; i++) if (!sh[i]) return 0;
    for (size_t i = 0; i < nd; i++) p *= sh[i];
    return p;
}
/* The number of elements of a new tensor, or an error when it is too large. */
static size_t l2c_new_numel(const size_t *sh, size_t nd, int narrow) {
    return rt_tensor_count(sh, nd, l2c_width(narrow), "tensor.nd");
}
static void l2c_strides(const size_t *sh, size_t nd, size_t *st) {
    if (nd == 0) return;
    st[nd - 1] = 1;
    for (size_t i = nd - 1; i > 0; i--) st[i - 1] = st[i] * sh[i];
}
static size_t *l2c_parse_shape(LumenVal lv, size_t *out_nd, const char *who) {
    char text[200];
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) {
        snprintf(text, sizeof text, "%s: a list of ints is needed, not %.80s", who, lumen_kind_name(lv));
        lumen_die(text);
    }
    LumenList *l = list_steady(lv);
    *out_nd = l->len;
    size_t *sh = l2c_sizes(l->len);
    for (size_t i = 0; i < l->len; i++) {
        if (!is_int(l->items[i])) {
            snprintf(text, sizeof text, "%s: a list of ints is needed, not of %.80s", who, lumen_kind_name(l->items[i]));
            lumen_die(text);
        }
        int64_t d = lumen_to_int(l->items[i]);
        if (d < 0) {
            snprintf(text, sizeof text, "%s: negative dimension %lld", who, (long long)d);
            lumen_die(text);
        }
        sh[i] = (size_t)d;
    }
    return sh;
}
/* The elements of an i64 tensor are doubles: 2^53 and more are not exact. */
static void l2c_check_exact(const double *data, size_t n) {
    for (size_t i = 0; i < n; i++)
        if (!(fabs(data[i]) < 9007199254740992.0)) lumen_die("tensor.nd: an i64 tensor holds integers from -9007199254740991 to 9007199254740991");
}
/* A new tensor that takes over `data`. */
static int64_t l2c_alloc(size_t nd, const size_t *sh, L2CDType dt, size_t numel, void *data, int narrow, int rg, L2CTapeOp op, int64_t p0, int64_t p1) {
    if (dt == L2C_I64) l2c_check_exact((const double *)data, numel);
    if (l2c_len >= l2c_cap) {
        size_t nc = l2c_cap ? l2c_cap * 2 : 64;
        l2c_tab = (L2CNdTensor *)rt_grow(l2c_tab, nc * sizeof(L2CNdTensor));
        if (l2c_cap == 0) memset(&l2c_tab[0], 0, sizeof(L2CNdTensor));
        l2c_cap = nc;
    }
    int64_t id = (int64_t)l2c_len++;
    L2CNdTensor *t = &l2c_tab[id];
    memset(t, 0, sizeof *t);
    t->active = 1; t->ndim = nd; t->dtype = dt; t->numel = numel; t->requires_grad = rg; t->op = op; t->p0 = p0; t->p1 = p1;
    t->shape = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    if (nd) memcpy(t->shape, sh, nd * sizeof(size_t));
    t->data = rt_scratch_forget(data);
    t->narrow = narrow;
    return id;
}
static L2CNdTensor *l2c_get(int64_t h, const char *who) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active) rt_handle_die(who, "invalid or freed tensor handle");
    return &l2c_tab[h];
}

/* A shape as `[2, 3]`, cut off when it is very long. */
static void l2c_shape_text(char *out, size_t size, const size_t *shape, size_t nd) {
    size_t n = (size_t)snprintf(out, size, "[");
    for (size_t i = 0; i < nd && n + 24 < size; i++) n += (size_t)snprintf(out + n, size - n, i ? ", %zu" : "%zu", shape[i]);
    snprintf(out + n, size - n, "]");
}
static size_t *l2c_broadcast_shape(const size_t *a, size_t na, const size_t *b, size_t nb, size_t *out_nd, const char *who) {
    size_t nd = na > nb ? na : nb;
    *out_nd = nd;
    size_t *out = l2c_sizes(nd);
    for (size_t k = 0; k < nd; k++) {
        size_t da = (k + na >= nd) ? a[k + na - nd] : 1;
        size_t db = (k + nb >= nd) ? b[k + nb - nd] : 1;
        if (da != db && da != 1 && db != 1) {
            char left[160], right[160], text[480];
            l2c_shape_text(left, sizeof left, a, na); l2c_shape_text(right, sizeof right, b, nb);
            snprintf(text, sizeof text, "%s: incompatible broadcast shapes %s and %s", who, left, right);
            lumen_die(text);
        }
        out[k] = (da == 0 || db == 0) ? 0 : (da > db ? da : db);
    }
    return out;
}

/* A walk over the elements of a broadcast result in order. It goes in runs:
   element i of a run comes from `ia + i * step_a` and `ib + i * step_b`, and a
   step is 0 or 1. The result must have elements. */
typedef struct {
    size_t ia, ib, run, step_a, step_b;
    size_t outer; /* dimensions around a run, the fastest first */
    size_t *at, *size, *stride_a, *stride_b;
} L2CWalk;

static L2CWalk l2c_walk(const size_t *osh, size_t ond, const size_t *ash, size_t na, const size_t *bsh, size_t nb) {
    L2CWalk w = { 0, 0, 1, 0, 0, 0, NULL, NULL, NULL, NULL };
    w.at = l2c_sizes(4 * ond);
    w.size = w.at + ond; w.stride_a = w.size + ond; w.stride_b = w.stride_a + ond;
    size_t all_a = 1, all_b = 1;
    for (size_t k = ond; k-- > 0;) {
        size_t da = (k + na >= ond) ? ash[k + na - ond] : 1;
        size_t db = (k + nb >= ond) ? bsh[k + nb - ond] : 1;
        size_t sa = da > 1 ? all_a : 0, sb = db > 1 ? all_b : 0;
        all_a *= da; all_b *= db;
        if (osh[k] == 1) continue;
        if (w.run == 1) { w.run = osh[k]; w.step_a = sa; w.step_b = sb; continue; }
        if (!w.outer && sa == w.step_a * w.run && sb == w.step_b * w.run) { w.run *= osh[k]; continue; }
        w.at[w.outer] = 0; w.size[w.outer] = osh[k];
        w.stride_a[w.outer] = sa; w.stride_b[w.outer] = sb;
        w.outer++;
    }
    return w;
}
/* Go to the next run; 0 after the last one. */
static int l2c_walk_next(L2CWalk *w) {
    for (size_t k = 0; k < w->outer; k++) {
        w->ia += w->stride_a[k]; w->ib += w->stride_b[k];
        if (++w->at[k] < w->size[k]) return 1;
        w->ia -= w->stride_a[k] * w->size[k]; w->ib -= w->stride_b[k] * w->size[k];
        w->at[k] = 0;
    }
    return 0;
}
static void l2c_walk_end(L2CWalk *w) { rt_scratch_free(w->at); }

LumenVal lumen_tensor_nd_zeros(LumenVal sv, LumenVal dv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_zeros");
    L2CDType dt = l2c_dtype_arg(dv, "tensor.nd_zeros");
    int narrow = l2c_is_narrow(dt);
    size_t n = l2c_new_numel(sh, nd, narrow);
    void *data = rt_tensor_buffer(n, l2c_width(narrow), 1, "tensor.nd");
    int64_t id = l2c_alloc(nd, sh, dt, n, data, narrow, 0, OP_LEAF, 0, 0);
    rt_scratch_free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_ones(LumenVal sv, LumenVal dv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_ones");
    L2CDType dt = l2c_dtype_arg(dv, "tensor.nd_ones");
    int narrow = l2c_is_narrow(dt);
    size_t n = l2c_new_numel(sh, nd, narrow); double one = l2c_quantize(dt, 1.0);
    void *data = l2c_buffer(n, narrow);
    if (narrow) for (size_t i = 0; i < n; i++) l2c_store(data, 1, i, one);
    else for (size_t i = 0; i < n; i++) l2c_store(data, 0, i, one);
    int64_t id = l2c_alloc(nd, sh, dt, n, data, narrow, 0, OP_LEAF, 0, 0);
    rt_scratch_free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_from_list(LumenVal sv, LumenVal dv, LumenVal vv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_from_list");
    L2CDType dt = l2c_dtype_arg(dv, "tensor.nd_from_list");
    if (!lumen_is_ptr(vv) || obj_kind(vv) != OBJ_LIST) lumen_die("tensor.nd_from_list: the values must be a list of numbers");
    LumenList *vs = list_steady(vv);
    int narrow = l2c_is_narrow(dt);
    size_t n = l2c_new_numel(sh, nd, narrow);
    if (vs->len != n) {
        char shape[160], text[320];
        l2c_shape_text(shape, sizeof shape, sh, nd);
        snprintf(text, sizeof text, "tensor.nd_from_list: expected %zu elements for shape %s, got %zu", n, shape, vs->len);
        lumen_die(text);
    }
    for (size_t i = 0; i < n; i++)
        if (!is_int(vs->items[i]) && !is_double(vs->items[i])) lumen_die("tensor.nd_from_list: the values must be a list of numbers");
    void *data = l2c_buffer(n, narrow);
    for (size_t i = 0; i < n; i++) l2c_store(data, narrow, i, l2c_quantize(dt, rt_number(vs->items[i], "tensor.nd_from_list")));
    int64_t id = l2c_alloc(nd, sh, dt, n, data, narrow, 0, OP_LEAF, 0, 0);
    rt_scratch_free(sh); return lumen_from_int(id);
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
    for (size_t i = 0; i < t->numel; i++) {
        double v = l2c_load(t->data, t->narrow, i);
        lumen_list_push(lst, is_int_dt ? lumen_from_int((int64_t)v) : lumen_from_double(v));
    }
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
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_reshape");
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_reshape");
    if (l2c_new_numel(sh, nd, t->narrow) != t->numel) lumen_die("tensor.nd_reshape: the new shape has another number of elements");
    void *data = l2c_buffer(t->numel, t->narrow);
    if (t->numel) memcpy(data, t->data, t->numel * l2c_width(t->narrow));
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, sh, t->dtype, t->numel, data, t->narrow, rg, rg ? OP_RESHAPE : OP_LEAF, h, 0);
    rt_scratch_free(sh); return lumen_from_int(id);
}
/* n elements of `in`, from `at` on. `out_strides` are the strides of the result
   and `steps` those of the same dimensions in `in`. */
L2C_INLINE void l2c_pick_run(void *restrict out, const void *in, int narrow, size_t n, size_t nd, const size_t *out_strides, const size_t *steps, size_t at) {
    for (size_t flat = 0; flat < n; flat++) {
        size_t rem = flat, ii = at;
        for (size_t k = 0; k < nd; k++) { ii += rem / out_strides[k] * steps[k]; rem %= out_strides[k]; }
        l2c_store(out, narrow, flat, l2c_load(in, narrow, ii));
    }
}
static void *l2c_pick(const L2CNdTensor *t, size_t n, size_t nd, const size_t *out_strides, const size_t *steps, size_t at) {
    void *data = l2c_buffer(n, t->narrow);
    if (t->narrow) l2c_pick_run(data, t->data, 1, n, nd, out_strides, steps, at);
    else l2c_pick_run(data, t->data, 0, n, nd, out_strides, steps, at);
    return data;
}
LumenVal lumen_tensor_nd_transpose(LumenVal hv, LumenVal av) {
    int64_t h = lumen_to_int(hv);
    size_t axn = 0; size_t *axes = l2c_parse_shape(av, &axn, "tensor.nd_transpose");
    L2CNdTensor *t = l2c_get(h, "tensor.nd_transpose");
    size_t nd = t->ndim;
    if (axn == 0) {
        rt_scratch_free(axes); axes = l2c_sizes(nd);
        for (size_t i = 0; i < nd; i++) axes[i] = nd - 1 - i;
    } else if (axn != nd) lumen_die("tensor.nd_transpose: give each axis once");
    size_t *osh = l2c_sizes(nd), *ist = l2c_sizes(nd), *ost = l2c_sizes(nd), *steps = l2c_sizes(nd);
    l2c_strides(t->shape, nd, ist);
    for (size_t k = 0; k < nd; k++) {
        if (axes[k] >= nd) lumen_die("tensor.nd_transpose: give each axis once");
        for (size_t i = 0; i < k; i++) if (axes[i] == axes[k]) lumen_die("tensor.nd_transpose: give each axis once");
        osh[k] = t->shape[axes[k]]; steps[k] = ist[axes[k]];
    }
    l2c_strides(osh, nd, ost);
    void *data = l2c_pick(t, t->numel, nd, ost, steps, 0);
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, osh, t->dtype, t->numel, data, t->narrow, rg, rg ? OP_TRANSPOSE : OP_LEAF, h, 0);
    if (rg) l2c_tab[id].axes = (size_t *)rt_scratch_forget(axes); else rt_scratch_free(axes);
    rt_scratch_free(steps); rt_scratch_free(ost); rt_scratch_free(ist); rt_scratch_free(osh);
    return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_slice(LumenVal hv, LumenVal dv, LumenVal sv, LumenVal ev) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_slice");
    int64_t di = lumen_to_int(dv), si = lumen_to_int(sv), ei = lumen_to_int(ev);
    if (di < 0 || (size_t)di >= t->ndim) lumen_die("tensor.nd_slice: the tensor has no such axis");
    size_t dim = (size_t)di, dlen = t->shape[dim];
    size_t s = (si < 0) ? 0 : ((size_t)si > dlen ? dlen : (size_t)si);
    size_t e = (ei < (int64_t)s) ? s : ((size_t)ei > dlen ? dlen : (size_t)ei);
    size_t nd = t->ndim;
    size_t *osh = l2c_sizes(nd), *ist = l2c_sizes(nd), *ost = l2c_sizes(nd);
    memcpy(osh, t->shape, nd * sizeof(size_t)); osh[dim] = e - s;
    size_t n = l2c_shape_numel(osh, nd);
    l2c_strides(t->shape, nd, ist); l2c_strides(osh, nd, ost);
    void *data = l2c_pick(t, n, nd, ost, ist, s * ist[dim]);
    int rg = t->requires_grad;
    int64_t id = l2c_alloc(nd, osh, t->dtype, n, data, t->narrow, rg, rg ? OP_SLICE : OP_LEAF, h, 0);
    if (rg) { l2c_tab[id].slice_dim = dim; l2c_tab[id].slice_start = s; }
    rt_scratch_free(ost); rt_scratch_free(ist); rt_scratch_free(osh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_cast(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv);
    L2CDType dt = l2c_dtype_arg(dv, "tensor.nd_cast");
    L2CNdTensor *t = l2c_get(h, "tensor.nd_cast");
    int narrow = l2c_is_narrow(dt);
    void *data = l2c_buffer(t->numel, narrow);
    for (size_t i = 0; i < t->numel; i++) l2c_store(data, narrow, i, l2c_quantize(dt, l2c_load(t->data, t->narrow, i)));
    int rg = t->requires_grad && !l2c_dtype_is_int(dt);
    /* t->shape stays where it is when the table grows. */
    return lumen_from_int(l2c_alloc(t->ndim, t->shape, dt, t->numel, data, narrow, rg, rg ? OP_CAST : OP_LEAF, h, 0));
}

/* n elements of a op b in the type dt. */
L2C_INLINE void l2c_binop_run(L2CTapeOp op, L2CDType dt, void *restrict out, int out_narrow,
                              const void *a, int a_narrow, size_t step_a,
                              const void *b, int b_narrow, size_t step_b, size_t n) {
    for (size_t i = 0; i < n; i++) {
        double x = l2c_load(a, a_narrow, i * step_a), y = l2c_load(b, b_narrow, i * step_b);
        double r = op == OP_ADD ? x + y : op == OP_SUB ? x - y : op == OP_MUL ? x * y : x / y;
        l2c_store(out, out_narrow, i, l2c_quantize(dt, r));
    }
}
/* The same for two f32 or two f64 tensors without a repeated element. */
static void l2c_binop_same(L2CTapeOp op, int narrow, void *out, const void *a, const void *b, size_t n) {
#define L2C_SAME(op) \
    if (narrow) l2c_binop_run(op, L2C_F32, out, 1, a, 1, 1, b, 1, 1, n); \
    else l2c_binop_run(op, L2C_F64, out, 0, a, 0, 1, b, 0, 1, n)
    if (op == OP_ADD) { L2C_SAME(OP_ADD); }
    else if (op == OP_SUB) { L2C_SAME(OP_SUB); }
    else if (op == OP_MUL) { L2C_SAME(OP_MUL); }
    else { L2C_SAME(OP_DIV); }
#undef L2C_SAME
}

static LumenVal l2c_binop_impl(L2CTapeOp op, LumenVal av, LumenVal bv) {
    int64_t ah = lumen_to_int(av), bh = lumen_to_int(bv);
    L2CNdTensor *ta = l2c_get(ah, "tensor.nd_binop"), *tb = l2c_get(bh, "tensor.nd_binop");
    size_t ond = 0; size_t *osh = l2c_broadcast_shape(ta->shape, ta->ndim, tb->shape, tb->ndim, &ond, "tensor.nd_binop");
    L2CDType dt = l2c_promote(ta->dtype, tb->dtype);
    int narrow = l2c_is_narrow(dt);
    size_t n = l2c_new_numel(osh, ond, narrow);
    void *data = l2c_buffer(n, narrow);
    if (n) {
        L2CWalk w = l2c_walk(osh, ond, ta->shape, ta->ndim, tb->shape, tb->ndim);
        int same = w.step_a == 1 && w.step_b == 1 && ta->narrow == narrow && tb->narrow == narrow && (narrow || dt == L2C_F64);
        size_t done = 0;
        do {
            void *out = (char *)data + done * l2c_width(narrow);
            const void *a = l2c_from(ta->data, ta->narrow, w.ia), *b = l2c_from(tb->data, tb->narrow, w.ib);
            if (same) l2c_binop_same(op, narrow, out, a, b, w.run);
            else l2c_binop_run(op, dt, out, narrow, a, ta->narrow, w.step_a, b, tb->narrow, w.step_b, w.run);
            done += w.run;
        } while (l2c_walk_next(&w));
        l2c_walk_end(&w);
    }
    int rg = ta->requires_grad || tb->requires_grad;
    int64_t id = l2c_alloc(ond, osh, dt, n, data, narrow, rg, rg ? op : OP_LEAF, ah, bh);
    rt_scratch_free(osh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_add(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_ADD, a, b); }
LumenVal lumen_tensor_nd_sub(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_SUB, a, b); }
LumenVal lumen_tensor_nd_mul(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_MUL, a, b); }
LumenVal lumen_tensor_nd_div(LumenVal a, LumenVal b) { return l2c_binop_impl(OP_DIV, a, b); }

L2C_INLINE void l2c_unary_run(L2CTapeOp op, L2CDType dt, void *restrict out, int out_narrow, const void *in, int in_narrow, size_t n) {
    if (op == OP_EXP) for (size_t i = 0; i < n; i++) l2c_store(out, out_narrow, i, l2c_quantize(dt, exp(l2c_load(in, in_narrow, i))));
    else if (op == OP_LOG) for (size_t i = 0; i < n; i++) l2c_store(out, out_narrow, i, l2c_quantize(dt, log(l2c_load(in, in_narrow, i))));
    else for (size_t i = 0; i < n; i++) {
        double x = l2c_load(in, in_narrow, i);
        l2c_store(out, out_narrow, i, x > 0.0 ? l2c_quantize(dt, x) : 0.0);
    }
}
/* Rows of `last` elements. The powers of a row go through `powers`. */
L2C_INLINE void l2c_softmax_rows(L2CDType dt, void *restrict out, int out_narrow, const void *in, int in_narrow, size_t rows, size_t last, double *restrict powers) {
    for (size_t r = 0; r < rows; r++) {
        double mx = l2c_load(in, in_narrow, r * last), s = 0.0;
        for (size_t j = 1; j < last; j++) { double x = l2c_load(in, in_narrow, r * last + j); if (x > mx) mx = x; }
        for (size_t j = 0; j < last; j++) { powers[j] = exp(l2c_load(in, in_narrow, r * last + j) - mx); s += powers[j]; }
        for (size_t j = 0; j < last; j++) l2c_store(out, out_narrow, r * last + j, l2c_quantize(dt, powers[j] / s));
    }
}

static LumenVal l2c_unary_impl(L2CTapeOp op, LumenVal hv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_unary");
    L2CDType dt = (l2c_dtype_is_int(t->dtype) && (op == OP_EXP || op == OP_LOG)) ? L2C_F64 : t->dtype;
    int narrow = l2c_is_narrow(dt);
    void *data = l2c_buffer(t->numel, narrow);
    if (op != OP_SOFTMAX) {
        if (narrow && t->narrow) l2c_unary_run(op, L2C_F32, data, 1, t->data, 1, t->numel);
        else if (dt == L2C_F64 && !t->narrow) l2c_unary_run(op, L2C_F64, data, 0, t->data, 0, t->numel);
        else l2c_unary_run(op, dt, data, narrow, t->data, t->narrow, t->numel);
    } else if (t->numel) {
        size_t last = t->ndim > 0 ? t->shape[t->ndim - 1] : 1;
        double *powers = (double *)l2c_buffer(last, 0);
        size_t rows = t->numel / last;
        if (narrow && t->narrow) l2c_softmax_rows(L2C_F32, data, 1, t->data, 1, rows, last, powers);
        else if (dt == L2C_F64 && !t->narrow) l2c_softmax_rows(L2C_F64, data, 0, t->data, 0, rows, last, powers);
        else l2c_softmax_rows(dt, data, narrow, t->data, t->narrow, rows, last, powers);
        rt_scratch_free(powers);
    }
    int rg = t->requires_grad;
    return lumen_from_int(l2c_alloc(t->ndim, t->shape, dt, t->numel, data, narrow, rg, rg ? op : OP_LEAF, h, 0));
}
LumenVal lumen_tensor_nd_exp(LumenVal h) { return l2c_unary_impl(OP_EXP, h); }
LumenVal lumen_tensor_nd_log(LumenVal h) { return l2c_unary_impl(OP_LOG, h); }
LumenVal lumen_tensor_nd_relu(LumenVal h) { return l2c_unary_impl(OP_RELU, h); }
LumenVal lumen_tensor_nd_softmax(LumenVal h) { return l2c_unary_impl(OP_SOFTMAX, h); }

static LumenVal l2c_reduce_impl(L2CTapeOp op, LumenVal hv) {
    int64_t h = lumen_to_int(hv); L2CNdTensor *t = l2c_get(h, "tensor.nd_reduce");
    double s = 0.0;
    if (t->narrow) for (size_t i = 0; i < t->numel; i++) s += l2c_load(t->data, 1, i);
    else for (size_t i = 0; i < t->numel; i++) s += l2c_load(t->data, 0, i);
    if (op == OP_MEAN && t->numel > 0) s /= (double)t->numel;
    L2CDType dt = l2c_dtype_is_int(t->dtype) ? L2C_F64 : t->dtype;
    int narrow = l2c_is_narrow(dt);
    void *data = l2c_buffer(1, narrow); l2c_store(data, narrow, 0, l2c_quantize(dt, s));
    int rg = t->requires_grad; size_t sh = 0;
    return lumen_from_int(l2c_alloc(0, &sh, dt, 1, data, narrow, rg, rg ? op : OP_LEAF, h, 0));
}
LumenVal lumen_tensor_nd_sum(LumenVal h) { return l2c_reduce_impl(OP_SUM, h); }
LumenVal lumen_tensor_nd_mean(LumenVal h) { return l2c_reduce_impl(OP_MEAN, h); }

typedef struct {
    const void *a, *b;
    void *out;
    int a_narrow, b_narrow, out_narrow;
    size_t k, n;
    L2CDType dt;
} L2CMatmulJob;

/* sums[j] += products of row `i` of a with the columns [from, from + n) of b,
   in ascending p. Taking four rows of b at a time saves loads and stores of
   the sums, and adds in the same order. */
L2C_INLINE void l2c_matmul_block(const L2CMatmulJob *jb, size_t i, size_t from, size_t n, int b_narrow, double *restrict sums) {
    size_t p = 0;
    for (; p + 4 <= jb->k; p += 4) {
        double a0 = l2c_load(jb->a, jb->a_narrow, i * jb->k + p), a1 = l2c_load(jb->a, jb->a_narrow, i * jb->k + p + 1);
        double a2 = l2c_load(jb->a, jb->a_narrow, i * jb->k + p + 2), a3 = l2c_load(jb->a, jb->a_narrow, i * jb->k + p + 3);
        const void *b0 = l2c_from(jb->b, b_narrow, p * jb->n + from), *b1 = l2c_from(b0, b_narrow, jb->n);
        const void *b2 = l2c_from(b1, b_narrow, jb->n), *b3 = l2c_from(b2, b_narrow, jb->n);
        for (size_t j = 0; j < n; j++) {
            double s = sums[j];
            s += a0 * l2c_load(b0, b_narrow, j);
            s += a1 * l2c_load(b1, b_narrow, j);
            s += a2 * l2c_load(b2, b_narrow, j);
            s += a3 * l2c_load(b3, b_narrow, j);
            sums[j] = s;
        }
    }
    for (; p < jb->k; p++) {
        double a = l2c_load(jb->a, jb->a_narrow, i * jb->k + p);
        const void *row = l2c_from(jb->b, b_narrow, p * jb->n + from);
        for (size_t j = 0; j < n; j++) sums[j] += a * l2c_load(row, b_narrow, j);
    }
}

/* Rows [lo, hi) of out = a * b, i-p-j order: the inner loop walks a row of B
   and of the output contiguously (cache-friendly, vectorizable) instead of a
   column of B. Each element sums its products as doubles in ascending p, so
   results are bit-identical to an i-j-p loop, and rounds once at the end.
   The sums of an f32 result need more room than the result has, so they are
   made in blocks of columns. `out` starts zeroed. */
#define L2C_MATMUL_BLOCK 1024
static void l2c_matmul_rows(int64_t lo, int64_t hi, void *ctx) {
    const L2CMatmulJob *jb = (const L2CMatmulJob *)ctx;
    size_t n = jb->n;
    if (!jb->out_narrow && !jb->b_narrow) {
        for (int64_t i = lo; i < hi; i++) {
            double *restrict row = (double *)jb->out + (size_t)i * n;
            l2c_matmul_block(jb, (size_t)i, 0, n, 0, row);
            for (size_t j = 0; j < n; j++) row[j] = l2c_quantize(jb->dt, row[j]);
        }
        return;
    }
    double sums[L2C_MATMUL_BLOCK];
    for (int64_t i = lo; i < hi; i++) for (size_t from = 0; from < n; from += L2C_MATMUL_BLOCK) {
        size_t columns = n - from < L2C_MATMUL_BLOCK ? n - from : L2C_MATMUL_BLOCK;
        memset(sums, 0, columns * sizeof(double));
        if (jb->b_narrow) l2c_matmul_block(jb, (size_t)i, from, columns, 1, sums);
        else l2c_matmul_block(jb, (size_t)i, from, columns, 0, sums);
        for (size_t j = 0; j < columns; j++) l2c_store(jb->out, jb->out_narrow, (size_t)i * n + from + j, l2c_quantize(jb->dt, sums[j]));
    }
}

LumenVal lumen_tensor_nd_matmul(LumenVal av, LumenVal bv) {
    int64_t ah = lumen_to_int(av), bh = lumen_to_int(bv);
    L2CNdTensor *ta = l2c_get(ah, "tensor.nd_matmul"), *tb = l2c_get(bh, "tensor.nd_matmul");
    if (ta->ndim < 2 || tb->ndim < 2) lumen_die("tensor.nd_matmul: both operands must be at least 2-D");
    size_t m = ta->shape[ta->ndim - 2], k = ta->shape[ta->ndim - 1], kb = tb->shape[tb->ndim - 2], n = tb->shape[tb->ndim - 1];
    if (k != kb) {
        char text[120];
        snprintf(text, sizeof text, "tensor.nd_matmul: inner dim mismatch %zu vs %zu", k, kb);
        lumen_die(text);
    }
    size_t bnd = 0;
    size_t *bsh = l2c_broadcast_shape(ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, &bnd, "tensor.nd_matmul");
    L2CDType dt = l2c_promote(ta->dtype, tb->dtype);
    int narrow = l2c_is_narrow(dt);
    size_t ond = bnd + 2;
    size_t *osh = l2c_sizes(ond);
    if (bnd) memcpy(osh, bsh, bnd * sizeof(size_t));
    osh[bnd] = m; osh[bnd + 1] = n;
    size_t numel = l2c_new_numel(osh, ond, narrow);
    void *data = rt_tensor_buffer(numel, l2c_width(narrow), 1, "tensor.nd");
    if (numel) {
        L2CWalk w = l2c_walk(bsh, bnd, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2);
        size_t done = 0;
        do for (size_t i = 0; i < w.run; i++, done += m * n) {
            L2CMatmulJob job = { l2c_from(ta->data, ta->narrow, (w.ia + i * w.step_a) * m * k),
                                 l2c_from(tb->data, tb->narrow, (w.ib + i * w.step_b) * k * n),
                                 (char *)data + done * l2c_width(narrow), ta->narrow, tb->narrow, narrow, k, n, dt };
            /* Rows are independent, so large products split them across the
               runtime's worker pool; each row is computed exactly as in the
               serial loop, so the result does not depend on the thread count. */
            if ((double)m * (double)n * (double)k >= 2097152.0 && m > 1)
                lumen_raw_parallel_for(0, (int64_t)m, (void *)l2c_matmul_rows, &job);
            else
                l2c_matmul_rows(0, (int64_t)m, &job);
        } while (l2c_walk_next(&w));
        l2c_walk_end(&w);
    }
    int rg = ta->requires_grad || tb->requires_grad;
    int64_t id = l2c_alloc(ond, osh, dt, numel, data, narrow, rg, rg ? OP_MATMUL : OP_LEAF, ah, bh);
    rt_scratch_free(osh); rt_scratch_free(bsh); return lumen_from_int(id);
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
    void *data = l2c_buffer(t->numel, 0);
    if (t->numel) memcpy(data, t->grad, t->numel * sizeof(double));
    return lumen_from_int(l2c_alloc(t->ndim, t->shape, gd, t->numel, data, 0, 0, OP_LEAF, 0, 0));
}

static void l2c_add_grad(int64_t h, const double *d) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active || !l2c_tab[h].requires_grad) return;
    L2CNdTensor *t = &l2c_tab[h];
    if (!t->has_grad) { t->grad = (double *)rt_scratch_forget(l2c_gradient(t->numel)); t->has_grad = 1; }
    for (size_t i = 0; i < t->numel; i++) t->grad[i] += d[i];
}
static void l2c_dfs(int64_t h, uint8_t *vis, int64_t *topo, size_t *tn) {
    if (h <= 0 || (size_t)h >= l2c_len || vis[h]) return;
    L2CNdTensor *t = &l2c_tab[h];
    if (!t->active) lumen_die("tensor.nd_backward: a tensor that this result was computed from is freed; free it afterwards");
    vis[h] = 1;
    if (t->op != OP_LEAF) {
        l2c_dfs(t->p0, vis, topo, tn);
        l2c_dfs(t->p1, vis, topo, tn);
    }
    topo[(*tn)++] = h;
}
/* The gradients of one product: a is m x k, b is k x n. */
L2C_INLINE void l2c_matmul_grad_a(double *restrict ga, const double *dout, const void *b, int narrow, size_t m, size_t k, size_t n) {
    for (size_t i = 0; i < m; i++) for (size_t p = 0; p < k; p++) {
        double s = 0.0; for (size_t j = 0; j < n; j++) s += dout[i * n + j] * l2c_load(b, narrow, p * n + j);
        ga[i * k + p] += s;
    }
}
L2C_INLINE void l2c_matmul_grad_b(double *restrict gb, const double *dout, const void *a, int narrow, size_t m, size_t k, size_t n) {
    for (size_t p = 0; p < k; p++) for (size_t j = 0; j < n; j++) {
        double s = 0.0; for (size_t i = 0; i < m; i++) s += l2c_load(a, narrow, i * k + p) * dout[i * n + j];
        gb[p * n + j] += s;
    }
}
LumenVal lumen_tensor_nd_backward(LumenVal hv) {
    int64_t lh = lumen_to_int(hv); L2CNdTensor *loss = l2c_get(lh, "tensor.nd_backward");
    uint8_t *vis = (uint8_t *)rt_scratch_add(rt_alloc_zero(l2c_len, 1));
    int64_t *topo = (int64_t *)rt_scratch_add(rt_alloc(l2c_len * sizeof(int64_t)));
    size_t tn = 0; l2c_dfs(lh, vis, topo, &tn); rt_scratch_free(vis);
    free(loss->grad); loss->grad = NULL; loss->has_grad = 0;
    loss->grad = (double *)rt_scratch_forget(l2c_gradient(loss->numel));
    for (size_t i = 0; i < loss->numel; i++) loss->grad[i] = 1.0;
    loss->has_grad = 1;
    for (size_t ti = tn; ti > 0; ti--) {
        L2CNdTensor *node = &l2c_tab[topo[ti - 1]];
        if (!node->has_grad || !node->grad || node->op == OP_LEAF) continue;
        const double *dout = node->grad;
        L2CNdTensor *ta = &l2c_tab[node->p0], *tb = &l2c_tab[node->p1];
        int two = node->op == OP_ADD || node->op == OP_SUB || node->op == OP_MUL || node->op == OP_DIV || node->op == OP_MATMUL;
        if (two && node->op != OP_MATMUL) {
            double *ga = l2c_gradient(ta->numel), *gb = l2c_gradient(tb->numel);
            if (node->numel) {
                L2CWalk w = l2c_walk(node->shape, node->ndim, ta->shape, ta->ndim, tb->shape, tb->ndim);
                size_t done = 0;
                do for (size_t i = 0; i < w.run; i++, done++) {
                    size_t ia = w.ia + i * w.step_a, ib = w.ib + i * w.step_b;
                    double dy = dout[done];
                    if (node->op == OP_ADD) { ga[ia] += dy; gb[ib] += dy; }
                    else if (node->op == OP_SUB) { ga[ia] += dy; gb[ib] -= dy; }
                    else {
                        double x = l2c_load(ta->data, ta->narrow, ia), y = l2c_load(tb->data, tb->narrow, ib);
                        if (node->op == OP_MUL) { ga[ia] += dy * y; gb[ib] += dy * x; }
                        else { ga[ia] += dy / y; gb[ib] -= dy * x / (y * y); }
                    }
                } while (l2c_walk_next(&w));
                l2c_walk_end(&w);
            }
            l2c_add_grad(node->p0, ga); l2c_add_grad(node->p1, gb);
            rt_scratch_free(gb); rt_scratch_free(ga);
        } else if (node->op == OP_EXP || node->op == OP_LOG || node->op == OP_RELU) {
            double *d = (double *)l2c_buffer(node->numel, 0);
            for (size_t i = 0; i < node->numel; i++) {
                if (node->op == OP_EXP) d[i] = dout[i] * l2c_load(node->data, node->narrow, i);
                else if (node->op == OP_LOG) d[i] = dout[i] / l2c_load(ta->data, ta->narrow, i);
                else d[i] = l2c_load(ta->data, ta->narrow, i) > 0.0 ? dout[i] : 0.0;
            }
            l2c_add_grad(node->p0, d); rt_scratch_free(d);
        } else if (node->op == OP_SOFTMAX) {
            size_t last = (node->ndim > 0 && node->shape[node->ndim - 1] > 0) ? node->shape[node->ndim - 1] : 1;
            size_t rows = node->numel / last;
            double *d = (double *)l2c_buffer(node->numel, 0);
            for (size_t r = 0; r < rows; r++) {
                double dot = 0.0;
                for (size_t j = 0; j < last; j++) dot += l2c_load(node->data, node->narrow, r * last + j) * dout[r * last + j];
                for (size_t j = 0; j < last; j++) d[r * last + j] = l2c_load(node->data, node->narrow, r * last + j) * (dout[r * last + j] - dot);
            }
            l2c_add_grad(node->p0, d); rt_scratch_free(d);
        } else if (node->op == OP_SUM || node->op == OP_MEAN) {
            double sc = (node->op == OP_MEAN && ta->numel > 0) ? (dout[0] / (double)ta->numel) : dout[0];
            double *d = (double *)l2c_buffer(ta->numel, 0);
            for (size_t i = 0; i < ta->numel; i++) d[i] = sc;
            l2c_add_grad(node->p0, d); rt_scratch_free(d);
        } else if (node->op == OP_MATMUL) {
            size_t m = ta->shape[ta->ndim - 2], k = ta->shape[ta->ndim - 1], n = tb->shape[tb->ndim - 1];
            double *ga = l2c_gradient(ta->numel), *gb = l2c_gradient(tb->numel);
            if (node->numel) {
                L2CWalk w = l2c_walk(node->shape, node->ndim - 2, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2);
                const double *dy = dout;
                do for (size_t i = 0; i < w.run; i++, dy += m * n) {
                    size_t aoff = (w.ia + i * w.step_a) * m * k, boff = (w.ib + i * w.step_b) * k * n;
                    const void *a = l2c_from(ta->data, ta->narrow, aoff), *b = l2c_from(tb->data, tb->narrow, boff);
                    if (tb->narrow) l2c_matmul_grad_a(ga + aoff, dy, b, 1, m, k, n);
                    else l2c_matmul_grad_a(ga + aoff, dy, b, 0, m, k, n);
                    if (ta->narrow) l2c_matmul_grad_b(gb + boff, dy, a, 1, m, k, n);
                    else l2c_matmul_grad_b(gb + boff, dy, a, 0, m, k, n);
                } while (l2c_walk_next(&w));
                l2c_walk_end(&w);
            }
            l2c_add_grad(node->p0, ga); l2c_add_grad(node->p1, gb);
            rt_scratch_free(gb); rt_scratch_free(ga);
        } else if (node->op == OP_RESHAPE || node->op == OP_CAST) {
            l2c_add_grad(node->p0, dout);
        } else if (node->op == OP_SLICE || (node->op == OP_TRANSPOSE && node->axes)) {
            size_t nd = ta->ndim;
            size_t *ist = l2c_sizes(nd), *ost = l2c_sizes(nd);
            l2c_strides(ta->shape, nd, ist); l2c_strides(node->shape, nd, ost);
            double *gx = l2c_gradient(ta->numel);
            for (size_t flat = 0; flat < node->numel; flat++) {
                size_t rem = flat, ii = 0;
                for (size_t k = 0; k < nd; k++) {
                    size_t c = ost[k] ? (rem / ost[k]) : 0; rem = ost[k] ? (rem % ost[k]) : 0;
                    if (node->op == OP_TRANSPOSE) { ii += c * ist[node->axes[k]]; continue; }
                    if (k == node->slice_dim) c += node->slice_start;
                    ii += c * ist[k];
                }
                gx[ii] += dout[flat];
            }
            l2c_add_grad(node->p0, gx); rt_scratch_free(gx); rt_scratch_free(ost); rt_scratch_free(ist);
        }
    }
    rt_scratch_free(topo);
    return lumen_nil();
}
