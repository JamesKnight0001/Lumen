#ifndef _WIN32
#define _GNU_SOURCE
#endif
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdarg.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <xmmintrin.h>
#ifdef _WIN32
#include <windows.h>
#define LUMEN_FFI_EXPORT __declspec(dllexport)
#else
#include <errno.h>
#include <dlfcn.h>
#include <pthread.h>
#define LUMEN_FFI_EXPORT __attribute__((visibility("default")))
#endif

/* Query a dynamic-only fixture without loading it. This lets the callback
 * fixture verify that callback pins defer the actual OS unload, even though
 * this main fixture is itself kept loaded by typed extern caching. */
LUMEN_FFI_EXPORT int32_t lumen_ffi_probe_loaded(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    return GetModuleHandleA(path) != NULL;
#else
    void *handle = dlopen(path, RTLD_NOW | RTLD_NOLOAD);
    if (handle == NULL) return 0;
    dlclose(handle);
    return 1;
#endif
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_add_i32(int32_t left, int32_t right) {
    return left + right;
}

LUMEN_FFI_EXPORT int64_t lumen_ffi_strlen(const char *text) {
    return text == NULL ? -1 : (int64_t)strlen(text);
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_mix(int32_t base, double scale, int32_t offset) {
    return (int32_t)((double)base * scale) + offset;
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_add_alias(int left, int right) {
    return left + right;
}

LUMEN_FFI_EXPORT float lumen_ffi_f32_scale(float left, float right) {
    return left * right;
}

LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_sentinel(void) {
    return INT64_MIN;
}

LUMEN_FFI_EXPORT uint64_t lumen_ffi_u64_sentinel(void) {
    return UINT64_MAX;
}

LUMEN_FFI_EXPORT const char *lumen_ffi_greeting(void) {
    return "hello from C";
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_set_last_error(int32_t code) {
#ifdef _WIN32
    SetLastError((DWORD)code);
#else
    errno = code;
#endif
    return code;
}

/* Return values deliberately leave unrelated RAX bits set. The interpreter
 * must normalize the low declared-width result before creating a Lumen value. */
#if defined(__GNUC__) && (defined(__x86_64__) || defined(_M_X64))
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) int8_t lumen_ffi_dirty_i8(void) {
    __asm__("mov $0x12345680, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) uint8_t lumen_ffi_dirty_u8(void) {
    __asm__("mov $0x123456ff, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) int16_t lumen_ffi_dirty_i16(void) {
    __asm__("mov $0x12348000, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) uint16_t lumen_ffi_dirty_u16(void) {
    __asm__("mov $0x1234ffff, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) int32_t lumen_ffi_dirty_i32(void) {
    __asm__("movabs $0x1234567880000000, %rax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) uint32_t lumen_ffi_dirty_u32(void) {
    __asm__("movabs $0x12345678ffffffff, %rax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) bool lumen_ffi_dirty_false(void) {
    __asm__("mov $0x12345600, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) bool lumen_ffi_dirty_true(void) {
    __asm__("mov $0x12345601, %eax\n\tret");
}
LUMEN_FFI_EXPORT __attribute__((naked, noinline)) int32_t lumen_ffi_stack_alignment(void) {
    __asm__("mov %rsp, %rax\n\tand $15, %rax\n\tcmp $8, %rax\n\tsete %al\n\tmovzbl %al, %eax\n\tret");
}
#endif

LUMEN_FFI_EXPORT int8_t lumen_ffi_add_i8(int8_t a, int8_t b) { return (int8_t)(a + b); }
LUMEN_FFI_EXPORT uint8_t lumen_ffi_add_u8(uint8_t a, uint8_t b) { return (uint8_t)(a + b); }
LUMEN_FFI_EXPORT int16_t lumen_ffi_add_i16(int16_t a, int16_t b) { return (int16_t)(a + b); }
LUMEN_FFI_EXPORT uint16_t lumen_ffi_add_u16(uint16_t a, uint16_t b) { return (uint16_t)(a + b); }
LUMEN_FFI_EXPORT int32_t lumen_ffi_add_i32_width(int32_t a, int32_t b) { return a + b; }
LUMEN_FFI_EXPORT uint32_t lumen_ffi_add_u32(uint32_t a, uint32_t b) { return a + b; }
LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_min(void) { return INT64_MIN; }
LUMEN_FFI_EXPORT uint64_t lumen_ffi_u64_max(void) { return UINT64_MAX; }
LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_below_language_limit(void) { return (INT64_C(1) << 47) - 1; }
LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_at_language_limit(void) { return INT64_C(1) << 47; }
LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_above_language_limit(void) { return INT64_C(1) << 48; }
LUMEN_FFI_EXPORT int64_t lumen_ffi_i64_identity(int64_t value) { return value; }
LUMEN_FFI_EXPORT uint64_t lumen_ffi_u64_identity(uint64_t value) { return value; }
LUMEN_FFI_EXPORT long lumen_ffi_c_long(long value) { return value; }
LUMEN_FFI_EXPORT unsigned int lumen_ffi_c_uint(unsigned int value) { return value; }
LUMEN_FFI_EXPORT unsigned long lumen_ffi_c_ulong(unsigned long value) { return value; }
LUMEN_FFI_EXPORT size_t lumen_ffi_size_t(size_t value) { return value; }

LUMEN_FFI_EXPORT int32_t lumen_ffi_mixed_slots(
    int32_t a, double b, int32_t c, double d) {
    return a + (int32_t)b + c + (int32_t)d;
}

LUMEN_FFI_EXPORT double lumen_ffi_mixed_spill(
    int32_t a, double b, int32_t c, double d, int32_t e, double f,
    int32_t g, double h, int32_t i, double j) {
    return (double)(a + c + e + g + i) + b + d + f + h + j;
}

/* Sixteen slots overflow both SysV register banks (seven integers and nine
 * doubles) and Win64's four positional registers. */
LUMEN_FFI_EXPORT double lumen_ffi_register_spill(
    int32_t a, double b, int32_t c, double d, int32_t e, double f,
    int32_t g, double h, int32_t i, double j, int32_t k, double l,
    int32_t m, double n, double o, double p) {
    return (double)(a + c + e + g + i + k + m) + b + d + f + h + j + l + n + o + p;
}

LUMEN_FFI_EXPORT float lumen_ffi_f32_return(void) { return 1.25f; }
LUMEN_FFI_EXPORT double lumen_ffi_f64_return(void) { return 2.5; }

LUMEN_FFI_EXPORT int32_t lumen_ffi_write_pair(void *out) {
    struct pair_layout { int32_t first; double second; };
    struct pair_layout *pair = (struct pair_layout *)out;
    if (pair == NULL) return -1;
    pair->first = 1234567;
    pair->second = 3.25;
    return (int32_t)sizeof(*pair);
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_fixed_var_sum(int32_t count, ...) {
    va_list values;
    int32_t total = 0;
    va_start(values, count);
    for (int32_t i = 0; i < count; ++i) total += va_arg(values, int32_t);
    va_end(values);
    return total;
}

LUMEN_FFI_EXPORT const char *lumen_ffi_invalid_utf8(void) {
    static const char invalid[] = { (char)0xc3, (char)0x28, 0 };
    return invalid;
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_check_utf16(const uint16_t *text) {
    if (text == NULL) return 0;
    return text[0] == 'A' && text[1] == 0x03a9 &&
           text[2] == 0xd83d && text[3] == 0xde42 && text[4] == 0;
}

LUMEN_FFI_EXPORT float lumen_ffi_force_aligned_sse(float a, float b, float c, float d) {
    __attribute__((aligned(16))) volatile float result[4];
    __m128 values = _mm_set_ps(d, c, b, a);
    _mm_store_ps((float *)result, values);
    return result[0] + result[1] + result[2] + result[3];
}

typedef int64_t (*lumen_cb0)(void);
typedef int64_t (*lumen_cb1)(int64_t);
typedef int64_t (*lumen_cb2)(int64_t, int64_t);
typedef int64_t (*lumen_cb3)(int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb4)(int64_t, int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb5)(int64_t, int64_t, int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb6)(int64_t, int64_t, int64_t, int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb7)(int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb8)(int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t);
typedef int64_t (*lumen_cb_ptr1)(void *);
typedef void (*lumen_cb_void0)(void);
typedef int8_t (*lumen_cb_mixed)(uint8_t, int8_t, void *, bool);
typedef void *(*lumen_cb_ptr_identity)(void *);
typedef void (*lumen_cb_void_mixed)(void *, bool);
typedef bool (*lumen_cb_bool0)(void);

LUMEN_FFI_EXPORT int64_t lumen_ffi_invoke(void *callback, int32_t arity) {
    switch (arity) {
        case 0: return ((lumen_cb0)callback)();
        case 1: return ((lumen_cb1)callback)(1);
        case 2: return ((lumen_cb2)callback)(1, 2);
        case 3: return ((lumen_cb3)callback)(1, 2, 3);
        case 4: return ((lumen_cb4)callback)(1, 2, 3, 4);
        case 5: return ((lumen_cb5)callback)(1, 2, 3, 4, 5);
        case 6: return ((lumen_cb6)callback)(1, 2, 3, 4, 5, 6);
        case 7: return ((lumen_cb7)callback)(1, 2, 3, 4, 5, 6, 7);
        case 8: return ((lumen_cb8)callback)(1, 2, 3, 4, 5, 6, 7, 8);
        default: return -1;
    }
}

LUMEN_FFI_EXPORT int64_t lumen_ffi_call_one(void *callback, int64_t value) {
    return ((lumen_cb1)callback)(value);
}

/* Keep the native function-pointer prototype pointer-typed. This exercises
 * the exact `i64(ptr)` callback ABI rather than relying on integer-register
 * equivalence between an int64_t and a pointer. */
LUMEN_FFI_EXPORT int64_t lumen_ffi_call_ptr_one(void *callback, void *value) {
    return ((lumen_cb_ptr1)callback)(value);
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_call_void0(void *callback) {
    ((lumen_cb_void0)callback)();
    return 42;
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_call_bool0(void *callback) {
    return ((lumen_cb_bool0)callback)() ? 1 : 0;
}

LUMEN_FFI_EXPORT int8_t lumen_ffi_call_mixed_callback(void *callback) {
    return ((lumen_cb_mixed)callback)(UINT8_MAX, -1, (void *)(uintptr_t)0x1234, true);
}

LUMEN_FFI_EXPORT void *lumen_ffi_call_ptr_identity(void *callback, void *value) {
    return ((lumen_cb_ptr_identity)callback)(value);
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_call_void_mixed(void *callback) {
    ((lumen_cb_void_mixed)callback)((void *)(uintptr_t)0x1234, true);
    return 42;
}

LUMEN_FFI_EXPORT int64_t lumen_ffi_repeat(void *callback, int32_t count) {
    int64_t total = 0;
    for (int32_t i = 0; i < count; ++i) total += ((lumen_cb1)callback)(i);
    return total;
}

static void *worker_callback;
static int64_t worker_result;
#ifdef _WIN32
static DWORD WINAPI invoke_worker(LPVOID ignored) {
    (void)ignored;
    worker_result = ((lumen_cb1)worker_callback)(41);
    return 0;
}
#else
static void *invoke_worker(void *ignored) {
    (void)ignored;
    worker_result = ((lumen_cb1)worker_callback)(41);
    return NULL;
}
#endif

/* Only one call is active in the fixture, and joining the worker establishes
 * the happens-before relation for worker_result on each platform. */
LUMEN_FFI_EXPORT int64_t lumen_ffi_foreign_thread(void *callback) {
    worker_callback = callback;
    worker_result = -1;
#ifdef _WIN32
    HANDLE worker = CreateThread(NULL, 0, invoke_worker, NULL, 0, NULL);
    if (worker == NULL) return -2;
    if (WaitForSingleObject(worker, INFINITE) != WAIT_OBJECT_0) {
        CloseHandle(worker);
        return -3;
    }
    CloseHandle(worker);
#else
    pthread_t worker;
    if (pthread_create(&worker, NULL, invoke_worker, NULL) != 0) return -2;
    if (pthread_join(worker, NULL) != 0) return -3;
#endif
    return worker_result;
}

LUMEN_FFI_EXPORT int32_t lumen_ffi_sort(void *callback) {
    int32_t values[] = {3, 1, 2};
    qsort(values, 3, sizeof(values[0]), (int (*)(const void *, const void *))callback);
    return values[0] * 100 + values[1] * 10 + values[2];
}

static void *shutdown_callback;
static char shutdown_library_path[4096];
static void invoke_after_shutdown(void) {
    printf("post-engine callback: %lld\n", (long long)((lumen_cb0)shutdown_callback)());
    printf("post-engine pin loaded: %d\n", lumen_ffi_probe_loaded(shutdown_library_path));
}
LUMEN_FFI_EXPORT int32_t lumen_ffi_after_shutdown(void *callback, const char *library_path) {
    if (library_path == NULL || strlen(library_path) >= sizeof(shutdown_library_path)) return -1;
    memcpy(shutdown_library_path, library_path, strlen(library_path) + 1);
    shutdown_callback = callback;
    return atexit(invoke_after_shutdown);
}
