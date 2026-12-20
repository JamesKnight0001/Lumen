/* External C consumer for ABI v2: layout, strings, handles, and status codes.
 *
 * The same source is linked twice by run_abi_test.py: against the DLL import
 * library and against the static library. Compile-time layout assertions come
 * from the generated header; this program also checks offsets at runtime.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "structlib.h"

static int failures = 0;

/* A real embedder allocator: the library must route every allocation through
 * this vtable, and the sequence below must be deterministic run to run. */
typedef struct {
    size_t allocs;
    size_t frees;
    size_t live;
} AllocStats;

static void *counting_alloc(void *ctx, size_t n) {
    AllocStats *s = (AllocStats *)ctx;
    void *p = calloc(1, n);
    if (p) {
        s->allocs++;
        s->live++;
    }
    return p;
}

static void *counting_realloc(void *ctx, void *p, size_t n) {
    AllocStats *s = (AllocStats *)ctx;
    void *q = realloc(p, n);
    if (q && p == NULL) {
        s->allocs++;
        s->live++;
    }
    return q;
}

static void counting_free(void *ctx, void *p) {
    AllocStats *s = (AllocStats *)ctx;
    if (p) {
        s->frees++;
        s->live--;
        free(p);
    }
}

#define CHECK(cond)                                                       \
    do {                                                                  \
        if (!(cond)) {                                                    \
            fprintf(stderr, "CHECK failed at line %d: %s\n", __LINE__, #cond); \
            failures++;                                                   \
        }                                                                 \
    } while (0)

int main(void) {
    AllocStats stats = {0, 0, 0};
    LumenAllocator allocator = {&stats, counting_alloc, counting_realloc, counting_free};
    LumenAllocator invalid = {0};

    /* The vtable must be installed before the first export call. Invalid
     * vtables are rejected; once allocation starts, switching is refused. */
    CHECK(lumen_set_allocator(&invalid) == -1);
    CHECK(lumen_set_allocator(&allocator) == 0);

    /* C constructs the aggregate; Lumen reads and mutates it in place. */
    Vec2 v = {3.0, 4.0};
    CHECK(vec_len2(&v) == 25.0);
    vec_scale(&v, 2.0);
    CHECK(v.x == 6.0 && v.y == 8.0);

    Rect r;
    memset(&r, 0, sizeof r);
    r.lo.x = 1.0;
    r.lo.y = 2.0;
    r.hi.x = 4.0;
    r.hi.y = 6.0;
    r.tag = 7;
    r.id = UINT64_C(0x123456789);
    CHECK(rect_area(&r) == 12.0);
    CHECK(rect_tag(&r) == 7);

    /* Volatile fields: each read/write is emitted as a volatile access. */
    Mmio m;
    memset(&m, 0, sizeof m);
    CHECK(mmio_step(&m) == 1);
    CHECK(m.status == 1);
    CHECK(m.data == 3);
    CHECK(mmio_step(&m) == 2);
    CHECK(m.status == 2);
    CHECK(m.data == 6);
    printf("layout Vec2=%zu/%zu Rect=%zu/%zu tag=%zu id=%zu\n",
           sizeof(Vec2), LUMEN_ALIGNOF(Vec2), sizeof(Rect), LUMEN_ALIGNOF(Rect),
           offsetof(Rect, tag), offsetof(Rect, id));
    CHECK(sizeof(Vec2) == 16);
    CHECK(sizeof(Rect) == 48);
    CHECK(offsetof(Rect, tag) == 32);
    CHECK(offsetof(Rect, id) == 40);
    CHECK(r.id == UINT64_C(0x123456789));

    /* Fixed widths narrow on entry and truncate on return. */
    CHECK(add_i8(100, 100) == (int8_t)-56);
    CHECK(add_u32(UINT32_C(0xFFFFFFF0), 0x20) == 16u);

    /* Embedded NUL survives because the length is explicit. */
    const char blob[3] = {'a', '\0', 'b'};
    CHECK(str_len(blob, 3) == 3);

    char *g = greet("world", 5);
    CHECK(g != NULL);
    if (g) {
        CHECK(strcmp(g, "hello, world!") == 0);
        lumen_string_free(g);
    }

    /* Status/out-parameter protocol; a failure leaves the out value untouched. */
    int64_t q = 0;
    CHECK(divide(10, 2, &q) == 0);
    CHECK(q == 5);
    q = 123;
    CHECK(divide(10, 0, &q) == 1);
    CHECK(q == 123);
    CHECK(strstr(lumen_last_error(), "division by zero") != NULL);

    /* A successful call clears the previous error. */
    CHECK(divide(9, 3, &q) == 0);
    CHECK(lumen_last_error()[0] == '\0');

    uint64_t h = counter_new(5);
    CHECK(h != 0);
    CHECK(counter_add(h, 7, &q) == 0);
    CHECK(q == 12);
    CHECK(counter_release(h) == 0);
    CHECK(counter_add(h, 1, &q) == 1);
    CHECK(strstr(lumen_last_error(), "invalid or released handle") != NULL);
    CHECK(counter_release(h) == 1);

    /* The generic helper has the same semantics as the exported release. */
    uint64_t h2 = counter_new(1);
    CHECK(lumen_handle_release(h2) == 0);
    CHECK(lumen_handle_release(h2) == -1);

    /* Every runtime allocation (strings, handles, GC objects) used the host
     * vtable; exported strings were released through the same vtable. */
    CHECK(stats.allocs > 0);
    CHECK(stats.frees > 0);
    CHECK(stats.allocs == stats.frees + stats.live);
    CHECK(lumen_set_allocator(&allocator) == -2);
    if (getenv("LUMEN_ABI_STATS"))
        printf("allocator: alloc=%zu free=%zu live=%zu\n", stats.allocs, stats.frees,
               stats.live);

    if (failures) {
        fprintf(stderr, "abi: %d check(s) failed\n", failures);
        return 1;
    }
    printf("abi: PASS\n");
    return 0;
}
