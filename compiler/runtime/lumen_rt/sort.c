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
static int operator_order(const LumenVal *a, const LumenVal *b) { return l1_val_cmp(a[0], b[0]); }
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

/* Records with keys that have no common order are refused before any moves. */
SORT_INLINE void sort_records(LumenVal *a, LumenVal *b, size_t n, size_t w, int operators) {
    size_t ints = 0, nums = 0, strs = 0;
    for (size_t i = 0; i < n; i++) {
        LumenVal key = a[i * w];
        if (is_int(key)) ints++;
        else if (is_num(key)) nums++;
        else if (is_str(key)) strs++;
        else break;
    }
    if (ints == n) merge_sort(a, b, n, w, int_order);
    else if (ints + nums == n) merge_sort(a, b, n, w, number_order);
    else if (strs == n) sort_strings(a, b, n, w);
    else if (operators && lumen_has_ops) merge_sort(a, b, n, w, operator_order);
    else lumen_die("sort requires all numbers or all strings");
}

void lumen_list_sort(LumenVal lst) {
    LumenList *l = (LumenList *)unbox_ptr(lst);
    if (l->len < 2) return;
    volatile LumenVal keep;
    LumenList *spare = l1_snapshot_list(lst, "sort() on non-list", (LumenVal *)&keep);
    sort_records(l->items, spare->items, l->len, 1, 0);
    (void)keep;
}

LumenVal lumen_list_sort_by(LumenVal lv, LumenVal f) {
    volatile LumenVal keep, keep_spare;
    LumenList *s = l1_snapshot_list(lv, "sort_by() on non-list", (LumenVal *)&keep);
    if (s->len < 2) { (void)keep; return lumen_nil(); }
    /* Records of a key and its item. */
    LumenVal records = lumen_list_new((int64_t)s->len * 2);
    for (size_t i = 0; i < s->len; i++) {
        lumen_list_push(records, lumen_call1(f, s->items[i]));
        lumen_list_push(records, s->items[i]);
    }
    LumenList *spare = l1_snapshot_list(records, "sort_by() on non-list", (LumenVal *)&keep_spare);
    LumenVal *sorted = ((LumenList *)unbox_ptr(records))->items;
    sort_records(sorted, spare->items, s->len, 2, 1);
    LumenList *l = (LumenList *)unbox_ptr(lv);
    for (size_t i = 0; i < s->len && i < l->len; i++) l->items[i] = sorted[i * 2 + 1];
    (void)keep; (void)keep_spare;
    return lumen_nil();
}
