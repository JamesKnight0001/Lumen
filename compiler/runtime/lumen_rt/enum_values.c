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
    return obj_kind(key) == OBJ_STRUCT && (is_enum_struct(unbox_ptr(key)) || lumen_find_op(key, LUMEN_OP_EQ));
}

/* Equal values have equal hashes. Lists and maps in a payload compare by their
   contents, which can change, so they only count as a list or a map. A hash
   looks a few levels deep, so that a long chain costs little. */
#define ENUM_HASH_DEPTH 4
static inline size_t val_hash(LumenVal v);
static uint64_t enum_hash(LumenVal v, int depth) {
    LumenStruct *s = unbox_ptr(v);
    uint64_t h = 0;
    for (size_t i = 0, n = enum_payloads(s); i <= n; i++) {
        LumenVal part = s->field_vals[i];
        int kind = obj_kind(part);
        uint64_t own;
        if (kind == OBJ_LIST || kind == OBJ_MAP) own = (uint64_t)kind;
        else if (counts_by_payload(part) && !lumen_find_op(part, LUMEN_OP_HASH))
            own = depth < ENUM_HASH_DEPTH ? enum_hash(part, depth + 1) : 0;
        else own = val_hash(part);
        h = (h ^ own) * UINT64_C(0x9E3779B97F4A7C15);
        h ^= h >> 32;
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
