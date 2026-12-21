#include <stdio.h>
#include <stdlib.h>
int main(void) {
    long long n = atoll(getenv("BENCH_N"));
    long long acc = 7;
    for (long long i = 0; i < n; i++) acc = (acc * 31 + i) % 1000003;
    printf("%lld\n", acc);
    return 0;
}
