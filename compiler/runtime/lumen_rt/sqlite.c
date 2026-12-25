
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
    if (l2b_sq.open(rt_text_arg(pv), &db) != 0 || !db) return lumen_from_int(-1);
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
    rt_text_arg(sv);   /* raises when it is no string */
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) return lumen_false();
    char *err = NULL;
    int rc = l2b_sq.exec(l2b_dbs[h], rt_text_arg(sv), NULL, NULL, &err);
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
    rt_text_arg(sv);   /* raises when it is no string */
    int64_t h = lumen_to_int(dv);
    if (!l2b_load_sqlite() || h <= 0 || (size_t)h >= l2b_dbs_cap || !l2b_dbs[h]) lumen_die("sqlite.query: invalid database handle");
    void *stmt = NULL;
    if (l2b_sq.prep(l2b_dbs[h], rt_text_arg(sv), -1, &stmt, NULL) != 0 || !stmt) lumen_die("sqlite.query: prepare failed");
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
    if (l2b_sq.prep(db, rt_text_arg(sv), -1, &stmt, NULL) != 0 || !stmt) {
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
    rt_text_arg(sv);   /* raises when it is no string */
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
    rt_text_arg(sv);   /* raises when it is no string */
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
