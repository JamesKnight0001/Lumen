#include <stdio.h>
#include <stdlib.h>
#include <string.h>
/* Open-addressing table keyed by i % k, value = last i stored for that key. */
int main(void) {
    long long n = atoll(getenv("BENCH_N"));
    long long k = n / 10;
    long long cap = 1;
    while (cap < k * 2) cap <<= 1;
    long long *keys = malloc(cap * sizeof(long long));
    long long *vals = malloc(cap * sizeof(long long));
    char *used = calloc(cap, 1);
    for (long long i = 0; i < n; i++) {
        long long key = i % k;
        unsigned long long h = ((unsigned long long)key * 0x9E3779B97F4A7C15ULL) >> 20;
        long long s = (long long)(h & (cap - 1));
        while (used[s] && keys[s] != key) s = (s + 1) & (cap - 1);
        used[s] = 1; keys[s] = key; vals[s] = i;
    }
    long long total = 0;
    for (long long j = 0; j < k; j++) {
        unsigned long long h = ((unsigned long long)j * 0x9E3779B97F4A7C15ULL) >> 20;
        long long s = (long long)(h & (cap - 1));
        while (used[s] && keys[s] != j) s = (s + 1) & (cap - 1);
        total += vals[s];
    }
    printf("%lld\n", total);
    return 0;
}
