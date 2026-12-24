/* Equality of lists and maps by their contents. The interpreter and the VM have
   the same rules in `interp/content_eq.rs`. */

/* The nesting at which a comparison stops, the same as for ordering lists. */
#define EQUAL_DEPTH 200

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
    if (depth == EQUAL_DEPTH)
        lumen_die("cannot compare these values: they contain themselves or are nested more than 200 deep");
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
