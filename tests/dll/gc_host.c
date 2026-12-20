/* Host for run_dll_gc_test.py.
 *
 * depth: the first export call comes from deep in the host stack and later
 *        calls from shallow frames. The collector must scan the frames of the
 *        call in progress, not those of the first call.
 * churn: a straight-line export called N times must not retain its garbage.
 *        The allocator below counts the blocks still live at the end.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "gc_lib.h"

/* Header allocator: each block carries a magic word and its size in front
   of the pointer the runtime sees. A block the runtime frees with the C
   library instead of this allocator corrupts the C heap (the process fails);
   a C-library block handed to this allocator fails the magic check and is
   counted as foreign instead of being freed. */
#define MAGIC 0x4c756d656e416cULL
typedef struct { uint64_t magic, size; } Hdr;
static long long live, foreign;
static void *a_alloc(void *c, size_t n) {
    (void)c;
    Hdr *h = malloc(sizeof(Hdr) + (n ? n : 1));
    if (!h) return NULL;
    h->magic = MAGIC; h->size = n; live++;
    return h + 1;
}
static void *a_realloc(void *c, void *p, size_t n) {
    if (!p) return a_alloc(c, n);
    Hdr *h = (Hdr *)p - 1;
    if (h->magic != MAGIC) { foreign++; return NULL; }
    Hdr *q = realloc(h, sizeof(Hdr) + (n ? n : 1));
    if (!q) return NULL;
    q->size = n;
    return q + 1;
}
static void a_free(void *c, void *p) {
    (void)c;
    if (!p) return;
    Hdr *h = (Hdr *)p - 1;
    if (h->magic != MAGIC) { foreign++; return; }
    h->magic = 0; live--;
    free(h);
}

static long expect(long n) {
    long t = 0;
    char buf[64];
    for (long i = 0; i < n; i++) t += sprintf(buf, "%ld-%ld", i, i * 2);
    return t;
}
static int deep(int d, long n) {
    volatile char pad[2048];
    memset((char *)pad, d, sizeof pad);
    if (d > 0) return deep(d - 1, n) + pad[0] - d;
    return build(n) == expect(n);
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "depth";
    LumenAllocator al = {0, a_alloc, a_realloc, a_free};
    if (lumen_set_allocator(&al) != 0) { puts("set_allocator failed"); return 2; }
    if (!strcmp(mode, "depth")) {
        int ok = deep(100, 50);
        for (int k = 0; k < 20; k++) ok &= build(2000) == expect(2000);
        puts(ok ? "depth ok" : "depth WRONG");
        return ok ? 0 : 1;
    }
    long n = argc > 2 ? atol(argv[2]) : 20000;
    /* An error return must end the export call like a normal one, or the
       calls after it would never collect. */
    int64_t doubled = 0;
    if (checked(-1, &doubled) == 0 || strcmp(lumen_last_error(), "negative: [-1]") != 0) {
        printf("checked(-1) did not fail as expected: %s\n", lumen_last_error());
        return 1;
    }
    if (checked(21, &doubled) != 0 || doubled != 42) { puts("checked(21) WRONG"); return 1; }
    for (long i = 0; i < n; i++) {
        char *s = format_pair(41);
        if (strcmp(s, "[41, 42]")) { printf("churn WRONG %s\n", s); return 1; }
        lumen_string_free(s);
    }
    printf("churn live=%lld foreign=%lld\n", live, foreign);
    return 0;
}
