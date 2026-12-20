#include <stdint.h>

#ifdef _WIN32
#define LUMEN_FFI_EXPORT __declspec(dllexport)
#else
#define LUMEN_FFI_EXPORT __attribute__((visibility("default")))
#endif

typedef int64_t (*lumen_pin_callback)(int64_t);

/* This library is loaded only with cffi.dlopen, so the typed extern cache
 * cannot mask whether cffi.dlclose really unloads it. */
LUMEN_FFI_EXPORT int64_t lumen_ffi_pin_call(void *callback, int64_t value) {
    return ((lumen_pin_callback)callback)(value);
}

LUMEN_FFI_EXPORT float lumen_ffi_pin_f32(void) { return 1.25f; }
LUMEN_FFI_EXPORT double lumen_ffi_pin_f64(void) { return 2.5; }
LUMEN_FFI_EXPORT void lumen_ffi_pin_void(void) {}
