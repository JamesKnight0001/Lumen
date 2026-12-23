/* Concurrent first use of a string literal (MEM-10).

   lumen_str_lit builds a literal's string the first time its site runs and
   caches it in the site's slot. Threads that reach a fresh site together
   must all get the same string, and every copy but the published one must
   be freed. Eight threads meet at a spin barrier before each of 2000 fresh
   slots, so they race on the first use; the harness checks that every
   thread got the published value and that the C heap holds one literal per
   slot afterwards (counted through malloc/free wrappers). */
#include <stdatomic.h>
#include <stdlib.h>

static atomic_long lit_live;
static void *literal_malloc(size_t n);
static void literal_free(void *p);

/* Count only the literal path: lumen_str_lit is the one caller of malloc
   for a LumenStr header plus bytes that this harness drives. */
#define LUMEN_LITERAL_MALLOC(n) literal_malloc(n)
#define LUMEN_LITERAL_FREE(p) literal_free(p)
#include "../compiler/runtime/lumen_rt.c"

#include <stdio.h>

static void *literal_malloc(size_t n) {
    void *p = malloc(n);
    if (p) atomic_fetch_add(&lit_live, 1);
    return p;
}
static void literal_free(void *p) {
    if (p) atomic_fetch_sub(&lit_live, 1);
    free(p);
}

#define THREADS 8
#define SLOTS 2000

static LumenVal slots[SLOTS];
static LumenVal seen[THREADS][SLOTS];
static atomic_int arrived[SLOTS];

static void meet(int slot) {
    atomic_fetch_add(&arrived[slot], 1);
    while (atomic_load(&arrived[slot]) < THREADS) {
    }
}

static void race(int id) {
    for (int i = 0; i < SLOTS; i++) {
        meet(i);
        seen[id][i] = lumen_str_lit("shared literal text", 19, &slots[i]);
    }
}

#ifdef _WIN32
static unsigned __stdcall worker(void *arg) {
    race((int)(intptr_t)arg);
    return 0;
}
#else
static void *worker(void *arg) {
    race((int)(intptr_t)arg);
    return NULL;
}
#endif

int main(void) {
#ifdef _WIN32
    HANDLE h[THREADS];
    for (int t = 0; t < THREADS; t++)
        h[t] = (HANDLE)_beginthreadex(NULL, 0, worker, (void *)(intptr_t)t, 0, NULL);
    for (int t = 0; t < THREADS; t++) {
        WaitForSingleObject(h[t], INFINITE);
        CloseHandle(h[t]);
    }
#else
    pthread_t h[THREADS];
    for (int t = 0; t < THREADS; t++) pthread_create(&h[t], NULL, worker, (void *)(intptr_t)t);
    for (int t = 0; t < THREADS; t++) pthread_join(h[t], NULL);
#endif
    int mismatched = 0;
    for (int i = 0; i < SLOTS; i++)
        for (int t = 0; t < THREADS; t++)
            if (seen[t][i] != slots[i]) mismatched++;
    long live = atomic_load(&lit_live);
    int failures = 0;
    if (mismatched) {
        printf("FAIL: %d first uses returned a copy other than the published literal\n", mismatched);
        failures++;
    }
    if (live != SLOTS) {
        printf("FAIL: %ld literal blocks live for %d sites (expected one per site)\n", live, SLOTS);
        failures++;
    }
    if (failures) return 1;
    printf("literal race: %d sites x %d threads, one literal each\n", SLOTS, THREADS);
    return 0;
}
