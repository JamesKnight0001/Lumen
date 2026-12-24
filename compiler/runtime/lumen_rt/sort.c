/* ============================================================================
 * list.sort() and list.sort_by(): one stable merge sort
 * ========================================================================== */

/* Compares two records by the values that start them. */
typedef int (*SortOrder)(const LumenVal *a, const LumenVal *b);

/* Runs of SORT_RUN records are sorted by insertion, and merged into blocks
   that fit the cache before the blocks are merged. An even number of merges
   makes a block, so that it ends where it began. */
#define SORT_RUN 12
#define SORT_BLOCK (SORT_RUN << 8)

#if defined(__GNUC__) || defined(__clang__)
#define SORT_INLINE static inline __attribute__((always_inline))
#else
#define SORT_INLINE static inline
#endif

SORT_INLINE void insertion_sort(LumenVal *a, size_t n, size_t w, SortOrder order) {
    for (size_t i = 1; i < n; i++) {
        LumenVal record[3];
        for (size_t k = 0; k < w; k++) record[k] = a[i * w + k];
        size_t j = i;
        for (; j > 0 && order(a + (j - 1) * w, record) > 0; j--)
            for (size_t k = 0; k < w; k++) a[j * w + k] = a[(j - 1) * w + k];
        for (size_t k = 0; k < w; k++) a[j * w + k] = record[k];
    }
}

/* Merges each two neighbors of `half` sorted records from `from` to `to`. */
SORT_INLINE void merge_pairs(const LumenVal *from, LumenVal *to, size_t n, size_t half, size_t w,
                             SortOrder order) {
    for (size_t lo = 0, hi; lo < n; lo = hi) {
        size_t mid = n - lo < half ? n : lo + half;
        hi = n - mid < half ? n : mid + half;
        if (mid == hi || order(from + (mid - 1) * w, from + mid * w) <= 0) {
            memcpy(to + lo * w, from + lo * w, (hi - lo) * w * sizeof(LumenVal));
            continue;
        }
        size_t i = lo, j = mid, out = lo;
        while (i < mid && j < hi) {
            size_t take = order(from + i * w, from + j * w) <= 0 ? i++ : j++;
            for (size_t k = 0; k < w; k++) to[out * w + k] = from[take * w + k];
            out++;
        }
        memcpy(to + out * w, from + i * w, (mid - i) * w * sizeof(LumenVal));
        memcpy(to + (out + mid - i) * w, from + j * w, (hi - j) * w * sizeof(LumenVal));
    }
}

/* Sorts `n` records of `w` values, at most 3. The caller passes a constant `w`
   and `order`, so that each use compiles to its own loops. While records move,
   the other array still holds all of them for the collector. */
SORT_INLINE void merge_sort(LumenVal *a, LumenVal *b, size_t n, size_t w, SortOrder order) {
    for (size_t at = 0; at < n; at += SORT_BLOCK) {
        LumenVal *from = a + at * w, *to = b + at * w;
        size_t size = n - at < SORT_BLOCK ? n - at : SORT_BLOCK;
        for (size_t lo = 0; lo < size; lo += SORT_RUN)
            insertion_sort(from + lo * w, size - lo < SORT_RUN ? size - lo : SORT_RUN, w, order);
        if (size <= SORT_RUN) continue;
        for (size_t half = SORT_RUN; half < SORT_BLOCK; half *= 2) {
            merge_pairs(from, to, size, half, w, order);
            LumenVal *t = from; from = to; to = t;
        }
    }
    LumenVal *from = a, *to = b;
    for (size_t half = SORT_BLOCK; half < n; half = half > n / 2 ? n : half * 2) {
        merge_pairs(from, to, n, half, w, order);
        LumenVal *t = from; from = to; to = t;
    }
    if (from != a) memcpy(a, from, n * w * sizeof(LumenVal));
}

static int int_order(const LumenVal *a, const LumenVal *b) {
    int64_t x = lumen_to_int(a[0]), y = lumen_to_int(b[0]);
    return x < y ? -1 : x > y;
}
static int number_order(const LumenVal *a, const LumenVal *b) { return num_order(a[0], b[0]); }
/* Records of the first 8 bytes of a string, as a number, and the string. */
static int str_order(const LumenVal *a, const LumenVal *b) {
    if (a[0] != b[0]) return a[0] < b[0] ? -1 : 1;
    return str_cmp((LumenStr *)unbox_ptr(a[1]), (LumenStr *)unbox_ptr(b[1]));
}

/* Sorts by strings. The first bytes decide most comparisons without a visit to
   the strings. `spare` keeps the values alive while the records, which the
   collector does not see, are written back. */
SORT_INLINE void sort_strings(LumenVal *a, LumenVal *spare, size_t n, size_t w) {
    size_t size = lumen_size_mul(n * 2, (w + 1) * sizeof(LumenVal), "list too large to sort");
    LumenVal *records = xalloc(size);
    for (size_t i = 0; i < n; i++) {
        LumenStr *s = (LumenStr *)unbox_ptr(a[i * w]);
        uint64_t start = 0;
        for (size_t k = 0; k < 8; k++)
            start = start << 8 | (k < s->len ? (unsigned char)s->data[k] : 0);
        records[i * (w + 1)] = (LumenVal)start;
        for (size_t k = 0; k < w; k++) records[i * (w + 1) + 1 + k] = a[i * w + k];
    }
    memcpy(spare, a, n * w * sizeof(LumenVal));
    merge_sort(records, records + n * (w + 1), n, w + 1, str_order);
    for (size_t i = 0; i < n; i++)
        for (size_t k = 0; k < w; k++) a[i * w + k] = records[i * (w + 1) + 1 + k];
    xfree(records);
}

/* Sorts records with numbers or strings as keys. For others it returns 0 and
   leaves the records alone. */
SORT_INLINE int sort_plain(LumenVal *a, LumenVal *b, size_t n, size_t w) {
    size_t ints = 0, floats = 0, strs = 0;
    for (size_t i = 0; i < n; i++) {
        LumenVal key = a[i * w];
        if (is_int(key)) ints++;
        else if (is_double(key)) floats++;
        else if (is_str(key)) strs++;
        else return 0;
    }
    if (ints == n) merge_sort(a, b, n, w, int_order);
    else if (ints + floats == n) merge_sort(a, b, n, w, number_order);
    else if (strs == n) sort_strings(a, b, n, w);
    else return 0;
    return 1;
}

/* The sort for every other key. It compares in the same sequence as
   `order::sort_any` in the compiler, because `__lt__` may have effects. */
static void sort_any(LumenVal *a, LumenVal *b, size_t n, size_t w) {
    if (n < 2) return;
    size_t mid = n / 2;
    sort_any(a, b, mid, w);
    sort_any(a + mid * w, b + mid * w, n - mid, w);
    size_t i = 0, j = mid, out = 0;
    while (i < mid && j < n) {
        size_t take = value_order(a[i * w], a[j * w], 0, NULL) > 0 ? j++ : i++;
        for (size_t k = 0; k < w; k++) b[out * w + k] = a[take * w + k];
        out++;
    }
    memcpy(b + out * w, a + i * w, (mid - i) * w * sizeof(LumenVal));
    memcpy(b + (out + mid - i) * w, a + j * w, (n - j) * w * sizeof(LumenVal));
    memcpy(a, b, n * w * sizeof(LumenVal));
}

static __attribute__((noinline)) int sort_plain_items(LumenVal *a, LumenVal *b, size_t n) {
    return sort_plain(a, b, n, 1);
}

/* ---- Lists that several threads can change ----
   The order may run code of the program, so a copy is sorted without a lock.
   It counts only if the list is the same as before; otherwise all is done
   again. Items that were added at the end meanwhile stay there. */
#define SORT_TRIES 100
#define SORT_CHANGED \
    "other threads changed the list each time while it was sorted: use a mutex"

static int list_put_sorted(LumenList *l, uint32_t seen, const LumenVal *sorted, size_t n, size_t w) {
    LumenLock *held = change_begin(l, &l->state);
    int same = !held || l->state == seen + STATE_STEP;
    if (same)
        for (size_t i = 0; i < n && i < l->len; i++)
            __atomic_store_n(&l->items[i], sorted[i * w + w - 1], __ATOMIC_RELAXED);
    change_end(held, &l->state);
    return same;
}
/* Numbers and strings can be sorted in place, because no code runs. */
static int list_sort_locked(LumenList *l) {
    LumenLock *held = change_begin(l, &l->state);
    LumenVal *spare = xalloc_uninit((l->len + 1) * sizeof(LumenVal));
    int done = sort_plain_items(l->items, spare, l->len);
    change_end(held, &l->state);
    xfree(spare);
    return done;
}
static void list_sort_shared(LumenVal lst) {
    LumenList *l = (LumenList *)unbox_ptr(lst);
    volatile LumenVal keep, keep_spare;
    for (int tries = 0; tries < SORT_TRIES; tries++) {
        if (tries == 3 && list_sort_locked(l)) return;
        LumenList *s = l1_snapshot_list(lst, "sort() on non-list", (LumenVal *)&keep);
        LumenList *spare = l1_snapshot_list(box_ptr(s), "sort() on non-list", (LumenVal *)&keep_spare);
        if (!sort_plain_items(s->items, spare->items, s->len)) sort_any(s->items, spare->items, s->len, 1);
        int done = list_put_sorted(l, s->state, s->items, s->len, 1);
        (void)keep; (void)keep_spare;
        if (done) return;
    }
    lumen_die(SORT_CHANGED);
}

void lumen_list_sort(LumenVal lst) {
    LumenList *l = (LumenList *)unbox_ptr(lst);
    if (l->len < 2) return;
    if (is_shared(l)) { list_sort_shared(lst); return; }
    volatile LumenVal keep, keep_spare;
    LumenList *s = l1_snapshot_list(lst, "sort() on non-list", (LumenVal *)&keep);
    if (sort_plain_items(l->items, s->items, l->len)) { (void)keep; return; }
    /* The order may fail or run `__lt__`: the list changes when all is done. */
    LumenList *spare = l1_snapshot_list(lst, "sort() on non-list", (LumenVal *)&keep_spare);
    sort_any(s->items, spare->items, s->len, 1);
    for (size_t i = 0; i < s->len && i < l->len; i++) l->items[i] = s->items[i];
    (void)keep; (void)keep_spare;
}

static int list_sort_by_once(LumenVal lv, LumenVal f) {
    volatile LumenVal keep, keep_spare;
    LumenList *s = l1_snapshot_list(lv, "sort_by() on non-list", (LumenVal *)&keep);
    if (s->len < 2) { (void)keep; return 1; }
    /* Records of a key and its item. */
    LumenVal records = lumen_list_new((int64_t)s->len * 2);
    for (size_t i = 0; i < s->len; i++) {
        lumen_list_push(records, ask1(f, s->items[i]));
        lumen_list_push(records, s->items[i]);
    }
    LumenList *spare = l1_snapshot_list(records, "sort_by() on non-list", (LumenVal *)&keep_spare);
    LumenVal *sorted = ((LumenList *)unbox_ptr(records))->items;
    if (!sort_plain(sorted, spare->items, s->len, 2))
        sort_any(sorted, spare->items, s->len, 2);
    int done = list_put_sorted((LumenList *)unbox_ptr(lv), s->state, sorted, s->len, 2);
    (void)keep; (void)keep_spare;
    return done;
}
LumenVal lumen_list_sort_by(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "sort_by");
    for (int tries = 0; !list_sort_by_once(lv, f); tries++)
        if (tries == SORT_TRIES) lumen_die(SORT_CHANGED);
    return lumen_nil();
}
