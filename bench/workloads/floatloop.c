#include <stdio.h>
#include <stdlib.h>
int main(void) {
    long long n = atoll(getenv("BENCH_N"));
    double x = 0.0, total = 0.0;
    for (long long i = 0; i < n; i++) {
        x = x * 0.999999 + 0.5;
        total += x;
    }
    printf("%lld\n", (long long)total);
    return 0;
}
