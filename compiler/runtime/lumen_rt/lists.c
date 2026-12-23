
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
    char msg[128];
    snprintf(msg, sizeof msg, "cannot index %.80s", lumen_kind_name(obj));
    lumen_die(msg);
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
    snprintf(b, sizeof b, "no method '%s' on struct '%s'", t->method, lumen_source_name(s->name));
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
