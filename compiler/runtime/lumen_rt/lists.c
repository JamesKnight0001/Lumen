
/* list.copy / extend / clear / remove(value). */
static LumenList *lumen_require_list(LumenVal v, const char *what) {
    if (!lumen_is_ptr(v) || ((LumenObj *)unbox_ptr(v))->kind != OBJ_LIST) lumen_die(what);
    return unbox_ptr(v);
}
LumenVal lumen_list_copy(LumenVal lv) {
    if (obj_kind(lv) == OBJ_MAP) return lumen_map_copy(lv);
    LumenList *l = lumen_require_list(lv, "copy() requires a list");
    if (is_shared(l)) return box_ptr(list_copy_shared(l));
    LumenVal out = lumen_list_new((int64_t)(l->len ? l->len : 4));
    LumenList *o = unbox_ptr(out);
    if (l->len) memcpy(o->items, l->items, l->len * sizeof(LumenVal));
    o->len = l->len;
    return out;
}
LumenVal lumen_list_extend(LumenVal lv, LumenVal ov) {
    LumenList *l = lumen_require_list(lv, "extend() requires a list");
    if (obj_kind(ov) != OBJ_LIST) die_argument("extend", "a list", ov);
    LumenList *o = unbox_ptr(ov);
    if (is_shared(l)) {
        o = list_steady(ov);
        for (size_t i = 0; i < o->len; i++) gc_share(o->items[i]);
        LumenLock *held = change_begin(l, &l->state);
        size_t len = l->len + o->len;
        if (len > l->cap) lumen_list_grow(l, len);
        items_move(l, l->items + l->len, o->items, o->len);
        __atomic_store_n(&l->len, len, __ATOMIC_RELEASE);
        change_end(held, &l->state);
        return lumen_nil();
    }
    o = list_steady(ov);
    size_t n = o->len; /* fixed first: xs.extend(xs) grows the same list */
    for (size_t i = 0; i < n; i++) lumen_list_push(lv, o->items[i]);
    return lumen_nil();
}
LumenVal lumen_list_clear(LumenVal lv) {
    if (obj_kind(lv) == OBJ_MAP) return lumen_map_clear(lv);
    LumenList *l = lumen_require_list(lv, "clear() requires a list");
    LumenLock *held = change_begin(l, &l->state);
    __atomic_store_n(&l->len, 0, __ATOMIC_RELEASE);
    change_end(held, &l->state);
    return lumen_nil();
}
static LumenVal lumen_list_remove_value(LumenVal lv, LumenVal v) {
    LumenList *l = unbox_ptr(lv);
    for (;;) {
        /* The search may run an `__eq__`, so it takes no lock. */
        LumenList *s = list_steady(lv);
        size_t i = 0;
        while (i < s->len && !vals_eq(s->items[i], v)) i++;
        if (i >= s->len) lumen_die("list.remove: value not in list");
        LumenVal item = s->items[i];
        LumenLock *held = change_begin(l, &l->state);
        if (s != l) for (i = 0; i < l->len && l->items[i] != item;) i++;
        int found = i < l->len;
        if (found) {
            items_move(l, &l->items[i], &l->items[i + 1], l->len - i - 1);
            __atomic_store_n(&l->len, l->len - 1, __ATOMIC_RELEASE);
        }
        change_end(held, &l->state);
        if (found) return lumen_nil();
        /* Another thread has removed it: is there one more? */
    }
}

LumenVal lumen_map_remove(LumenVal mv, LumenVal key) {
    /* `remove` on a list removes the first equal element. */
    if (lumen_is_ptr(mv) && ((LumenObj *)unbox_ptr(mv))->kind == OBJ_LIST) return lumen_list_remove_value(mv, key);
    LumenVal v = lumen_nil();
    map_take(as_map(mv), key, &v);
    return v;
}

/* `obj[key]` for what is no list or map. Apart from lumen_index_get, which every
   `xs[i]` calls, so that its registers and buffers cost nothing there. */
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
static LumenVal index_get_other(LumenVal obj, LumenVal key, int k) {
    if (k == OBJ_STRUCT && lumen_has_ops) {
        void *fn = lumen_find_op(obj, LUMEN_OP_GETITEM);
        if (fn) return run2(fn, obj, key);
    }
    if (k == OBJ_STR) {
        LumenStr *s = (LumenStr *)unbox_ptr(obj);
        int64_t i = lumen_require_int(key, "string index must be int");
        if (i < 0 || (size_t)i >= s->len) { index_fail(i, s->len, "string", "byte"); }
        char c = s->data[i];
        return lumen_str_new_len(&c, 1);
    }
    char msg[128];
    snprintf(msg, sizeof msg, "cannot index %.80s", lumen_kind_name(obj));
    lumen_die(msg);
}
LumenVal lumen_index_get(LumenVal obj, LumenVal key) {
    int k = obj_kind(obj);
    if (k == OBJ_LIST) return lumen_list_get(obj, lumen_require_int(key, "list index must be int"));
    if (k == OBJ_MAP) return lumen_map_index_get(obj, key);
    return index_get_other(obj, key, k);
}
void lumen_index_set(LumenVal obj, LumenVal key, LumenVal val) {
    int k = obj_kind(obj);
    if (k == OBJ_STRUCT && lumen_has_ops) {
        void *fn = lumen_find_op(obj, LUMEN_OP_SETITEM);
        if (fn) {
            run3(fn, obj, key, val);
            return;
        }
    }
    if (k == OBJ_MAP) { lumen_map_set(obj, key, val); return; }
    if (k == OBJ_LIST) {
        lumen_list_set(obj, lumen_require_int(key, "list index must be int"), val);
        return;
    }
    char msg[128];
    snprintf(msg, sizeof msg, "cannot set an item of %.80s", lumen_kind_name(obj));
    lumen_die(msg);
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

/* The length of a list that a loop may read through lumen_list_items_ptr. For
   one that other threads can change it is -1, and the loop uses a copy. */
int64_t lumen_list_len_fast(LumenVal obj) {
    if (obj_kind(obj) != OBJ_LIST || is_shared(unbox_ptr(obj))) return -1;
    return (int64_t)((LumenList *)unbox_ptr(obj))->len;
}

/* What a loop goes over. A list and a map stay the value itself, not a copy,
   so the loop sees what its body changes. Those that several threads can reach
   are copied, as another thread may change them at any time. */
static LumenVal iter_prep(LumenVal obj) {
    int k = obj_kind(obj);
    if (k == OBJ_STR) return lumen_str_chars(obj);
    if (k == OBJ_MAP && is_shared(unbox_ptr(obj))) return lumen_map_keys(obj);
    if (k == OBJ_LIST && is_shared(unbox_ptr(obj))) return box_ptr(list_copy_shared((LumenList *)unbox_ptr(obj)));
    return obj;
}

LumenVal lumen_iter_start(LumenVal target) {
    if (lumen_has_ops && obj_kind(target) == OBJ_STRUCT) {
        void *iter_fn = lumen_find_op(target, LUMEN_OP_ITER);
        if (iter_fn) {
            target = run1(iter_fn, target);
        }
        if (obj_kind(target) == OBJ_STRUCT) {
            if (lumen_find_op(target, LUMEN_OP_STEP) || lumen_find_op(target, LUMEN_OP_NEXT)) {
                return target;
            }
        }
    }
    return iter_prep(target);
}

/* The next key of a loop over the map. `state` starts at 0 and holds the slot
   to go on from below a count that grows with each added or removed key, as in
   `LumenMap::next_key` of src/interp.rs. */
static int map_next_key(LumenVal v, int64_t *state, LumenVal *key) {
    LumenMap *m = map_steady(v);
    uint32_t changes = (uint32_t)(2 * m->used - m->len);
    size_t slot = (uint32_t)*state;
    if (slot > 0 && changes != (uint32_t)((uint64_t)*state >> 32))
        lumen_die("the map changed its size during the loop; loop over its `.keys()` to add or remove meanwhile");
    const LumenMapEntry *entry = map_next_entry(m, &slot);
    if (!entry) return 0;
    *key = key_copy(entry->key);
    *state = (int64_t)((uint64_t)changes << 32 | slot);
    return 1;
}

int64_t lumen_iter_next(LumenVal it, int64_t *idx, LumenVal *out) {
    int k = obj_kind(it);
    if (k == OBJ_MAP) return map_next_key(it, idx, out);
    if (k == OBJ_LIST) {
        LumenList *l = (LumenList *)unbox_ptr(it);
        if (!list_at(l, (size_t)*idx, out)) return 0;
        ++*idx;
        return 1;
    }
    if (lumen_has_ops && k == OBJ_STRUCT) {
        void *step_fn = lumen_find_op(it, LUMEN_OP_STEP);
        if (step_fn) {
            LumenVal ok = run1(step_fn, it);
            if (!lumen_truthy(ok)) return 0;
            *out = lumen_struct_get(it, "__val");
            return 1;
        }
        void *next_fn = lumen_find_op(it, LUMEN_OP_NEXT);
        if (next_fn) {
            LumenVal v = run1(next_fn, it);
            if (lumen_is_nil(v)) return 0;
            *out = v;
            return 1;
        }
    }
    lumen_die("for-loop target is not iterable");
    return 0;
}

/* `sum`, `min`, `max` and `in` go through a value like a `for` loop. The
   interpreter has the same in src/interp/iterate.rs. */
static int can_loop(LumenVal v) {
    int k = obj_kind(v);
    if (k == OBJ_LIST || k == OBJ_MAP || k == OBJ_STR) return 1;
    return k == OBJ_STRUCT && lumen_has_ops
        && (lumen_find_op(v, LUMEN_OP_ITER) || lumen_find_op(v, LUMEN_OP_STEP) || lumen_find_op(v, LUMEN_OP_NEXT));
}

/* The list of items for the builtin function `name`; a list is itself. */
static LumenVal items_of(LumenVal v, const char *name) {
    if (obj_kind(v) == OBJ_LIST) return v;
    if (!can_loop(v)) {
        char msg[256];
        snprintf(msg, sizeof msg,
                 "%s() needs a list, a generator or another value that a `for` loop goes through, not %.80s",
                 name, lumen_kind_name(v));
        lumen_die(msg);
    }
    LumenVal from = lumen_iter_start(v), items = lumen_list_new(4), item;
    int64_t at = 0;
    while (lumen_iter_next(from, &at, &item)) lumen_list_push(items, item);
    return items;
}

/* `target in value` for a struct without `__contains__`; it stops at the first
   item that is equal. */
static int loop_contains(LumenVal value, LumenVal target) {
    if (!can_loop(value)) lumen_die("'in' requires a list, map, string, generator, or __contains__ struct");
    LumenVal from = lumen_iter_start(value), item;
    int64_t at = 0;
    while (lumen_iter_next(from, &at, &item))
        if (items_eq(item, target, 0)) return 1;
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

static int64_t slice_bound(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    char msg[256];
    const char *hint = lumen_is_nil(v) ? "; leave it out for the start or the end, as in `xs[:]`" : "";
    snprintf(msg, sizeof msg, "a slice bound must be an int, got %.80s%s", lumen_kind_name(v), hint);
    lumen_die(msg);
    return 0;
}

/* `obj[lo:hi]`. For a bound that is absent, the compiler gives 0 or a number
   larger than every length. */
LumenVal lumen_slice(LumenVal obj, LumenVal lov, LumenVal hiv) {
    int kind = obj_kind(obj);
    int64_t len = 0;
    LumenList *l = kind == OBJ_LIST ? list_steady(obj) : NULL;
    if (l) len = (int64_t)l->len;
    else if (kind == OBJ_STR) len = (int64_t)((LumenStr *)unbox_ptr(obj))->len;
    else { lumen_die("can only slice a list or string"); return lumen_nil(); }

    int64_t lo = slice_bound(lov);
    int64_t hi = slice_bound(hiv);
    int64_t a, z;
    slice_bounds(lo, hi, len, &a, &z);

    if (kind == OBJ_LIST) {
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
    LumenLock *held = change_begin(l, &l->state);
    for (size_t i = 0, j = l->len ? l->len - 1 : 0; i < j; i++, j--) {
        LumenVal t = l->items[i];
        l->items[i] = l->items[j];
        l->items[j] = t;
    }
    change_end(held, &l->state);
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
    gc_write(fn, v);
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
    if (obj_kind(f) != OBJ_FUNC) {
        char msg[128];
        snprintf(msg, sizeof msg, "cannot call %.80s: it is no function", lumen_kind_name(f));
        lumen_die(msg);
    }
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

/* The text of `wrong_value_call` in compiler/src/arity.rs. */
static void wrong_value_call(int64_t want, int got) {
    char msg[96];
    snprintf(msg, sizeof msg, "the function expects %lld argument(s), got %d", (long long)want, got);
    lumen_die(msg);
}

static LumenVal call_closure(LumenVal f, LumenVal *args, int argc) {
    if (lumen_has_ops && obj_kind(f) == OBJ_STRUCT) {
        LumenOpTable *t = lumen_find_op_table(f);
        if (t && t->ops[LUMEN_OP_CALL]) {
            if (argc < 0 || argc != t->call_arity) {
                wrong_value_call(t->call_arity, argc);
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
        wrong_value_call(fn->arity, argc);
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
// The same for a call that the runtime makes for `map`, `sort_by` and others:
// the line goes back to the statement that called them, see run1.
static LumenVal ask1(LumenVal f, LumenVal a) {
    uint32_t line = lumen_line();
    LumenVal v = lumen_call1(f, a);
    lumen_line_put(line);
    return v;
}
static LumenVal ask2(LumenVal f, LumenVal a, LumenVal b) {
    uint32_t line = lumen_line();
    LumenVal v = lumen_call2(f, a, b);
    lumen_line_put(line);
    return v;
}
LumenVal lumen_call3(LumenVal f, LumenVal a, LumenVal b, LumenVal c) { LumenVal v[3] = {a, b, c}; return call_closure(f, v, 3); }
LumenVal lumen_call4(LumenVal f, LumenVal a, LumenVal b, LumenVal c, LumenVal d) {
    LumenVal v[4] = {a, b, c, d};
    return call_closure(f, v, 4);
}

// list.map(f) / list.filter(f) as real runtime methods (P3-03). The receiver is
// snapshotted into a GC-visible list so a callback that mutates the original
// list cannot change the sequence and cannot free elements mid-iteration.
/* `f` is the argument of method `method` of `list`, which calls it for each item. */
static void function_arg(LumenVal list, LumenVal f, const char *method) {
    int kind = obj_kind(f);
    if (kind == OBJ_FUNC || (kind == OBJ_STRUCT && lumen_find_op(f, LUMEN_OP_CALL))) return;
    if (obj_kind(list) == OBJ_LIST && !((LumenList *)unbox_ptr(list))->len) return;
    die_argument(method, "a function", f);
}

LumenVal lumen_list_map(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "map");
    if (!lumen_is_ptr(lv) || ((LumenObj *)unbox_ptr(lv))->kind != OBJ_LIST)
        lumen_die("map() on non-list");
    LumenList *l = list_steady(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    volatile LumenVal snap_keep = snap;  /* f may run the collector */
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) {
        memcpy(s->items, l->items, l->len * sizeof(LumenVal));
        s->len = l->len;
    }
    LumenVal out = lumen_list_new((int64_t)s->len);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal r = ask1(f, s->items[i]);
        lumen_list_push(out, r);
    }
    (void)snap_keep;
    return out;
}

LumenVal lumen_list_filter(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "filter");
    if (!lumen_is_ptr(lv) || ((LumenObj *)unbox_ptr(lv))->kind != OBJ_LIST)
        lumen_die("filter() on non-list");
    LumenList *l = list_steady(lv);
    LumenVal snap = lumen_list_new((int64_t)l->len);
    volatile LumenVal snap_keep = snap;  /* f may run the collector */
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) {
        memcpy(s->items, l->items, l->len * sizeof(LumenVal));
        s->len = l->len;
    }
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal keep = ask1(f, s->items[i]);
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
                         lumen_source_name(t->method), t->arities[i] + 1, argc + 1);
                lumen_die(b);
            }
            return i;
        }
    }
    char b[256];
    snprintf(b, sizeof b, "no method '%s' on struct '%s'", lumen_source_name(t->method), lumen_source_name(s->name));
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
void lumen_list_sort(LumenVal lst);
LumenVal lumen_builtin_sort(LumenVal v) { lumen_list_sort(v); return lumen_nil(); }
LumenVal lumen_builtin_insert(LumenVal v, LumenVal idx, LumenVal x) {
    lumen_list_insert(v, int_arg(idx, "insert"), x); return lumen_nil();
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
