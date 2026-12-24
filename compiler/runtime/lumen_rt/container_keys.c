/* Lists, maps and enum values as keys of maps. The interpreter and the VM have
   the same in `interp/container_keys.rs`.
   Such a key counts by its contents. So the map stores a copy of it, and what
   the map gives out is a copy too: nothing that the program can change is a
   key. A struct in a key is not copied, since it counts by its own methods or
   by identity. */

/* How deep the lists and maps of a key may be nested. */
#define KEY_DEPTH 200

/* Whether `v` is, or holds in the payloads of enums, a list or a map. A chain
   of enum values can be long, so the rest to look at is not on the C stack. */
static int holds_container(LumenVal v) {
    int kind = obj_kind(v);
    if (kind == OBJ_LIST || kind == OBJ_MAP) return 1;
    if (kind != OBJ_STRUCT || !is_enum_struct(unbox_ptr(v))) return 0;
    LumenVal local[32], *todo = local, *heap = NULL;
    size_t len = 0, cap = 32;
    int found = 0;
    todo[len++] = v;
    while (len && !found) {
        LumenStruct *s = unbox_ptr(todo[--len]);
        size_t n = enum_payloads(s);
        if (len + n > cap) {
            while (len + n > cap) cap = lumen_size_mul(cap, 2, "key too large");
            LumenVal *more = rt_scratch_xrealloc(heap, lumen_size_mul(cap, sizeof(LumenVal), "key too large"));
            if (!heap) memcpy(more, local, len * sizeof(LumenVal));
            todo = heap = more;
        }
        for (size_t i = 1; i <= n && !found; i++) {
            LumenVal part = s->field_vals[i];
            kind = obj_kind(part);
            if (kind == OBJ_LIST || kind == OBJ_MAP) found = 1;
            else if (kind == OBJ_STRUCT && is_enum_struct(unbox_ptr(part))) todo[len++] = part;
        }
    }
    if (heap) rt_scratch_xfree(heap);
    return found;
}

static LumenVal key_copy_at(LumenVal v, int depth) {
    if (!holds_container(v)) return v;
    if (depth == KEY_DEPTH)
        lumen_die("cannot use this value as a map key: it contains itself or is nested more than 200 deep");
    int kind = obj_kind(v);
    if (kind == OBJ_LIST) {
        LumenList *l = list_steady(v);
        LumenVal out = lumen_list_new((int64_t)l->len);
        for (size_t i = 0; i < l->len; i++) lumen_list_push(out, key_copy_at(l->items[i], depth + 1));
        return out;
    }
    if (kind == OBJ_MAP) {
        LumenMap *m = map_steady(v);
        LumenVal out = lumen_map_new();
        size_t cursor = 0;
        const LumenMapEntry *entry;
        while ((entry = map_next_entry(m, &cursor))) {
            LumenVal key = entry->key;
            lumen_map_set(out, key, key_copy_at(entry->val, depth + 1));
        }
        return out;
    }
    LumenStruct *s = unbox_ptr(v);
    LumenVal out = lumen_struct_new(s->name, (int64_t)s->nfields, s->field_names);
    for (size_t i = 0; i < s->nfields; i++)
        ((LumenStruct *)unbox_ptr(out))->field_vals[i] = key_copy_at(s->field_vals[i], depth + 1);
    return out;
}

/* The copy of a key that a map stores, and that the program gets for it. */
static LumenVal key_copy(LumenVal key) {
    int kind = obj_kind(key);
    if (kind != OBJ_LIST && kind != OBJ_MAP && kind != OBJ_STRUCT) return key;
    return key_copy_at(key, 0);
}
