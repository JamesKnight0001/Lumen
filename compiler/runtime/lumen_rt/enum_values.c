/* Values of enums with payloads. The interpreter and the VM have the same in
   `interp/enum_values.rs`.
   `typecheck::lower_enums` stores such a value in a struct. Its first field,
   `#tag`, holds `Shape.Box/2`: the variant, and how many of the other fields
   count. */

static int obj_kind(LumenVal v); /* strings.c */

static int is_enum_struct(const LumenStruct *s) {
    return s->nfields && s->field_names[0][0] == '#';
}

static size_t enum_payloads(const LumenStruct *s) {
    const char *slash = strrchr(lumen_cstr(s->field_vals[0]), '/');
    size_t count = slash ? strtoul(slash + 1, NULL, 10) : 0;
    return count < s->nfields ? count : s->nfields - 1;
}

/* The variant's name in the tag, and its length. */
static const char *enum_variant(const LumenStruct *s, size_t *len) {
    const char *tag = lumen_cstr(s->field_vals[0]);
    const char *slash = strrchr(tag, '/'), *dot = strrchr(tag, '.');
    const char *name = dot ? dot + 1 : tag;
    *len = slash && slash > name ? (size_t)(slash - name) : strlen(name);
    return name;
}

static int same_text(LumenVal a, LumenVal b) {
    return a == b || str_cmp(unbox_ptr(a), unbox_ptr(b)) == 0;
}

/* Whether `v` is the variant that `tag` names. */
LumenVal lumen_is_variant(LumenVal v, LumenVal tag) {
    if (obj_kind(v) != OBJ_STRUCT) return lumen_bool(0);
    LumenStruct *s = unbox_ptr(v);
    return lumen_bool(is_enum_struct(s) && same_text(s->field_vals[0], tag));
}

LumenVal lumen_is_struct(LumenVal v) { return lumen_bool(obj_kind(v) == OBJ_STRUCT); }

/* An enum value without an `__eq__` of the program: its contents count. */
static int counts_by_payload(LumenVal v) {
    return obj_kind(v) == OBJ_STRUCT && is_enum_struct(unbox_ptr(v)) && !lumen_find_op(v, LUMEN_OP_EQ);
}

/* A comparison of this map key can run code of the program, or read other
   lists and maps. */
static int key_runs_code(LumenVal key) {
    int kind = obj_kind(key);
    if (kind == OBJ_STR) return 0;
    if (kind == OBJ_STRUCT) return is_enum_struct(unbox_ptr(key)) || lumen_find_op(key, LUMEN_OP_EQ);
    return kind == OBJ_LIST || kind == OBJ_MAP;
}

/* Whether the contents of this map key count: a list, a map or an enum value. */
static int counts_by_contents(LumenVal key) {
    int kind = obj_kind(key);
    return kind == OBJ_LIST || kind == OBJ_MAP || (counts_by_payload(key) && !lumen_find_op(key, LUMEN_OP_HASH));
}

/* Equal values have equal hashes. The hash looks a few levels deep, so that a
   long chain or a list that contains itself costs little. */
#define CONTENT_HASH_DEPTH 4
static inline size_t val_hash(LumenVal v);

static uint64_t hash_mix(uint64_t h, uint64_t part) {
    h = (h ^ part) * UINT64_C(0x9E3779B97F4A7C15);
    return h ^ h >> 32;
}

/* Not inline: it would slow down the hash of a text, which has the same caller. */
static __attribute__((noinline)) uint64_t content_hash(LumenVal v, int depth) {
    if (!counts_by_contents(v)) return val_hash(v);
    int kind = obj_kind(v);
    uint64_t h = (uint64_t)kind;
    if (depth == CONTENT_HASH_DEPTH) return h;
    if (kind == OBJ_LIST) {
        LumenList *l = unbox_ptr(v);
        LumenVal item;
        for (size_t i = 0; list_at(l, i, &item); i++) h = hash_mix(h, content_hash(item, depth + 1));
    } else if (kind == OBJ_MAP) {
        /* The order of the keys does not count. */
        LumenMap *m = map_steady(v);
        size_t cursor = 0;
        const LumenMapEntry *entry;
        while ((entry = map_next_entry(m, &cursor))) {
            LumenVal value = entry->val;
            h += hash_mix(content_hash(entry->key, depth + 1), content_hash(value, depth + 1));
        }
    } else {
        LumenStruct *s = unbox_ptr(v);
        for (size_t i = 0, n = enum_payloads(s); i <= n; i++) h = hash_mix(h, content_hash(s->field_vals[i], depth + 1));
    }
    return h;
}

static int items_eq(LumenVal a, LumenVal b, int depth);

/* `a` is an enum value that counts by its payloads. A chain of values, such as
   a linked list, can be long, so the pairs still to compare are in a list and
   not on the C stack. */
static int enums_eq(LumenVal a, LumenVal b, int depth) {
    LumenVal local[32], *todo = local, *heap = NULL;
    size_t len = 0, cap = 32;
    int equal = 1;
    todo[len++] = a;
    todo[len++] = b;
    while (equal && len) {
        b = todo[--len];
        a = todo[--len];
        if (!counts_by_payload(a)) {
            equal = items_eq(a, b, depth);
            continue;
        }
        if (a == b) continue;
        LumenStruct *x = unbox_ptr(a), *y = obj_kind(b) == OBJ_STRUCT ? (LumenStruct *)unbox_ptr(b) : NULL;
        if (!y || !is_enum_struct(y) || !same_text(x->field_vals[0], y->field_vals[0])) {
            equal = 0;
            continue;
        }
        size_t n = enum_payloads(x);
        if (len + 2 * n > cap) {
            size_t bytes;
            while (len + 2 * n > cap) cap = lumen_size_mul(cap, 2, "comparison too large");
            bytes = lumen_size_mul(cap, sizeof(LumenVal), "comparison too large");
            LumenVal *more = rt_scratch_xrealloc(heap, bytes);
            if (!heap) memcpy(more, local, len * sizeof(LumenVal));
            todo = heap = more;
        }
        for (size_t i = n; i > 0; i--) {
            todo[len++] = x->field_vals[i];
            todo[len++] = y->field_vals[i];
        }
    }
    if (heap) rt_scratch_xfree(heap);
    return equal;
}
