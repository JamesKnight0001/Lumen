/* External C consumer for the Lumen DLL ABI test.
 *
 * It exercises both supported consumption paths:
 *   1. link-time import library + the generated header;
 *   2. explicit LoadLibraryA/GetProcAddress lookup by the public name.
 *
 * Build with: -I<dir> -DDLL_NAME=\"mathlib.dll\" <dir>/mathlib.dll.a
 */
#include <stdint.h>
#include <stdio.h>
#include <windows.h>

#include "mathlib.h"

typedef int64_t (*add_fn)(int64_t, int64_t);

int main(void) {
    /* The first call must trigger one-time library initialization. */
    printf("add=%lld\n", (long long)add(-2, 5));
    printf("scale=%.2f\n", scale(2.5, 4.0));
    printf("neg=%lld\n", (long long)neg(7));
    printf("sum5=%lld\n", (long long)sum5(1, 2, 3, 4, 5));
    printf("sum8=%lld\n", (long long)sum8(1, 2, 3, 4, 5, 6, 7, 8));
    printf("mix=%.2f\n", mix(2, 0.5, 4, 0.25));
    ping();

    HMODULE h = LoadLibraryA(DLL_NAME);
    if (!h) {
        fprintf(stderr, "LoadLibraryA failed: %lu\n", (unsigned long)GetLastError());
        return 2;
    }
    add_fn dyn_add = (add_fn)(void *)GetProcAddress(h, "add");
    if (!dyn_add) {
        fprintf(stderr, "GetProcAddress(add) failed: %lu\n", (unsigned long)GetLastError());
        FreeLibrary(h);
        return 3;
    }
    printf("dyn=%lld\n", (long long)dyn_add(5, 7));
    FreeLibrary(h);
    return 0;
}
