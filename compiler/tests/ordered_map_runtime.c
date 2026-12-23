// Build in compiler/ with gcc -O2 tests/ordered_map_runtime.c -o target/ordered_map_runtime.exe -lm -lws2_32
#include <assert.h>
#include "../runtime/lumen_rt.c"

static void check_deletion(int arena) {
    int64_t frame = lumen_arena_mark();
    LumenVal map = arena ? lumen_map_new_arena() : lumen_map_new();
    LumenMap *m = as_map(map);
    LumenVal keys[12], values[12];
    size_t n = 0;
    // All twelve keys share the last bucket of a 32-bucket table. Deleting
    // the head of this cluster must keep keys on both sides of the wrap.
    for (int candidate = 0; n < 12; candidate++) {
        char name[32];
        snprintf(name, sizeof name, "key-%d", candidate);
        LumenVal key = lumen_str_new(name);
        if (idx_home(hash_frag(val_hash(key)), 32) != 31) continue;
        keys[n] = key;
        values[n] = lumen_list_new(1);
        lumen_map_set(map, key, values[n]);
        n++;
    }
    assert(m->idx_cap == 32);
    ptrdiff_t last_slot = map_find(m, keys[11]);
    for (size_t i = 0; i < 5; i++) {
        assert(lumen_map_remove(map, keys[i]) == values[i]);
        assert(map_find(m, keys[11]) == last_slot);
        assert(lumen_is_nil(lumen_map_get(map, keys[i])));
        for (size_t j = i + 1; j < 12; j++)
            assert(lumen_map_get(map, keys[j]) == values[j]);
    }
    // Invoke only the relevant root traversal, so the test's local keys and
    // values cannot mask a missing map edge through conservative stack roots.
    gc_walk_begin(&gc_walk, gc_tag(), gc_tag() | 1);
    if (arena) gc_visit_arena(&gc_walk, arena_objs, arena_objs_len);
    else gc_mark_child(&gc_walk, map);
    for (size_t i = 0; i < 12; i++) {
        assert((((LumenObj *)unbox_ptr(keys[i]))->gc_mark & 1) == (i >= 5));   // bit 0 is the mark; the rest is the heap tag
        assert((((LumenObj *)unbox_ptr(values[i]))->gc_mark & 1) == (i >= 5));
    }
    lumen_map_remove(map, keys[5]);
    assert(map_find(m, keys[11]) == 5);
    lumen_map_set(map, keys[0], values[0]);
    LumenVal order = lumen_map_keys(map);
    assert(lumen_len(order) == 7);
    for (size_t i = 0; i < 6; i++) {
        assert(lumen_list_get(order, (int64_t)i) == keys[i + 6]);
        assert(lumen_map_get(map, keys[i + 6]) == values[i + 6]);
    }
    assert(lumen_list_get(order, 6) == keys[0]);

    // Grow both buffers with a hole in the middle. Arena growth copies order
    // slots, and index growth must retain the slot of every surviving key.
    lumen_map_remove(map, keys[7]);
    for (int i = 0; i < 64; i++)
        lumen_map_set(map, lumen_from_int(i), lumen_from_int(i + 10));
    for (int i = 0; i < 64; i += 3)
        lumen_map_remove(map, lumen_from_int(i));
    for (int i = 0; i < 64; i++) {
        LumenVal got = lumen_map_get(map, lumen_from_int(i));
        if (i % 3 == 0) assert(lumen_is_nil(got));
        else assert(got == lumen_from_int(i + 10));
    }
    assert(lumen_map_get(map, keys[0]) == values[0]);
    for (size_t i = 6; i < 12; i++) {
        if (i == 7) assert(lumen_is_nil(lumen_map_get(map, keys[i])));
        else assert(lumen_map_get(map, keys[i]) == values[i]);
    }
    lumen_arena_reset(frame);
}

/* Keys whose differences are in a few bits only: multiples of a power of two,
   floats, text. A search must not walk past many buckets of other keys. */
static int failed;
static void check_spread(const char *what, int kind, int64_t step) {
    enum { N = 20000 };
    LumenVal map = lumen_map_new();
    LumenMap *m = as_map(map);
    for (int64_t i = 0; i < N; i++) {
        char name[32];
        snprintf(name, sizeof name, "key%lld", (long long)i);
        lumen_map_set(map, kind == 0   ? lumen_from_int(i * step)
                           : kind == 1 ? lumen_from_double((double)i / (double)step)
                                       : lumen_str_new(name), lumen_from_int(i));
    }
    /* What a search for a missing key goes past, for each place to start. */
    size_t steps = 0, mask = m->idx_cap - 1;
    for (size_t i = 0; i <= mask; i++)
        for (size_t at = i; m->buckets[at].slot; at = (at + 1) & mask) steps++;
    if (steps > 4 * m->idx_cap) {
        printf("%s: a search goes past %.1f buckets\n", what, (double)steps / (double)m->idx_cap);
        failed = 1;
    }
}

/* The values are from DefaultHasher of the Rust library: SipHash-1-3, key 0. */
static void check_text_hash(void) {
    static const struct { size_t len; uint64_t hash; } known[] = {
        {0, UINT64_C(0xd1fba762150c532c)},
        {1, UINT64_C(0x625550452a3fa3ec)},
        {7, UINT64_C(0xe5193d67edf17a4e)},
        {8, UINT64_C(0x5d9863e1cf40f322)},
        {9, UINT64_C(0x02b1e862855dcc04)},
        {15, UINT64_C(0x928a235118f54292)},
        {16, UINT64_C(0x474166703f79e928)},
        {19, UINT64_C(0x5a17575ad3449cba)},
    };
    val_hash(lumen_str_new("x"));
    assert(text_key_set && (text_key[0] || text_key[1]));
    uint64_t key[2] = {text_key[0], text_key[1]};
    text_key[0] = text_key[1] = 0;
    for (size_t i = 0; i < sizeof known / sizeof known[0]; i++)
        assert(text_hash("the quick brown fox", known[i].len) == known[i].hash);
    text_key[0] = key[0];
    text_key[1] = key[1];
}

int main(void) {
    volatile uint64_t stack_anchor = 0;
    lumen_gc_init((void *)&stack_anchor);
    check_deletion(0);
    check_deletion(1);
    check_text_hash();
    check_spread("i", 0, 1);
    check_spread("-i", 0, -1);
    check_spread("i * 10", 0, 10);
    check_spread("i * 1024", 0, 1024);
    check_spread("i * 2^20", 0, 1 << 20);
    check_spread("i * 2^32", 0, INT64_C(1) << 32);
    check_spread("i / 2", 1, 2);
    check_spread("i / 10", 1, 10);
    check_spread("i / 1024", 1, 1024);
    check_spread("text", 2, 0);
    return failed;
}
