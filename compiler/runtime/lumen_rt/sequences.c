/* `a + b` and `a += b` for lists, and `"ab" * 3` and `[0] * 3`. The interpreter
   and the VM have the same rules in `interp/sequences.rs`. */

/* A new list with room for `n` items. */
static LumenVal list_with_room(size_t n) {
    size_t bytes = lumen_size_mul(n ? n : 1, sizeof(LumenVal), "list too large");
    LumenVal *items = xalloc_or_raise(bytes, "list too large");
    LumenVal out = lumen_list_new(0);
    LumenList *l = unbox_ptr(out);
    xfree(l->items);
    l->items = items;
    l->cap = n ? n : 1;
    return out;
}

static LumenVal list_join(LumenVal a, LumenVal b) {
    LumenList *x = list_steady(a), *y = list_steady(b);
    size_t n = x->len, m = y->len;
    LumenVal out = list_with_room(lumen_size_add(n, m, "list too large"));
    LumenList *l = unbox_ptr(out);
    memcpy(l->items, x->items, n * sizeof(LumenVal));
    memcpy(l->items + n, y->items, m * sizeof(LumenVal));
    l->len = n + m;
    return out;
}

static LumenVal list_repeat(LumenVal v, int64_t times) {
    LumenList *x = list_steady(v);
    size_t n = x->len, count = times > 0 ? (size_t)times : 0;
    size_t total = lumen_size_mul(n, count, "list too large");
    LumenVal out = list_with_room(total);
    LumenList *l = unbox_ptr(out);
    if (n == 1) for (size_t i = 0; i < total; i++) l->items[i] = x->items[0];
    else if (n) for (size_t i = 0; i < count; i++) memcpy(l->items + i * n, x->items, n * sizeof(LumenVal));
    l->len = total;
    return out;
}

/* `a * b` when one side is a string or a list and the other an int, else 0. */
static int sequence_repeat(LumenVal a, LumenVal b, LumenVal *out) {
    if (is_int(a)) { LumenVal t = a; a = b; b = t; }
    if (!is_int(b) || !lumen_is_ptr(a)) return 0;
    int kind = ((LumenObj *)unbox_ptr(a))->kind;
    if (kind == OBJ_STR) *out = lumen_str_repeat(a, b);
    else if (kind == OBJ_LIST) *out = list_repeat(a, lumen_to_int(b));
    else return 0;
    return 1;
}

static int both_lists(LumenVal a, LumenVal b) { return obj_kind(a) == OBJ_LIST && obj_kind(b) == OBJ_LIST; }

LumenVal lumen_add_assign(LumenVal a, LumenVal b) {
    if (!both_lists(a, b)) return lumen_add(a, b);
    lumen_list_extend(a, b);
    return a;
}
