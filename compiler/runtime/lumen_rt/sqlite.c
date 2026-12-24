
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
    HMODULE m = system_library("winsqlite3.dll");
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
        l2b_dbs = (void **)rt_grow(l2b_dbs, nc * sizeof(void *));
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
static LumenVal l2b_sq_rows(void *db, void *stmt, const char *who) {
    int ncols = l2b_sq.col_cnt(stmt);
    LumenVal rows = lumen_list_new(0);
    int rc;
    while ((rc = l2b_sq.step(stmt)) == 100) {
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
    /* A step that fails raises, so that a part of the rows is never the answer. */
    if (rc != 101) { /* SQLITE_DONE */
        char msg[512];
        snprintf(msg, sizeof msg, "%s: %s", who, l2b_sq.errmsg ? l2b_sq.errmsg(db) : "step failed");
        l2b_sq.fin(stmt);
        lumen_die(msg);
    }
    l2b_sq.fin(stmt);
    return rows;
}
LumenVal lumen_sqlite_query(LumenVal dv, LumenVal sv) {
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) lumen_die("sqlite.query: invalid database handle");
    void *stmt = NULL;
    if (l2b_sq.prep(l2b_dbs[h], lumen_cstr(sv), -1, &stmt, NULL) != 0 || !stmt) lumen_die("sqlite.query: prepare failed");
    return l2b_sq_rows(l2b_dbs[h], stmt, "sqlite.query");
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
    LumenList *l = list_steady(params);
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
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) lumen_die("sqlite.query_params: invalid database handle");
    const char *err = NULL;
    void *stmt = l2b_sq_prepare_bound(l2b_dbs[h], sv, params, &err);
    if (!stmt) {
        char msg[512];
        snprintf(msg, sizeof msg, "sqlite.query_params: %s", err ? err : "failed");
        lumen_die(msg);
    }
    return l2b_sq_rows(l2b_dbs[h], stmt, "sqlite.query_params");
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

/* The product, or one more than the largest tensor when it is larger. */
static size_t l2c_shape_numel(const size_t *sh, size_t nd) {
    size_t p = 1;
    for (size_t i = 0; i < nd; i++) if (!sh[i]) return 0;
    for (size_t i = 0; i < nd; i++) {
        if (sh[i] > RT_TENSOR_MAX / p) return RT_TENSOR_MAX + 1;
        p *= sh[i];
    }
    return p;
}
static void l2c_strides(const size_t *sh, size_t nd, size_t *st) {
    if (nd == 0) return;
    st[nd - 1] = 1;
    for (size_t i = nd - 1; i > 0; i--) st[i - 1] = st[i] * sh[i];
}
static size_t *l2c_parse_shape(LumenVal lv, size_t *out_nd, const char *who) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die(who);
    LumenList *l = list_steady(lv);
    *out_nd = l->len;
    size_t *sh = (size_t *)rt_alloc((l->len ? l->len : 1) * sizeof(size_t));
    for (size_t i = 0; i < l->len; i++) {
        int64_t d = lumen_to_int(l->items[i]);
        if (d < 0) { free(sh); lumen_die("tensor.nd: negative dimension"); }
        sh[i] = (size_t)d;
        if (sh[i] > RT_TENSOR_MAX) { free(sh); rt_handle_die("tensor.nd", "a tensor has at most 268435456 elements"); }
    }
    if (l2c_shape_numel(sh, l->len) > RT_TENSOR_MAX) { free(sh); rt_handle_die("tensor.nd", "a tensor has at most 268435456 elements"); }
    return sh;
}
static int64_t l2c_alloc(size_t nd, const size_t *sh, L2CDType dt, size_t numel, double *data, int rg, L2CTapeOp op, int64_t p0, int64_t p1) {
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
    t->data = data;
    return id;
}
static L2CNdTensor *l2c_get(int64_t h, const char *who) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active) rt_handle_die(who, "invalid or freed tensor handle");
    return &l2c_tab[h];
}

static size_t *l2c_broadcast_shape(const size_t *a, size_t na, const size_t *b, size_t nb, size_t *out_nd, const char *who) {
    size_t nd = na > nb ? na : nb;
    *out_nd = nd;
    size_t *out = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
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
    size_t *pa = (size_t *)rt_alloc((ond ? ond : 1) * sizeof(size_t));
    size_t *pb = (size_t *)rt_alloc((ond ? ond : 1) * sizeof(size_t));
    size_t *sa = (size_t *)rt_alloc((ond ? ond : 1) * sizeof(size_t));
    size_t *sb = (size_t *)rt_alloc((ond ? ond : 1) * sizeof(size_t));
    size_t *so = (size_t *)rt_alloc((ond ? ond : 1) * sizeof(size_t));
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
    double *data = (double *)rt_alloc_zero(n ? n : 1, sizeof(double));
    int64_t id = l2c_alloc(nd, sh, dt, n, data, 0, OP_LEAF, 0, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_ones(LumenVal sv, LumenVal dv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_ones");
    L2CDType dt; if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) { free(sh); lumen_die("tensor.nd_ones: unknown dtype"); }
    size_t n = l2c_shape_numel(sh, nd); double one = l2c_quantize(dt, 1.0);
    double *data = (double *)rt_alloc((n ? n : 1) * sizeof(double));
    for (size_t i = 0; i < n; i++) data[i] = one;
    int64_t id = l2c_alloc(nd, sh, dt, n, data, 0, OP_LEAF, 0, 0);
    free(sh); return lumen_from_int(id);
}
LumenVal lumen_tensor_nd_from_list(LumenVal sv, LumenVal dv, LumenVal vv) {
    size_t nd = 0; size_t *sh = l2c_parse_shape(sv, &nd, "tensor.nd_from_list");
    L2CDType dt; if (!l2c_parse_dtype(lumen_cstr(dv), &dt)) { free(sh); lumen_die("tensor.nd_from_list: unknown dtype"); }
    if (!lumen_is_ptr(vv) || obj_kind(vv) != OBJ_LIST) { free(sh); lumen_die("tensor.nd_from_list: expected list"); }
    LumenList *vs = list_steady(vv);
    size_t n = l2c_shape_numel(sh, nd);
    if (vs->len != n) { free(sh); lumen_die("tensor.nd_from_list: element count mismatch"); }
    double *data = (double *)rt_alloc((n ? n : 1) * sizeof(double));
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
    double *data = (double *)rt_alloc((t->numel ? t->numel : 1) * sizeof(double));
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
        free(axes); axes = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
        for (size_t i = 0; i < nd; i++) axes[i] = nd - 1 - i;
    } else if (axn != nd) { free(axes); lumen_die("tensor.nd_transpose: axes length mismatch"); }
    size_t *osh = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ist = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ost = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    for (size_t k = 0; k < nd; k++) {
        if (axes[k] >= nd) { free(osh); free(ist); free(ost); free(axes); lumen_die("tensor.nd_transpose: invalid axis"); }
        osh[k] = t->shape[axes[k]];
    }
    l2c_strides(t->shape, nd, ist); l2c_strides(osh, nd, ost);
    double *data = (double *)rt_alloc((t->numel ? t->numel : 1) * sizeof(double));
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
    size_t *osh = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    memcpy(osh, t->shape, nd * sizeof(size_t)); osh[dim] = e - s;
    size_t n = l2c_shape_numel(osh, nd);
    size_t *ist = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    size_t *ost = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
    l2c_strides(t->shape, nd, ist); l2c_strides(osh, nd, ost);
    double *data = (double *)rt_alloc((n ? n : 1) * sizeof(double));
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
    double *data = (double *)rt_alloc((t->numel ? t->numel : 1) * sizeof(double));
    for (size_t i = 0; i < t->numel; i++) data[i] = l2c_quantize(dt, t->data[i]);
    int rg = t->requires_grad && !l2c_dtype_is_int(dt);
    size_t nd = t->ndim; size_t *sh = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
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
    size_t *ia = (size_t *)rt_alloc((n ? n : 1) * sizeof(size_t));
    size_t *ib = (size_t *)rt_alloc((n ? n : 1) * sizeof(size_t));
    l2c_bcast_pair(osh, ond, ta->shape, ta->ndim, tb->shape, tb->ndim, ia, ib);
    double *data = (double *)rt_alloc((n ? n : 1) * sizeof(double));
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
    double *data = (double *)rt_alloc((t->numel ? t->numel : 1) * sizeof(double));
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
    size_t nd = t->ndim; size_t *sh = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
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
    double *data = (double *)rt_alloc(sizeof(double)); data[0] = l2c_quantize(dt, s);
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
    size_t *ia = (size_t *)rt_alloc((bn ? bn : 1) * sizeof(size_t));
    size_t *ib = (size_t *)rt_alloc((bn ? bn : 1) * sizeof(size_t));
    l2c_bcast_pair(bsh, bnd, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, ia, ib);
    L2CDType dt = l2c_promote(ta->dtype, tb->dtype);
    double *data = (double *)calloc((bn * m * n != 0 ? bn * m * n : 1), sizeof(double));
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
    size_t *osh = (size_t *)rt_alloc(ond * sizeof(size_t));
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
    double *data = (double *)rt_alloc((t->numel ? t->numel : 1) * sizeof(double));
    if (t->numel) memcpy(data, t->grad, t->numel * sizeof(double));
    return lumen_from_int(l2c_alloc(t->ndim, t->shape, gd, t->numel, data, 0, OP_LEAF, 0, 0));
}

static void l2c_add_grad(int64_t h, const double *d) {
    if (h <= 0 || (size_t)h >= l2c_len || !l2c_tab[h].active || !l2c_tab[h].requires_grad) return;
    L2CNdTensor *t = &l2c_tab[h];
    if (!t->has_grad) { t->grad = (double *)rt_alloc_zero(t->numel ? t->numel : 1, sizeof(double)); t->has_grad = 1; }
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
    free(loss->grad); loss->grad = (double *)rt_alloc((loss->numel ? loss->numel : 1) * sizeof(double));
    for (size_t i = 0; i < loss->numel; i++) loss->grad[i] = 1.0;
    loss->has_grad = 1;
    uint8_t *vis = (uint8_t *)rt_alloc_zero(l2c_len, 1);
    int64_t *topo = (int64_t *)rt_alloc(l2c_len * sizeof(int64_t));
    size_t tn = 0; l2c_dfs(lh, vis, topo, &tn); free(vis);
    for (size_t ti = tn; ti > 0; ti--) {
        L2CNdTensor *node = &l2c_tab[topo[ti - 1]];
        if (!node->has_grad || !node->grad) continue;
        const double *dout = node->grad;
        if (node->op == OP_ADD || node->op == OP_SUB || node->op == OP_MUL || node->op == OP_DIV) {
            L2CNdTensor *ta = &l2c_tab[node->p0], *tb = &l2c_tab[node->p1];
            size_t *ia = (size_t *)rt_alloc((node->numel ? node->numel : 1) * sizeof(size_t));
            size_t *ib = (size_t *)rt_alloc((node->numel ? node->numel : 1) * sizeof(size_t));
            l2c_bcast_pair(node->shape, node->ndim, ta->shape, ta->ndim, tb->shape, tb->ndim, ia, ib);
            double *ga = (double *)rt_alloc_zero(ta->numel ? ta->numel : 1, sizeof(double));
            double *gb = (double *)rt_alloc_zero(tb->numel ? tb->numel : 1, sizeof(double));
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
            double *d = (double *)rt_alloc((node->numel ? node->numel : 1) * sizeof(double));
            for (size_t i = 0; i < node->numel; i++) {
                if (node->op == OP_EXP) d[i] = dout[i] * node->data[i];
                else if (node->op == OP_LOG) d[i] = dout[i] / tx->data[i];
                else d[i] = tx->data[i] > 0.0 ? dout[i] : 0.0;
            }
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_SOFTMAX) {
            size_t last = (node->ndim > 0 && node->shape[node->ndim - 1] > 0) ? node->shape[node->ndim - 1] : 1;
            size_t rows = last ? (node->numel / last) : 0;
            double *d = (double *)rt_alloc((node->numel ? node->numel : 1) * sizeof(double));
            for (size_t r = 0; r < rows; r++) {
                double dot = 0.0;
                for (size_t j = 0; j < last; j++) dot += node->data[r * last + j] * dout[r * last + j];
                for (size_t j = 0; j < last; j++) d[r * last + j] = node->data[r * last + j] * (dout[r * last + j] - dot);
            }
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_SUM || node->op == OP_MEAN) {
            L2CNdTensor *tx = &l2c_tab[node->p0];
            double sc = (node->op == OP_MEAN && tx->numel > 0) ? (dout[0] / (double)tx->numel) : dout[0];
            double *d = (double *)rt_alloc((tx->numel ? tx->numel : 1) * sizeof(double));
            for (size_t i = 0; i < tx->numel; i++) d[i] = sc;
            l2c_add_grad(node->p0, d); free(d);
        } else if (node->op == OP_MATMUL) {
            L2CNdTensor *ta = &l2c_tab[node->p0], *tb = &l2c_tab[node->p1];
            size_t m = ta->shape[ta->ndim - 2], k = ta->shape[ta->ndim - 1], n = tb->shape[tb->ndim - 1];
            size_t bnd = node->ndim - 2, bn = l2c_shape_numel(node->shape, bnd);
            size_t *ia = (size_t *)rt_alloc((bn ? bn : 1) * sizeof(size_t));
            size_t *ib = (size_t *)rt_alloc((bn ? bn : 1) * sizeof(size_t));
            l2c_bcast_pair(node->shape, bnd, ta->shape, ta->ndim - 2, tb->shape, tb->ndim - 2, ia, ib);
            double *ga = (double *)rt_alloc_zero(ta->numel ? ta->numel : 1, sizeof(double));
            double *gb = (double *)rt_alloc_zero(tb->numel ? tb->numel : 1, sizeof(double));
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
            size_t *ist = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
            size_t *ost = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
            l2c_strides(tx->shape, nd, ist); l2c_strides(node->shape, nd, ost);
            double *gx = (double *)rt_alloc_zero(tx->numel ? tx->numel : 1, sizeof(double));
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
            size_t *ist = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
            size_t *ost = (size_t *)rt_alloc((nd ? nd : 1) * sizeof(size_t));
            l2c_strides(tx->shape, nd, ist); l2c_strides(node->shape, nd, ost);
            double *gx = (double *)rt_alloc_zero(tx->numel ? tx->numel : 1, sizeof(double));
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
