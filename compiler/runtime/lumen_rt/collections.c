
/* ============================================================================
 * Wave L.1: Collections, Arbitrary Numerics, Combinators, IO/FS/OS/Proc
 * ========================================================================== */

static LumenLock lumen_l1_lock = LUMEN_LOCK_INIT;

/* ---- set.* (backed by LumenMap mapping key -> true) ---------------------- */
LumenVal lumen_set_new(void) { return lumen_map_new(); }
LumenVal lumen_set_from_list(LumenVal lv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("set.from_list: expected list");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    LumenVal m = lumen_map_new();
    for (size_t i = 0; i < l->len; i++) lumen_map_set(m, l->items[i], lumen_true());
    return m;
}
LumenVal lumen_set_add(LumenVal sv, LumenVal xv) { lumen_map_set(sv, xv, lumen_true()); return lumen_nil(); }
LumenVal lumen_set_has(LumenVal sv, LumenVal xv) { return lumen_map_has(sv, xv); }
LumenVal lumen_set_remove(LumenVal sv, LumenVal xv) {
    LumenVal prev = lumen_map_remove(sv, xv);
    return lumen_bool(!lumen_is_nil(prev));
}
LumenVal lumen_set_len(LumenVal sv) { return lumen_from_int((int64_t)as_map(sv)->len); }
LumenVal lumen_set_to_list(LumenVal sv) { return lumen_map_keys(sv); }
LumenVal lumen_set_union(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av), *b = as_map(bv);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) lumen_map_set(out, e->key, lumen_true());
    c = 0;
    while ((e = map_next_entry(b, &c))) lumen_map_set(out, e->key, lumen_true());
    return out;
}
LumenVal lumen_set_intersect(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) {
        if (lumen_truthy(lumen_map_has(bv, e->key))) lumen_map_set(out, e->key, lumen_true());
    }
    return out;
}
LumenVal lumen_set_diff(LumenVal av, LumenVal bv) {
    LumenMap *a = as_map(av);
    LumenVal out = lumen_map_new();
    size_t c = 0; const LumenMapEntry *e;
    while ((e = map_next_entry(a, &c))) {
        if (!lumen_truthy(lumen_map_has(bv, e->key))) lumen_map_set(out, e->key, lumen_true());
    }
    return out;
}
LumenVal lumen_set_clear(LumenVal sv) {
    LumenMap *m = as_map(sv);
    for (size_t i = 0; i < m->used; i++) m->entries[i] = (LumenMapEntry){MAP_VACANT_KEY, lumen_nil()};
    if (m->buckets && m->idx_cap > 0) memset(m->buckets, 0, m->idx_cap * sizeof(LumenMapBucket));
    m->len = 0;
    m->used = 0;
    return lumen_nil();
}

/* ---- deque.* & heap.* (GC-root-traced ring buffers & binary min-heaps) ---- */
typedef struct {
    int active;
    size_t cap;
    size_t head;
    size_t len;
    LumenVal *items;
} LumenDequeSlot;

typedef struct {
    int active;
    size_t cap;
    size_t len;
    LumenVal *items;
} LumenHeapSlot;

static LumenDequeSlot *lumen_deques = NULL;
static size_t lumen_deques_cap = 0;
static LumenHeapSlot *lumen_heaps = NULL;
static size_t lumen_heaps_cap = 0;

static void gc_mark_collection_roots(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 0; i < lumen_deques_cap; i++) {
        LumenDequeSlot *d = &lumen_deques[i];
        if (!d->active) continue;
        for (size_t k = 0; k < d->len; k++) gc_mark_child(d->items[(d->head + k) % d->cap]);
    }
    for (size_t i = 0; i < lumen_heaps_cap; i++) {
        LumenHeapSlot *h = &lumen_heaps[i];
        if (!h->active) continue;
        for (size_t k = 0; k < h->len; k++) gc_mark_child(h->items[k]);
    }
    lumen_lock_rel(&lumen_l1_lock);
}

LumenVal lumen_deque_new(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 1; i < lumen_deques_cap; i++) {
        if (!lumen_deques[i].active) {
            lumen_deques[i].active = 1; lumen_deques[i].cap = 16; lumen_deques[i].head = 0; lumen_deques[i].len = 0;
            lumen_deques[i].items = (LumenVal *)rt_alloc(16 * sizeof(LumenVal));
            lumen_lock_rel(&lumen_l1_lock);
            return lumen_from_int((int64_t)i);
        }
    }
    size_t old = lumen_deques_cap;
    size_t ncap = old == 0 ? 16 : old * 2;
    lumen_deques = (LumenDequeSlot *)rt_grow(lumen_deques, ncap * sizeof(LumenDequeSlot));
    memset(lumen_deques + old, 0, (ncap - old) * sizeof(LumenDequeSlot));
    lumen_deques_cap = ncap;
    size_t id = old == 0 ? 1 : old;
    lumen_deques[id].active = 1; lumen_deques[id].cap = 16; lumen_deques[id].head = 0; lumen_deques[id].len = 0;
    lumen_deques[id].items = (LumenVal *)rt_alloc(16 * sizeof(LumenVal));
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenDequeSlot *dq_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "deque: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_deques_cap || !lumen_deques[id].active) lumen_die("deque: invalid handle");
    return &lumen_deques[id];
}
static void dq_grow(LumenDequeSlot *d) {
    size_t ncap = d->cap * 2;
    LumenVal *nb = (LumenVal *)rt_alloc(ncap * sizeof(LumenVal));
    for (size_t i = 0; i < d->len; i++) nb[i] = d->items[(d->head + i) % d->cap];
    free(d->items);
    d->items = nb; d->cap = ncap; d->head = 0;
}
LumenVal lumen_deque_push_back(LumenVal hv, LumenVal v) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == d->cap) dq_grow(d);
    d->items[(d->head + d->len) % d->cap] = v;
    d->len++;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_push_front(LumenVal hv, LumenVal v) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == d->cap) dq_grow(d);
    d->head = (d->head + d->cap - 1) % d->cap;
    d->items[d->head] = v;
    d->len++;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_pop_front(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == 0) { lumen_lock_rel(&lumen_l1_lock); return lumen_nil(); }
    LumenVal v = d->items[d->head];
    d->head = (d->head + 1) % d->cap;
    d->len--;
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_pop_back(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    if (d->len == 0) { lumen_lock_rel(&lumen_l1_lock); return lumen_nil(); }
    LumenVal v = d->items[(d->head + d->len - 1) % d->cap];
    d->len--;
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_peek_front(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    LumenVal v = d->len ? d->items[d->head] : lumen_nil();
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_peek_back(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    LumenVal v = d->len ? d->items[(d->head + d->len - 1) % d->cap] : lumen_nil();
    lumen_lock_rel(&lumen_l1_lock);
    return v;
}
LumenVal lumen_deque_len(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    size_t n = dq_get(hv)->len;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)n);
}
LumenVal lumen_deque_to_list(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    size_t n = d->len;
    LumenVal *tmp = n ? (LumenVal *)rt_alloc(n * sizeof(LumenVal)) : NULL;
    for (size_t i = 0; i < n; i++) tmp[i] = d->items[(d->head + i) % d->cap];
    lumen_lock_rel(&lumen_l1_lock);
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, tmp[i]);
    free(tmp);
    return lst;
}
LumenVal lumen_deque_clear(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    LumenDequeSlot *d = dq_get(hv);
    d->head = 0; d->len = 0;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}
LumenVal lumen_deque_free(LumenVal hv) {
    lumen_lock_acq(&lumen_l1_lock);
    int64_t id = lumen_require_int(hv, "deque.free: handle");
    if (id > 0 && (size_t)id < lumen_deques_cap && lumen_deques[id].active) {
        free(lumen_deques[id].items);
        lumen_deques[id].items = NULL; lumen_deques[id].active = 0;
    }
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_nil();
}

LumenVal lumen_heap_new(void) {
    lumen_lock_acq(&lumen_l1_lock);
    for (size_t i = 1; i < lumen_heaps_cap; i++) {
        if (!lumen_heaps[i].active) {
            lumen_heaps[i].active = 1; lumen_heaps[i].cap = 16; lumen_heaps[i].len = 0;
            lumen_heaps[i].items = (LumenVal *)rt_alloc(16 * sizeof(LumenVal));
            lumen_lock_rel(&lumen_l1_lock);
            return lumen_from_int((int64_t)i);
        }
    }
    size_t old = lumen_heaps_cap;
    size_t ncap = old == 0 ? 16 : old * 2;
    lumen_heaps = (LumenHeapSlot *)rt_grow(lumen_heaps, ncap * sizeof(LumenHeapSlot));
    memset(lumen_heaps + old, 0, (ncap - old) * sizeof(LumenHeapSlot));
    lumen_heaps_cap = ncap;
    size_t id = old == 0 ? 1 : old;
    lumen_heaps[id].active = 1; lumen_heaps[id].cap = 16; lumen_heaps[id].len = 0;
    lumen_heaps[id].items = (LumenVal *)rt_alloc(16 * sizeof(LumenVal));
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenHeapSlot *hp_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "heap: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_heaps_cap || !lumen_heaps[id].active) lumen_die("heap: invalid handle");
    return &lumen_heaps[id];
}
/* The heap again after a comparison, which may have run an `__lt__`. */
static inline LumenHeapSlot *hp_same(LumenHeapSlot *h, LumenVal hv, size_t len) {
    if (!lumen_has_ops) return h;
    h = hp_get(hv);
    if (h->len != len) lumen_die("heap: `__lt__` changed the heap it is called for");
    return h;
}
static inline int item_order(LumenVal a, LumenVal b) {
    if (both_int(a, b)) {
        int64_t x = lumen_to_int(a), y = lumen_to_int(b);
        return x < y ? -1 : x > y;
    }
    return value_order(a, b, 0);
}
/* push and pop find the way of an item first and move items after that, so a
   comparison that fails leaves the heap as it was. */
LumenVal lumen_heap_push(LumenVal hv, LumenVal v) {
    LumenHeapSlot *h = hp_get(hv);
    size_t n = h->len, to = n;
    while (to > 0) {
        size_t p = (to - 1) / 2;
        if (item_order(v, h->items[p]) >= 0) break;
        h = hp_same(h, hv, n);
        to = p;
    }
    h = hp_same(h, hv, n);
    if (h->len == h->cap) { h->cap *= 2; h->items = (LumenVal *)rt_grow(h->items, h->cap * sizeof(LumenVal)); }
    h->len++;
    for (size_t i = n; i > to; i = (i - 1) / 2) h->items[i] = h->items[(i - 1) / 2];
    h->items[to] = v;
    return lumen_nil();
}
LumenVal lumen_heap_pop(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    if (h->len == 0) return lumen_nil();
    /* The last item takes the place of the first and goes down this way. */
    size_t n = h->len, last = n - 1, way[64], steps = 0;
    for (size_t i = 0;;) {
        size_t best = last;
        for (size_t child = 2 * i + 1; child <= 2 * i + 2 && child < last; child++) {
            if (item_order(h->items[child], h->items[best]) < 0) best = child;
            h = hp_same(h, hv, n);
        }
        if (best == last) break;
        way[steps++] = i = best;
    }
    LumenVal top = h->items[0], item = h->items[last];
    size_t at = 0;
    for (size_t k = 0; k < steps; k++) {
        h->items[at] = h->items[way[k]];
        at = way[k];
    }
    h->items[at] = item;
    h->len = last;
    return top;
}
LumenVal lumen_heap_peek(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    return h->len ? h->items[0] : lumen_nil();
}
LumenVal lumen_heap_len(LumenVal hv) { return lumen_from_int((int64_t)hp_get(hv)->len); }
LumenVal lumen_heap_to_list(LumenVal hv) {
    LumenHeapSlot *h = hp_get(hv);
    LumenVal lst = lumen_list_new((int64_t)h->len);
    for (size_t i = 0; i < h->len; i++) lumen_list_push(lst, h->items[i]);
    lumen_list_sort(lst);
    return lst;
}
LumenVal lumen_heap_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "heap.free: handle");
    if (id > 0 && (size_t)id < lumen_heaps_cap && lumen_heaps[id].active) {
        free(lumen_heaps[id].items);
        lumen_heaps[id].items = NULL; lumen_heaps[id].active = 0;
    }
    return lumen_nil();
}

/* ---- bytes.buf_* (1B/element growable ByteBuf) --------------------------- */
typedef struct { int active; size_t len, cap; uint8_t *data; } LumenByteBuf;
static LumenByteBuf *lumen_bbufs = NULL;
static size_t lumen_bbufs_cap = 0;

static LumenVal bb_alloc_slot(const uint8_t *init, size_t n) {
    size_t cap = n > 16 ? n : 16;
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_bbufs_cap; i++) {
        if (!lumen_bbufs[i].active) { id = i; break; }
    }
    if (id == 0) {
        size_t old = lumen_bbufs_cap;
        size_t ncap = old == 0 ? 16 : old * 2;
        lumen_bbufs = (LumenByteBuf *)rt_grow(lumen_bbufs, ncap * sizeof(LumenByteBuf));
        memset(lumen_bbufs + old, 0, (ncap - old) * sizeof(LumenByteBuf));
        lumen_bbufs_cap = ncap;
        id = old == 0 ? 1 : old;
    }
    lumen_bbufs[id].active = 1; lumen_bbufs[id].len = n; lumen_bbufs[id].cap = cap;
    lumen_bbufs[id].data = (uint8_t *)rt_alloc(cap);
    if (init && n) memcpy(lumen_bbufs[id].data, init, n);
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenByteBuf *bb_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "bytes.buf: handle must be int");
    if (id <= 0 || (size_t)id >= lumen_bbufs_cap || !lumen_bbufs[id].active) lumen_die("bytes.buf: invalid handle");
    return &lumen_bbufs[id];
}
LumenVal lumen_bytes_buf_new(void) { return bb_alloc_slot(NULL, 0); }
LumenVal lumen_bytes_buf_from(LumenVal xv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "bytes.buf_from");
    LumenVal h = bb_alloc_slot(d, n);
    rt_scratch_free(d);
    return h;
}
LumenVal lumen_bytes_buf_push(LumenVal hv, LumenVal bv) {
    LumenByteBuf *b = bb_get(hv);
    if (b->len == b->cap) { b->cap *= 2; b->data = (uint8_t *)rt_grow(b->data, b->cap); }
    b->data[b->len++] = (uint8_t)(lumen_require_int(bv, "bytes.buf_push") & 0xFF);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_push_bytes(LumenVal hv, LumenVal xv) {
    LumenByteBuf *b = bb_get(hv);
    size_t n = 0; uint8_t *d = rt_extract_bytes(xv, &n, "bytes.buf_push_bytes");
    if (b->len + n > b->cap) {
        while (b->cap < b->len + n) b->cap *= 2;
        b->data = (uint8_t *)rt_grow(b->data, b->cap);
    }
    if (n) memcpy(b->data + b->len, d, n);
    b->len += n;
    rt_scratch_free(d);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_get(LumenVal hv, LumenVal iv) {
    LumenByteBuf *b = bb_get(hv);
    int64_t idx = lumen_require_int(iv, "bytes.buf_get: idx");
    if (idx < 0 || (size_t)idx >= b->len) lumen_die("bytes.buf_get: index out of range");
    return lumen_from_int(b->data[idx]);
}
LumenVal lumen_bytes_buf_set(LumenVal hv, LumenVal iv, LumenVal vv) {
    LumenByteBuf *b = bb_get(hv);
    int64_t idx = lumen_require_int(iv, "bytes.buf_set: idx");
    if (idx < 0 || (size_t)idx >= b->len) lumen_die("bytes.buf_set: index out of range");
    b->data[idx] = (uint8_t)(lumen_require_int(vv, "bytes.buf_set: byte") & 0xFF);
    return lumen_nil();
}
LumenVal lumen_bytes_buf_len(LumenVal hv) { return lumen_from_int((int64_t)bb_get(hv)->len); }
LumenVal lumen_bytes_buf_to_bytes(LumenVal hv) {
    LumenByteBuf *b = bb_get(hv);
    LumenVal lst = lumen_list_new((int64_t)b->len);
    for (size_t i = 0; i < b->len; i++) lumen_list_push(lst, lumen_from_int(b->data[i]));
    return lst;
}
LumenVal lumen_bytes_buf_to_str(LumenVal hv) {
    LumenByteBuf *b = bb_get(hv);
    return lumen_str_new_len((const char *)b->data, b->len);
}
LumenVal lumen_bytes_buf_clear(LumenVal hv) { bb_get(hv)->len = 0; return lumen_nil(); }
LumenVal lumen_bytes_buf_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "bytes.buf_free");
    if (id > 0 && (size_t)id < lumen_bbufs_cap && lumen_bbufs[id].active) {
        free(lumen_bbufs[id].data); lumen_bbufs[id].data = NULL; lumen_bbufs[id].active = 0;
    }
    return lumen_nil();
}

/* ---- bigint.* & decimal.* (arbitrary-precision decimal string math) ------ */
typedef struct { int sign; char *dig; size_t len; } RtBig;
static RtBig rt_big_parse(const char *s, size_t n) {
    RtBig r = {1, NULL, 0};
    size_t i = 0;
    while (i < n && (s[i] == ' ' || (s[i] >= '\t' && s[i] <= '\r'))) i++;
    if (i < n && (s[i] == '-' || s[i] == '+')) { if (s[i] == '-') r.sign = -1; i++; }
    while (i < n && !(s[i] >= '1' && s[i] <= '9')) i++;
    size_t rem = (i < n) ? (n - i) : 0;
    r.dig = (char *)rt_alloc(rem + 2);
    size_t k = 0;
    for (; i < n; i++) if (s[i] >= '0' && s[i] <= '9') r.dig[k++] = s[i];
    if (k == 0) { r.dig[0] = '0'; r.len = 1; r.sign = 1; } else { r.len = k; }
    r.dig[r.len] = '\0';
    return r;
}
static int rt_mag_cmp(const char *a, size_t la, const char *b, size_t lb) {
    if (la != lb) return la < lb ? -1 : 1;
    for (size_t i = 0; i < la; i++) if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    return 0;
}
static char *rt_mag_add(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    size_t mx = (la > lb ? la : lb) + 1;
    char *res = (char *)rt_alloc(mx + 1);
    size_t ia = la, ib = lb, k = mx;
    int carry = 0;
    while (ia > 0 || ib > 0 || carry) {
        int sum = carry + (ia > 0 ? a[--ia] - '0' : 0) + (ib > 0 ? b[--ib] - '0' : 0);
        res[--k] = (char)('0' + (sum % 10));
        carry = sum / 10;
    }
    size_t len = mx - k;
    memmove(res, res + k, len);
    res[len] = '\0';
    *out_len = len;
    return res;
}
static char *rt_mag_sub(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    char *res = (char *)rt_alloc(la + 1);
    size_t ia = la, ib = lb, k = la;
    int borrow = 0;
    while (ia > 0) {
        int d = (a[--ia] - '0') - borrow - (ib > 0 ? b[--ib] - '0' : 0);
        if (d < 0) { d += 10; borrow = 1; } else borrow = 0;
        res[--k] = (char)('0' + d);
    }
    size_t z = 0;
    while (z + 1 < la && res[z] == '0') z++;
    size_t len = la - z;
    memmove(res, res + z, len);
    res[len] = '\0';
    *out_len = len;
    return res;
}
static char *rt_mag_mul(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    if ((la == 1 && a[0] == '0') || (lb == 1 && b[0] == '0')) {
        *out_len = 1; char *z = (char *)malloc(2); z[0] = '0'; z[1] = '\0'; return z;
    }
    size_t tot = la + lb;
    int *acc = (int *)rt_alloc_zero(tot, sizeof(int));
    for (size_t i = la; i-- > 0;) {
        for (size_t j = lb; j-- > 0;) acc[i + j + 1] += (a[i] - '0') * (b[j] - '0');
    }
    for (size_t i = tot; i-- > 1;) { acc[i - 1] += acc[i] / 10; acc[i] %= 10; }
    size_t z = 0;
    while (z + 1 < tot && acc[z] == 0) z++;
    size_t len = tot - z;
    char *res = (char *)rt_alloc(len + 1);
    for (size_t i = 0; i < len; i++) res[i] = (char)('0' + acc[z + i]);
    res[len] = '\0';
    free(acc);
    *out_len = len;
    return res;
}
static void rt_mag_divmod(const char *a, size_t la, const char *b, size_t lb, char **q_out, size_t *ql_out, char **r_out, size_t *rl_out) {
    if (lb == 1 && b[0] == '0') lumen_die("bigint: division by zero");
    char *rem = (char *)rt_alloc_zero(la + 2, 1); size_t rlen = 0;
    char *q = (char *)rt_alloc(la + 2); size_t qlen = 0;
    for (size_t i = 0; i < la; i++) {
        if (!(rlen == 1 && rem[0] == '0')) { rem[rlen++] = a[i]; rem[rlen] = '\0'; }
        else { rem[0] = a[i]; rlen = 1; rem[1] = '\0'; }
        int digit = 0;
        while (rt_mag_cmp(rem, rlen, b, lb) >= 0) {
            size_t nrl = 0;
            char *nr = rt_mag_sub(rem, rlen, b, lb, &nrl);
            /* `rem` has room for every digit of `a`; `nr` only for its own. */
            memcpy(rem, nr, nrl + 1); rlen = nrl;
            free(nr);
            digit++;
        }
        if (qlen > 0 || digit > 0) q[qlen++] = (char)('0' + digit);
    }
    if (qlen == 0) q[qlen++] = '0';
    q[qlen] = '\0';
    if (rlen == 0) { rem[0] = '0'; rlen = 1; rem[1] = '\0'; }
    *q_out = q; *ql_out = qlen; *r_out = rem; *rl_out = rlen;
}
static LumenVal rt_big_finish(int sign, const char *dig, size_t len) {
    if (len == 1 && dig[0] == '0') return lumen_str_new("0");
    if (sign > 0) return lumen_str_new_len(dig, len);
    char *s = (char *)rt_alloc(len + 2);
    s[0] = '-'; memcpy(s + 1, dig, len); s[len + 1] = '\0';
    LumenVal v = lumen_str_new_len(s, len + 1);
    free(s);
    return v;
}
static LumenVal rt_big_add_signed(RtBig a, RtBig b) {
    LumenVal out;
    if (a.sign == b.sign) {
        size_t nl = 0; char *nd = rt_mag_add(a.dig, a.len, b.dig, b.len, &nl);
        out = rt_big_finish(a.sign, nd, nl); free(nd);
    } else {
        int c = rt_mag_cmp(a.dig, a.len, b.dig, b.len);
        if (c == 0) out = lumen_str_new("0");
        else if (c > 0) {
            size_t nl = 0; char *nd = rt_mag_sub(a.dig, a.len, b.dig, b.len, &nl);
            out = rt_big_finish(a.sign, nd, nl); free(nd);
        } else {
            size_t nl = 0; char *nd = rt_mag_sub(b.dig, b.len, a.dig, a.len, &nl);
            out = rt_big_finish(b.sign, nd, nl); free(nd);
        }
    }
    return out;
}
static RtBig rt_big_parse_val(LumenVal v) {
    size_t n = 0;
    const char *s = rt_str_ptr(v, &n);
    return rt_big_parse(s, n);
}
LumenVal lumen_bigint_from_int(LumenVal nv) {
    char buf[32]; snprintf(buf, sizeof(buf), "%" PRId64, lumen_require_int(nv, "bigint.from_int"));
    return lumen_str_new(buf);
}
LumenVal lumen_bigint_to_int(LumenVal sv) {
    RtBig a = rt_big_parse_val(sv);
    int64_t val = 0;
    for (size_t i = 0; i < a.len; i++) val = val * 10 + (a.dig[i] - '0');
    val *= a.sign; free(a.dig);
    return lumen_from_int(val);
}
LumenVal lumen_bigint_add(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    LumenVal o = rt_big_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_sub(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    b.sign = -b.sign; LumenVal o = rt_big_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_mul(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    size_t nl = 0; char *nd = rt_mag_mul(a.dig, a.len, b.dig, b.len, &nl);
    LumenVal o = rt_big_finish(a.sign * b.sign, nd, nl);
    free(nd); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_div(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    rt_mag_divmod(a.dig, a.len, b.dig, b.len, &q, &ql, &r, &rl);
    LumenVal o = rt_big_finish(a.sign * b.sign, q, ql);
    free(q); free(r); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_mod(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    rt_mag_divmod(a.dig, a.len, b.dig, b.len, &q, &ql, &r, &rl);
    LumenVal o = rt_big_finish(a.sign, r, rl);
    free(q); free(r); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_bigint_pow(LumenVal av, LumenVal ev) {
    int64_t e = lumen_require_int(ev, "bigint.pow: exp must be int");
    if (e < 0) return lumen_str_new("0");
    if (e == 0) return lumen_str_new("1");
    RtBig base = rt_big_parse_val(av);
    int rsign = (base.sign < 0 && (e & 1)) ? -1 : 1;
    char *res = (char *)rt_alloc(2); res[0] = '1'; res[1] = '\0'; size_t rlen = 1;
    char *cur = base.dig; size_t clen = base.len; base.dig = NULL;
    uint64_t ue = (uint64_t)e;
    while (ue > 0) {
        if (ue & 1) { size_t nl = 0; char *nr = rt_mag_mul(res, rlen, cur, clen, &nl); free(res); res = nr; rlen = nl; }
        ue >>= 1;
        if (ue > 0) { size_t nl = 0; char *nc = rt_mag_mul(cur, clen, cur, clen, &nl); free(cur); cur = nc; clen = nl; }
    }
    LumenVal o = rt_big_finish(rsign, res, rlen);
    free(res); free(cur); return o;
}
LumenVal lumen_bigint_cmp(LumenVal av, LumenVal bv) {
    RtBig a = rt_big_parse_val(av), b = rt_big_parse_val(bv);
    int r = 0;
    int az = (a.len == 1 && a.dig[0] == '0'), bz = (b.len == 1 && b.dig[0] == '0');
    if (az && bz) r = 0;
    else if (a.sign != b.sign) r = a.sign < b.sign ? -1 : 1;
    else r = a.sign * rt_mag_cmp(a.dig, a.len, b.dig, b.len);
    free(a.dig); free(b.dig);
    return lumen_from_int(r);
}
LumenVal lumen_bigint_abs(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    LumenVal o = rt_big_finish(1, a.dig, a.len); free(a.dig); return o;
}
LumenVal lumen_bigint_neg(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    LumenVal o = rt_big_finish(-a.sign, a.dig, a.len); free(a.dig); return o;
}
LumenVal lumen_bigint_from_hex(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    int sign = 1; size_t i = 0;
    if (i < n && s[i] == '-') { sign = -1; i++; }
    if (i + 1 < n && s[i] == '0' && (s[i + 1] == 'x' || s[i + 1] == 'X')) i += 2;
    char *acc = (char *)rt_alloc(2); acc[0] = '0'; acc[1] = '\0'; size_t alen = 1;
    const char *sixteen = "16";
    for (; i < n; i++) {
        int d = rt_hex_nibble(s[i]);
        if (d < 0) continue;
        size_t nl = 0; char *m = rt_mag_mul(acc, alen, sixteen, 2, &nl); free(acc); acc = m; alen = nl;
        char ds[4]; snprintf(ds, sizeof(ds), "%d", d);
        char *ad = rt_mag_add(acc, alen, ds, strlen(ds), &nl); free(acc); acc = ad; alen = nl;
    }
    LumenVal o = rt_big_finish(sign, acc, alen); free(acc); return o;
}
LumenVal lumen_bigint_to_hex(LumenVal av) {
    RtBig a = rt_big_parse_val(av);
    if (a.len == 1 && a.dig[0] == '0') { free(a.dig); return lumen_str_new("0"); }
    size_t cap = a.len + 4, hlen = 0;
    char *hex = (char *)rt_alloc(cap);
    char *cur = a.dig; size_t clen = a.len;
    while (!(clen == 1 && cur[0] == '0')) {
        char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
        rt_mag_divmod(cur, clen, "16", 2, &q, &ql, &r, &rl);
        int rv = atoi(r);
        hex[hlen++] = "0123456789abcdef"[rv & 15];
        free(r); free(cur); cur = q; clen = ql;
    }
    free(cur);
    char *out = (char *)rt_alloc(hlen + 4);
    size_t p = 0;
    if (a.sign < 0) out[p++] = '-';
    for (size_t k = hlen; k-- > 0;) out[p++] = hex[k];
    out[p] = '\0';
    LumenVal v = lumen_str_new_len(out, p);
    free(out); free(hex);
    return v;
}
