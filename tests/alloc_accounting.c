/* Allocation accounting in the native runtime (MEM-08).

   lumen_live_count/lumen_total_count must move by exactly one block per
   allocation, resize and release, through xalloc, xalloc_uninit, xrealloc
   (including xrealloc(NULL, n), which allocates) and xfree, with the
   default allocator and with one installed by lumen_set_allocator. A host
   allocator may only be installed before the runtime's first allocation,
   whichever function made it. Each mode runs in its own process because
   the allocator choice is process-wide; with no argument the harness runs
   every mode as a child and checks its exit status. */
#include "../compiler/runtime/lumen_rt.c"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures;

#define CHECK(cond, ...)                                              \
    do {                                                              \
        if (!(cond)) {                                                \
            failures++;                                               \
            printf("FAIL %s:%d: ", __FILE__, __LINE__);                \
            printf(__VA_ARGS__);                                      \
            printf("\n");                                             \
        }                                                             \
    } while (0)

/* Expect live/total to have moved by (dl, dt) since the last call. */
static int64_t base_live, base_total;
static void mark(void) { base_live = lumen_live_count(); base_total = lumen_total_count(); }
static void expect(const char *what, int64_t dl, int64_t dt) {
    int64_t l = lumen_live_count() - base_live, t = lumen_total_count() - base_total;
    CHECK(l == dl && t == dt, "%s: live/total moved %lld/%lld, expected %lld/%lld", what,
          (long long)l, (long long)t, (long long)dl, (long long)dt);
}

/* A host allocator that counts its own live blocks. */
static long long host_live, host_calls;
static int host_fail;
static void *host_alloc(void *ctx, size_t n) {
    (void)ctx;
    host_calls++;
    if (host_fail) return NULL;
    host_live++;
    return calloc(1, n);
}
static void *host_realloc(void *ctx, void *p, size_t n) {
    (void)ctx;
    host_calls++;
    if (host_fail) return NULL;
    if (!p) host_live++;
    return realloc(p, n);
}
static void host_free(void *ctx, void *p) {
    (void)ctx;
    if (p) { host_live--; free(p); }
}
static const LumenAllocator HOST = {NULL, host_alloc, host_realloc, host_free};

/* Allocation, resize and release through every runtime entry point. */
static void exercise(const char *who) {
    char what[96];
    mark();
    void *p = xalloc(16);
    snprintf(what, sizeof what, "%s xalloc", who); expect(what, 1, 1);
    p = xrealloc(p, 4096);
    snprintf(what, sizeof what, "%s xrealloc grow", who); expect(what, 1, 1);
    memset(p, 7, 4096);
    xfree(p);
    snprintf(what, sizeof what, "%s xfree", who); expect(what, 0, 1);

    mark();
    void *q = xrealloc(NULL, 32);
    snprintf(what, sizeof what, "%s xrealloc(NULL)", who); expect(what, 1, 1);
    q = xrealloc(q, 8);
    snprintf(what, sizeof what, "%s xrealloc shrink", who); expect(what, 1, 1);
    xfree(q);
    snprintf(what, sizeof what, "%s xfree after xrealloc(NULL)", who); expect(what, 0, 1);

    mark();
    void *u = xalloc_uninit(64);
    xfree(u);
    xfree(NULL);
    snprintf(what, sizeof what, "%s xalloc_uninit + xfree(NULL)", who); expect(what, 0, 1);
}

static int mode_default(void) {
    CHECK(lumen_set_allocator(NULL) == -1, "NULL allocator accepted");
    exercise("default");
    CHECK(lumen_set_allocator(&HOST) == -2, "allocator switch accepted after allocations");
    return failures;
}

static int mode_custom(void) {
    CHECK(lumen_set_allocator(&HOST) == 0, "host allocator rejected before first allocation");
    exercise("custom");
    CHECK(host_live == 0, "host allocator still holds %lld blocks", host_live);
    CHECK(host_calls == 5, "host allocator saw %lld calls", host_calls);
    return failures;
}

/* The first runtime allocation was an xrealloc(NULL): switching allocators
   afterwards would hand that block to the wrong free(). */
static int mode_late_switch(void) {
    void *t = xrealloc(NULL, 64);
    CHECK(lumen_set_allocator(&HOST) == -2,
          "allocator switch accepted after an xrealloc(NULL) allocation");
    xfree(t);
    return failures;
}

/* A failing host allocator stops the process with a message (exit 1),
   checked by the parent. */
static int mode_oom(void) {
    CHECK(lumen_set_allocator(&HOST) == 0, "host allocator rejected");
    host_fail = 1;
    (void)xrealloc(NULL, 64);
    printf("FAIL: xrealloc returned after the allocator failed\n");
    return 1;
}

static int run_child(const char *self, const char *mode, const char *expect_out, int want) {
    char cmd[1024];
    snprintf(cmd, sizeof cmd, "\"\"%s\" %s 2>&1\"", self, mode);
#ifndef _WIN32
    snprintf(cmd, sizeof cmd, "'%s' %s 2>&1", self, mode);
#endif
    FILE *f = popen(cmd, "r");
    if (!f) { printf("FAIL cannot run %s\n", mode); return 1; }
    char out[4096] = {0};
    size_t n = fread(out, 1, sizeof out - 1, f);
    out[n] = 0;
    int st = pclose(f);
#ifndef _WIN32
    st = WIFEXITED(st) ? WEXITSTATUS(st) : 128;
#endif
    fputs(out, stdout);
    int bad = st != want || (expect_out && !strstr(out, expect_out));
    printf("%s %s (exit %d, expected %d)\n", bad ? "FAIL" : "PASS", mode, st, want);
    return bad;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        if (!strcmp(argv[1], "default")) return mode_default() != 0;
        if (!strcmp(argv[1], "custom")) return mode_custom() != 0;
        if (!strcmp(argv[1], "late-switch")) return mode_late_switch() != 0;
        if (!strcmp(argv[1], "oom")) return mode_oom();
        return 2;
    }
    int bad = 0;
    bad += run_child(argv[0], "default", NULL, 0);
    bad += run_child(argv[0], "custom", NULL, 0);
    bad += run_child(argv[0], "late-switch", NULL, 0);
    bad += run_child(argv[0], "oom", "out of memory", 1);
    printf(bad ? "alloc accounting: %d mode(s) failed\n" : "alloc accounting: all modes passed\n", bad);
    return bad != 0;
}
