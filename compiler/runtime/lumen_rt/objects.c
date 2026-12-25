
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
    l->state = 0;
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
    l->state = 0;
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
    } else if (is_shared(l)) {
        /* All of the old memory: a reader may have an earlier, higher length. */
        LumenVal *ni = xalloc_uninit(bytes), *old = l->items;
        memcpy(ni, old, l->cap * sizeof(LumenVal));
        __atomic_store_n(&l->items, ni, __ATOMIC_RELEASE);
        gc_retire(old, l->cap * sizeof(LumenVal));
    } else {
        l->items = xrealloc(l->items, bytes);
    }
    l->cap = ncap;
}

/* An item that comes last needs no mark in `state`: those before it stay. */
static __attribute__((noinline)) void list_push_shared(LumenList *l, LumenVal v) {
    gc_share(v);
    LumenLock *held = change_lock_of(l);
    lumen_lock_acq(held);
    if (l->len == l->cap) lumen_list_grow(l, l->len + 1);
    __atomic_store_n(&l->items[l->len], v, __ATOMIC_RELAXED);
    __atomic_store_n(&l->len, l->len + 1, __ATOMIC_RELEASE);
    lumen_lock_rel(held);
}
void lumen_list_push(LumenVal lst, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    if (is_shared(l)) { list_push_shared(l, v); return; }
    size_t next_len = lumen_size_add(l->len, 1, "list too large");
    if (l->len == l->cap) {
        lumen_list_grow(l, next_len);
    }
    l->items[l->len] = v;
    l->len = next_len;
}
__attribute__((noinline, cold)) static void index_fail(int64_t i, size_t len, const char *of, const char *what) {
    char msg[128];
    snprintf(msg, sizeof msg, "index out of range: %lld, but the %s has %zu %s%s", (long long)i, of, len, what,
             len == 1 ? "" : "s");
    lumen_die(msg);
}
LumenVal lumen_list_get(LumenVal lst, int64_t i) {
    LumenList *l = unbox_ptr(lst);
    LumenVal v = 0;
    if (i < 0 || !list_at(l, (size_t)i, &v)) index_fail(i, l->len, "list", "item");
    return v;
}
static __attribute__((noinline)) void list_set_shared(LumenList *l, int64_t i, LumenVal v) {
    gc_share(v);
    LumenLock *held = change_begin(l, &l->state);
    if (i < 0 || (size_t)i >= l->len) {
        size_t len = l->len;
        change_end(held, &l->state);
        index_fail(i, len, "list", "item");
    }
    __atomic_store_n(&l->items[i], v, __ATOMIC_RELAXED);
    change_end(held, &l->state);
}
void lumen_list_set(LumenVal lst, int64_t i, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    if (is_shared(l)) { list_set_shared(l, i, v); return; }
    if (i < 0 || (size_t)i >= l->len) { index_fail(i, l->len, "list", "item"); }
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

static void gc_run_finalizer(LumenObj *o) {
    if (o->kind != OBJ_STRUCT) return;
    LumenVal sv = box_ptr(o);
    void *drop_fn = lumen_find_op(sv, LUMEN_OP_DROP);
    if (drop_fn) run1(drop_fn, sv);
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
                LumenVal rv = run1(fn, v);
                return lumen_require_int(rv, "__len__ must return int");
            }
        }
    }
    die_needs("len", "a string, a list, a map or a struct with `__len__`", v);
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

static int is_enum_struct(const LumenStruct *s);
/* Missing-field error worded as the interpreter and VM word it:
   struct 'P' has no field 'y'; did you mean 'x'? */
static void lumen_die_no_field(LumenStruct *s, const char *fname) {
    if (is_enum_struct(s)) {
        char b[256];
        snprintf(b, sizeof b, "enum '%s' has no field '%s'; read the payloads of a variant with match", lumen_source_name(s->name), fname);
        lumen_die(b);
    }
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
    const char *sn = s->name ? lumen_source_name(s->name) : "?";
    if (best) snprintf(b, sizeof b, "struct '%s' has no field '%s'; did you mean '%s'?", sn, fname, best);
    else snprintf(b, sizeof b, "struct '%s' has no field '%s'", sn, fname);
    lumen_die(b);
}
/* `.field` on a value that is not a struct: worded as the interpreter and
   VM word it. Reading the value as a struct would follow garbage. */
static const char *lumen_kind_name(LumenVal v);
static void lumen_die_not_struct(const char *verb, LumenVal sv, const char *fname) {
    char msg[400];
    char advice[160] = "";
    const char *kind = lumen_kind_name(sv);
    if (!strcmp(kind, "map")) snprintf(advice, sizeof advice, "; write `[\"%.120s\"]`", fname);
    else if (!strcmp(kind, "str") && !strcmp(verb, "read") &&
             (!strcmp(fname, "message") || !strcmp(fname, "msg") || !strcmp(fname, "args")))
        snprintf(advice, sizeof advice, "; the value is the text itself");
    snprintf(msg, sizeof msg, "cannot %s field '%.120s' on %s%s", verb, fname, kind, advice);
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
    gc_write(s, v);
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
            gc_write(s, v);
            s->field_vals[idx] = v;
            return;
        }
    }
    lumen_struct_set(sv, fname, v);
}

static double as_num(LumenVal v) {
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v))    return (double)lumen_to_int(v);
    lumen_die("arithmetic on non-number");
}
/* The error for a value that `name` cannot take. `wrong_argument` in
   interp/operators.rs says the same. */
static _Noreturn void die_needs(const char *name, const char *what, LumenVal v) {
    char msg[256];
    if (name) snprintf(msg, sizeof msg, "%s() needs %s, not %.80s", name, what, lumen_kind_name(v));
    else snprintf(msg, sizeof msg, "this needs %s, not %.80s", what, lumen_kind_name(v));
    lumen_die(msg);
}
static int obj_kind(LumenVal v); /* strings.c */

/* The error for an argument of a method that has a wrong type. `wrong_type` in
   compiler/src/arity.rs says the same. */
static _Noreturn void die_argument(const char *method, const char *takes, LumenVal v) {
    char msg[192];
    snprintf(msg, sizeof msg, "%s() takes %s, got %.80s", method, takes, lumen_kind_name(v));
    lumen_die(msg);
}
static LumenStr *str_arg(LumenVal v, const char *method) {
    if (obj_kind(v) != OBJ_STR) die_argument(method, "a string", v);
    return unbox_ptr(v);
}
static int64_t int_arg(LumenVal v, const char *method) {
    if (!is_int(v)) die_argument(method, "an int", v);
    return lumen_to_int(v);
}
/* An int for a library function that cuts a float toward zero. */
static int64_t cut_arg(LumenVal v, const char *method) {
    return is_double(v) ? lumen_to_int(v) : int_arg(v, method);
}
/* A number for a library function, which the error names. */
static double rt_number(LumenVal v, const char *who) {
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v)) return (double)lumen_to_int(v);
    static __thread char message[96];
    snprintf(message, sizeof message, "%s: expected a number", who);
    lumen_die(message);
}
/* What type() says. */
static const char *lumen_kind_name(LumenVal v) {
    if (is_double(v)) return "f64";
    if (is_int(v)) return "i64";
    if (lumen_is_bool(v)) return "bool";
    if (lumen_is_nil(v)) return "nil";
    if (!lumen_is_ptr(v)) return "unknown";
    LumenObj *o = unbox_ptr(v);
    switch (o->kind) {
        case OBJ_STR: return "str";
        case OBJ_LIST: return "list";
        case OBJ_MAP: return "map";
        case OBJ_FUNC: return "fn";
        case OBJ_CBUF: return "cbuf";
        default: return lumen_source_name(((LumenStruct *)o)->name);
    }
}
/* Raise the error for operator `op` between these values. The interpreter's
   `operand_error` words it the same way. */
static _Noreturn void operand_die(LumenVal a, LumenVal b, const char *op) {
    const char *x = lumen_kind_name(a), *y = lumen_kind_name(b), *hint = "";
    if (strcmp(op, "+") == 0) {
        int xs = strcmp(x, "str") == 0, ys = strcmp(y, "str") == 0;
        if (xs != ys) hint = "; convert with str(x) or use f\"...\"";
        else if (strcmp(x, "list") == 0) hint = "; a.push(b) adds one item to a list";
    }
    char msg[256];
    snprintf(msg, sizeof msg, "unsupported operands for %s: %.80s and %.80s%s", op, x, y, hint);
    lumen_die(msg);
}
static _Noreturn void operand_die1(LumenVal a, const char *op) {
    char msg[128];
    snprintf(msg, sizeof msg, "unsupported operand for %s: %.80s", op, lumen_kind_name(a));
    lumen_die(msg);
}
/* `v` as a number, where `a` and `b` are the operands of `op`. */
static double num_of(LumenVal v, LumenVal a, LumenVal b, const char *op) {
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v)) return (double)lumen_to_int(v);
    operand_die(a, b, op);
}
/* sequences.c */
static int both_lists(LumenVal a, LumenVal b);
static LumenVal list_join(LumenVal a, LumenVal b);
static int sequence_repeat(LumenVal a, LumenVal b, LumenVal *out);

static int both_int(LumenVal a, LumenVal b) { return is_int(a) && is_int(b); }

LumenVal lumen_add(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_ADD);
        if (fn) return run2(fn, a, b);
    }
    if (lumen_is_ptr(a) && lumen_is_ptr(b)) {
        LumenObj *o = unbox_ptr(a), *p = unbox_ptr(b);
        if (o->kind == OBJ_STR && p->kind == OBJ_STR) return lumen_str_concat(a, b);
        if (both_lists(a, b)) return list_join(a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_add(lumen_to_int(a), lumen_to_int(b), INT_ADD));
    return lumen_from_double(num_of(a, a, b, "+") + num_of(b, a, b, "+"));
}
LumenVal lumen_sub(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SUB);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_sub(lumen_to_int(a), lumen_to_int(b), INT_SUB));
    return lumen_from_double(num_of(a, a, b, "-") - num_of(b, a, b, "-"));
}
LumenVal lumen_mul(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MUL);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) return lumen_from_int(lumen_i64_mul(lumen_to_int(a), lumen_to_int(b), INT_MUL));
    LumenVal repeated;
    if (sequence_repeat(a, b, &repeated)) return repeated;
    return lumen_from_double(num_of(a, a, b, "*") * num_of(b, a, b, "*"));
}
LumenVal lumen_matmul(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MATMUL);
        if (fn) return run2(fn, a, b);
    }
    lumen_die("operator '@' requires a struct implementing __matmul__");
    return lumen_nil();
}

LumenVal lumen_pow(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_POW);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) {
        int64_t base = lumen_to_int(a);
        int64_t exp = lumen_to_int(b);
        if (exp >= 0) {
            // Exponentiation by squaring.
            int64_t acc = 1;
            int64_t b = base;
            int64_t e = exp;
            while (e > 0) {
                if (e & 1) acc = lumen_i64_mul(acc, b, INT_POW);
                e >>= 1;
                if (e) b = lumen_i64_mul(b, b, INT_POW);
            }
            return lumen_from_int(acc);
        }
        return lumen_from_double(pow((double)base, (double)exp));
    }
    return lumen_from_double(pow(num_of(a, a, b, "**"), num_of(b, a, b, "**")));
}
LumenVal lumen_div(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_DIV);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("division by zero"); }
        if (av == INT64_MIN && d == -1) lumen_int_overflow(INT_DIV, 0);
        return lumen_from_int(av / d);
    }
    return lumen_from_double(num_of(a, a, b, "/") / num_of(b, a, b, "/"));
}
LumenVal lumen_floordiv(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_FLOORDIV);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("division by zero"); }
        if (av == INT64_MIN && d == -1) lumen_int_overflow(INT_FLOORDIV, 0);
        int64_t q = av / d;
        int64_t r = av % d;
        if (r != 0 && ((av ^ d) < 0)) q -= 1;
        return lumen_from_int(q);
    }
    return lumen_from_double(floor(num_of(a, a, b, "//") / num_of(b, a, b, "//")));
}
LumenVal lumen_mod(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_MOD);
        if (fn) return run2(fn, a, b);
    }
    if (both_int(a, b)) {
        int64_t av = lumen_to_int(a);
        int64_t d = lumen_to_int(b);
        if (d == 0) { lumen_die("modulo by zero"); }
        if (av == INT64_MIN && d == -1) return lumen_from_int(0);
        return lumen_from_int(av % d);
    }
    double bb = num_of(b, a, b, "%");
    return lumen_from_double(fmod(num_of(a, a, b, "%"), bb));
}
LumenVal lumen_neg(LumenVal a) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_NEG);
        if (fn) return run1(fn, a);
    }
    if (is_int(a)) return lumen_from_int(lumen_i64_sub(0, lumen_to_int(a), INT_NEG));
    if (!is_double(a)) operand_die1(a, "-");
    return lumen_from_double(-as_num(a));
}
LumenVal lumen_bitnot(LumenVal a) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITNOT);
        if (fn) return run1(fn, a);
    }
    if (!is_int(a)) operand_die1(a, "~");
    int64_t ia = lumen_to_int(a);
    return lumen_from_int(~ia);
}
LumenVal lumen_bitand(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITAND);
        if (fn) return run2(fn, a, b);
    }
    if (!both_int(a, b)) operand_die(a, b, "&");
    return lumen_from_int(lumen_to_int(a) & lumen_to_int(b));
}
LumenVal lumen_bitor(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITOR);
        if (fn) return run2(fn, a, b);
    }
    if (!both_int(a, b)) operand_die(a, b, "|");
    return lumen_from_int(lumen_to_int(a) | lumen_to_int(b));
}
LumenVal lumen_bitxor(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_BITXOR);
        if (fn) return run2(fn, a, b);
    }
    if (!both_int(a, b)) operand_die(a, b, "^");
    return lumen_from_int(lumen_to_int(a) ^ lumen_to_int(b));
}
LumenVal lumen_shl(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SHL);
        if (fn) return run2(fn, a, b);
    }
    if (!both_int(a, b)) operand_die(a, b, "<<");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 64) return lumen_from_int(0);
    return lumen_from_int((int64_t)((uint64_t)ia << (unsigned)ib));
}
LumenVal lumen_shr(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_SHR);
        if (fn) return run2(fn, a, b);
    }
    if (!both_int(a, b)) operand_die(a, b, ">>");
    int64_t ia = lumen_to_int(a);
    int64_t ib = lumen_to_int(b);
    if (ib < 0) lumen_die("negative shift count");
    if (ib >= 64) return lumen_from_int(ia < 0 ? -1 : 0);
    return lumen_from_int(ia >> (unsigned)ib);
}

static int num_cmp_op(LumenVal a, LumenVal b, const char *op);
static int is_str(LumenVal v) {
    return lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_STR;
}
static int is_num(LumenVal v) { return is_int(v) || is_double(v); }
/* The order of two numbers for sort, min and max. It is exact, also between a
   large integer and a float, and NaN comes after every other number. The same
   as `order::numbers` in the compiler. */
static int num_order(LumenVal a, LumenVal b) {
    if (both_int(a, b)) {
        int64_t x = lumen_to_int(a), y = lumen_to_int(b);
        return x < y ? -1 : x > y;
    }
    if (is_int(b)) return -num_order(b, a);
    double y = lumen_to_double(b);
    if (is_double(a)) {
        double x = lumen_to_double(a);
        if (x != x || y != y) return (x != x) - (y != y);
        return x < y ? -1 : x > y;
    }
    if (y != y || y >= 9223372036854775808.0) return -1;
    if (y < -9223372036854775808.0) return 1;
    int64_t x = lumen_to_int(a), whole = (int64_t)y;
    if (x != whole) return x < whole ? -1 : 1;
    double rest = y - (double)whole;
    return rest > 0 ? -1 : rest < 0;
}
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
    double x = op ? num_of(a, a, b, op) : as_num(a), y = op ? num_of(b, a, b, op) : as_num(b);
    /* Every comparison with NaN is false. */
    if (x != x || y != y) return op && op[0] == '<' ? 1 : -1;
    return x < y ? -1 : (x > y ? 1 : 0);
}
int lumen_truthy(LumenVal v);

#define NO_ORDER                                                                    \
    "these values have no order: use all numbers, all strings, lists of these, or " \
    "structs with `__lt__`"
/* In equality.c. */
static int items_eq(LumenVal a, LumenVal b, int depth);
static int lists_ordered(LumenVal a, LumenVal b, char op, int or_equal);
static _Noreturn void compare_too_deep(void);
#define COMPARE_DEPTH 200

/* The order of two values for sort, min, max and heaps: numbers, strings, lists
   item by item, and structs by their `__lt__`, which may run any code. Values
   without an order raise the error of the operator `op`, or NO_ORDER for sort
   and heaps, which give NULL. */
static int value_order(LumenVal a, LumenVal b, int depth, const char *op) {
    if (is_num(a) && is_num(b)) return num_order(a, b);
    if (is_str(a) && is_str(b)) return str_cmp((LumenStr *)unbox_ptr(a), (LumenStr *)unbox_ptr(b));
    if (lumen_is_ptr(a) && lumen_is_ptr(b) && ((LumenObj *)unbox_ptr(a))->kind == OBJ_LIST
        && ((LumenObj *)unbox_ptr(b))->kind == OBJ_LIST) {
        if (a == b) return 0;
        if (depth == COMPARE_DEPTH) compare_too_deep();
        LumenList *x = (LumenList *)unbox_ptr(a), *y = (LumenList *)unbox_ptr(b);
        LumenVal xi, yi;
        for (size_t i = 0; ; i++) {
            int more_x = list_at(x, i, &xi), more_y = list_at(y, i, &yi);
            if (!more_x || !more_y) return more_x - more_y;
            /* Items that are equal need no order, as in `[nil, 1]`. */
            if (!(is_num(xi) && is_num(yi)) && !(is_str(xi) && is_str(yi)) && items_eq(xi, yi, 0)) continue;
            int order = value_order(xi, yi, depth + 1, op);
            if (order != 0) return order;
        }
    }
    if (lumen_has_ops) {
        void *less_a = lumen_find_op(a, LUMEN_OP_LT), *less_b = lumen_find_op(b, LUMEN_OP_LT);
        if (less_a && lumen_truthy(run2(less_a, a, b))) return -1;
        if (less_b && lumen_truthy(run2(less_b, b, a))) return 1;
        if (less_a || less_b) return 0;
    }
    if (op) operand_die(a, b, op);
    lumen_die(NO_ORDER);
}

LumenVal lumen_lt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LT);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, a, b)));
    }
    if (both_lists(a, b)) return lumen_bool(lists_ordered(a, b, '<', 0));
    return lumen_bool(num_cmp_op(a, b, "<") < 0);
}
LumenVal lumen_le(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_LE);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(run2(lt_fn, b, a)));
    }
    if (both_lists(a, b)) return lumen_bool(lists_ordered(a, b, '<', 1));
    return lumen_bool(num_cmp_op(a, b, "<=") <= 0);
}
LumenVal lumen_gt(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GT);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, a, b)));
        void *lt_fn = lumen_find_op(b, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(lumen_truthy(run2(lt_fn, b, a)));
    }
    if (both_lists(a, b)) return lumen_bool(lists_ordered(a, b, '>', 0));
    return lumen_bool(num_cmp_op(a, b, ">") > 0);
}
LumenVal lumen_ge(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_GE);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, a, b)));
        void *lt_fn = lumen_find_op(a, LUMEN_OP_LT);
        if (lt_fn) return lumen_bool(!lumen_truthy(run2(lt_fn, a, b)));
    }
    if (both_lists(a, b)) return lumen_bool(lists_ordered(a, b, '>', 1));
    return lumen_bool(num_cmp_op(a, b, ">=") >= 0);
}

int lumen_truthy(LumenVal v) {
    if (lumen_is_bool(v)) return (int)(v & 1);
    if (lumen_is_nil(v))  return 0;
    if (lumen_has_ops) {
        void *fn = lumen_find_op(v, LUMEN_OP_BOOL);
        if (fn) {
            LumenVal rv = run1(fn, v);
            if (!lumen_is_bool(rv)) lumen_die("__bool__ must return bool");
            return (int)(rv & 1);
        }
    }
    {
        LumenObj *o = lumen_is_ptr(v) ? unbox_ptr(v) : NULL;
        int number = is_double(v) || is_int(v);
        int sized = o && (o->kind == OBJ_STR || o->kind == OBJ_LIST || o->kind == OBJ_MAP);
        char msg[200];
        snprintf(msg, sizeof msg, "condition must be a bool, got %.80s; compare it, as in %s", lumen_kind_name(v),
                 number ? "`x != 0`" : sized ? "`len(x) > 0` or `x != nil`" : "`x != nil`");
        lumen_die(msg);
    }
}

/* The equality of map keys, and of values that are not two lists or maps. */
static int contents_eq(LumenVal a, LumenVal b, int depth); /* equality.c */
static int counts_by_payload(LumenVal v);                 /* enum_values.c */
static int enums_eq(LumenVal a, LumenVal b, int depth);
static int keys_eq(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_EQ);
        if (fn) return lumen_truthy(run2(fn, a, b));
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
        if (oa->kind == OBJ_LIST || oa->kind == OBJ_MAP) return contents_eq(a, b, 0);
        if (counts_by_payload(a)) return enums_eq(a, b, 0);
        // The same object matched the pointer check above, and distinct
        // objects are unequal. The interpreter's values_eq does the same.
        return 0;
    }
    return 0;
}

/* What `==` says: lists and maps are equal when their contents are. */
static int vals_eq(LumenVal a, LumenVal b) {
    if (lumen_is_ptr(a) && lumen_is_ptr(b) && a != b) {
        int kind = ((LumenObj *)unbox_ptr(a))->kind;
        if (kind == OBJ_LIST || kind == OBJ_MAP) return contents_eq(a, b, 0);
    }
    return keys_eq(a, b);
}
LumenVal lumen_eq(LumenVal a, LumenVal b) { return lumen_bool(vals_eq(a, b)); }
LumenVal lumen_ne(LumenVal a, LumenVal b) {
    if (lumen_has_ops) {
        void *fn = lumen_find_op(a, LUMEN_OP_NE);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, a, b)));
    }
    return lumen_bool(!vals_eq(a, b));
}
