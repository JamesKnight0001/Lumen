/* Equality of lists and maps by their contents. The interpreter and the VM have
   the same rules in `interp/content_eq.rs`. */

/* The nesting at which a comparison stops is COMPARE_DEPTH, for `==` and for
   ordering lists. */
static _Noreturn void compare_too_deep(void) {
    lumen_die("cannot compare these values: they contain themselves or are nested more than 200 deep");
}

static int items_eq(LumenVal a, LumenVal b, int depth) {
    if (lumen_is_ptr(a) && lumen_is_ptr(b) && a != b) {
        int kind = ((LumenObj *)unbox_ptr(a))->kind;
        if (kind == OBJ_LIST || kind == OBJ_MAP) return contents_eq(a, b, depth);
        if (counts_by_payload(a)) return enums_eq(a, b, depth);
    }
    return keys_eq(a, b);
}

/* `a` and `b` are different objects, and `a` is a list or a map. An `__eq__` may
   change them while this runs, so every step reads them again. */
static int contents_eq(LumenVal a, LumenVal b, int depth) {
    LumenObj *oa = unbox_ptr(a), *ob = unbox_ptr(b);
    if (oa->kind != ob->kind) return 0;
    if (oa->kind == OBJ_LIST) {
        LumenList *x = (LumenList *)oa, *y = (LumenList *)ob;
        if (__atomic_load_n(&x->len, __ATOMIC_ACQUIRE) != __atomic_load_n(&y->len, __ATOMIC_ACQUIRE)) return 0;
    } else {
        LumenMap *x = (LumenMap *)oa, *y = (LumenMap *)ob;
        if (__atomic_load_n(&x->len, __ATOMIC_ACQUIRE) != __atomic_load_n(&y->len, __ATOMIC_ACQUIRE)) return 0;
    }
    if (depth == COMPARE_DEPTH) compare_too_deep();
    if (oa->kind == OBJ_LIST) {
        LumenVal p, q;
        for (size_t i = 0; ; i++) {
            int more_a = list_at((LumenList *)oa, i, &p), more_b = list_at((LumenList *)ob, i, &q);
            if (!more_a || !more_b) return more_a == more_b;
            if (!items_eq(p, q, depth + 1)) return 0;
        }
    }
    LumenMap *m = map_steady(a);
    size_t cursor = 0;
    const LumenMapEntry *entry;
    while ((entry = map_next_entry(m, &cursor))) {
        LumenVal value = entry->val, other;
        if (!map_read((LumenMap *)ob, entry->key, &other) || !items_eq(value, other, depth + 1)) return 0;
    }
    return 1;
}

/* `a < b` or `a > b` for two lists, or with `or_equal` `a <= b` or `a >= b`:
   their first items that are not equal decide, and a list is smaller than a
   longer one that starts with it. `order::lists` is the same for `lumen run`. */
static int lists_ordered(LumenVal a, LumenVal b, char op, int or_equal) {
    for (int depth = 0; depth < COMPARE_DEPTH; depth++) {
        LumenList *x = (LumenList *)unbox_ptr(a), *y = (LumenList *)unbox_ptr(b);
        LumenVal p, q;
        for (size_t i = 0; ; i++) {
            int more_x = list_at(x, i, &p), more_y = list_at(y, i, &q);
            if (!more_x || !more_y) {
                if (more_x == more_y) return or_equal;
                return op == '<' ? more_y : more_x;
            }
            if (!items_eq(p, q, 0)) break;
        }
        if (!both_lists(p, q)) {
            LumenVal answer = op == '<' ? (or_equal ? lumen_le(p, q) : lumen_lt(p, q))
                                        : (or_equal ? lumen_ge(p, q) : lumen_gt(p, q));
            return (int)(answer & 1);
        }
        a = p;
        b = q;
    }
    compare_too_deep();
}
