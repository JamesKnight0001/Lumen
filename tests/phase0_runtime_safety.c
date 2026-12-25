#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>

#include "../compiler/runtime/lumen_rt.c"

_Static_assert(sizeof(lumen_live_allocs) == sizeof(int64_t),
               "live allocation counter must be fixed width");
_Static_assert(sizeof(lumen_total_allocs) == sizeof(int64_t),
               "total allocation counter must be fixed width");
_Static_assert(sizeof(lumen_allocs_since_gc) == sizeof(int64_t),
               "GC allocation counter must match generated i64 access");

#if defined(__GNUC__) || defined(__clang__)
#define TEST_NOINLINE __attribute__((noinline))
#else
#define TEST_NOINLINE
#endif

static LumenVal callback_add(LumenVal value) {
    return lumen_add(value, lumen_from_int(40));
}

static int64_t callback_handle;
static LumenVal wrong_arity_fn;

typedef LumenVal (*NoArgFn)(void);

static int expect_runtime_error(NoArgFn fn) {
    LumenJmp *buf = lumen_try_push();
    assert(buf != NULL);
    if (lumen_setjmp(buf) != 0) return 1;
    (void)fn();
    lumen_try_pop();
    return 0;
}

static LumenVal two_arg_callback(LumenVal a, LumenVal b) {
    return lumen_add(a, b);
}

static LumenVal call_wrong_arity(void) {
    return lumen_call1(wrong_arity_fn, lumen_from_int(1));
}

static LumenVal overflow_add(void) {
    (void)lumen_size_add(SIZE_MAX, 1, "test add");
    return lumen_nil();
}

static LumenVal overflow_int(void) {
    return lumen_add(lumen_from_int(INT64_MAX), lumen_from_int(1));
}

static LumenVal overflow_mul(void) {
    (void)lumen_size_mul(SIZE_MAX, 2, "test multiply");
    return lumen_nil();
}

static LumenVal valid_int_inf(void) {
    // int() saturates inf to the i64 maximum, as every engine does.
    return lumen_to_int_val(lumen_from_double(INFINITY));
}

static LumenVal valid_int_high(void) {
    // 0x1p63 is just past the i64 range and saturates to INT64_MAX,
    // matching the interpreter's `as i64` conversion.
    return lumen_to_int_val(lumen_from_double(0x1p63));
}

static LumenVal valid_int_nan(void) {
    // lumen_from_double canonicalizes NaN; int(NaN) returns 0 (matches
    // interp's behavior, which never raised on NaN either).
    return lumen_to_int_val(lumen_from_double(NAN));
}

static LumenVal strict_gcd_nan(void) {
    // gcd still uses the strict int path (lumen_double_to_i64 + a check
    // that raises "gcd number out of range") - this exercises that the
    // B2 saturating change did NOT accidentally relax strict callers.
    return lumen_math_gcd(lumen_from_double(NAN), lumen_from_int(5));
}

static TEST_NOINLINE void register_callback_and_forget(void) {
    LumenVal fn = lumen_func_new((void *)callback_add, 1, "<fn callback_add>");
    callback_handle = lumen_to_int(lumen_cb_register(fn));
}

static TEST_NOINLINE void clobber_stack(void) {
    volatile uint64_t words[256];
    for (size_t i = 0; i < sizeof(words) / sizeof(words[0]); i++) words[i] = 0;
}

static void test_int_range(void) {
    /* Integers hold the full signed 64-bit range: a value outside the 48-bit
       NaN-box payload is promoted to a boxed int64, and a result outside the
       64 bits raises (LANG-21). The interpreter, VM, LLVM and ASM builds agree. */
    const int64_t max48 = (INT64_C(1) << 47) - 1;
    const int64_t min48 = -(INT64_C(1) << 47);

    assert(lumen_to_int(lumen_add(lumen_from_int(max48), lumen_from_int(1))) == max48 + 1);
    assert(lumen_to_int(lumen_sub(lumen_from_int(min48), lumen_from_int(1))) == min48 - 1);
    assert(lumen_to_int(lumen_mul(lumen_from_int(INT64_C(1) << 46), lumen_from_int(4))) == INT64_C(1) << 48);
    assert(lumen_to_int(lumen_pow(lumen_from_int(2), lumen_from_int(48))) == INT64_C(1) << 48);
    assert(lumen_to_int(lumen_neg(lumen_from_int(min48))) == max48 + 1);
    assert(expect_runtime_error(overflow_int));
}

static int arena_in(void *p) {
    for (ArenaChunk *c = arena_head; c; c = c->next)
        if ((char *)p >= c->base && (size_t)((char *)p - c->base) < c->used) return 1;
    return 0;
}

static void test_arena_insert(void) {
    int64_t mark = lumen_arena_mark();
    LumenVal list = lumen_list_new_arena(1);
    lumen_list_push(list, lumen_from_int(2));
    lumen_list_insert(list, 0, lumen_from_int(1));
    lumen_list_insert(list, 2, lumen_from_int(3));
    assert(arena_in(unbox_ptr(list)));
    assert(lumen_to_int(lumen_list_get(list, 0)) == 1);
    assert(lumen_to_int(lumen_list_get(list, 1)) == 2);
    assert(lumen_to_int(lumen_list_get(list, 2)) == 3);
    lumen_arena_reset(mark);
}

static void test_callback_root(void) {
    register_callback_and_forget();
    clobber_stack();
    lumen_gc_force();

    /* Only the registered callback's function object survives. Count the
       collector's objects: lumen_live_count() also counts the runtime's own
       tables, which it grows with xrealloc. */
    assert(gc_count == 1);
    typedef int64_t (*Callback)(int64_t, int64_t, int64_t, int64_t);
    Callback callback = (Callback)(intptr_t)callback_handle;
    assert(callback(2, 0, 0, 0) == 42);
}

static void test_drop_alias(void) {
    LumenVal value = lumen_str_new("alias-safe");
    LumenVal alias = value;
    int64_t before = lumen_live_count();
    lumen_release(value);
    assert(lumen_live_count() == before);
    assert(strcmp(lumen_cstr(alias), "alias-safe") == 0);
}

static void test_checked_realloc(void) {
    unsigned char *data = xrealloc(NULL, 4);
    assert(data != NULL);
    data = xrealloc(data, 32);
    assert(data != NULL);
    free(data);
}

static void test_checked_sizes(void) {
    assert(expect_runtime_error(overflow_add));
    assert(expect_runtime_error(overflow_mul));
}

static void test_closure_arity(void) {
    wrong_arity_fn = lumen_func_new((void *)two_arg_callback, 2, "<fn two_arg_callback>");
    assert(expect_runtime_error(call_wrong_arity));
}

static void test_float_to_int_validation(void) {
    // B2 fix: user-facing int() saturates out-of-range floats into the
    // 48-bit int domain instead of aborting. Associated strict callers
    // (gcd/lcm/factorial) still raise. Verify both halves behave.
    assert(lumen_to_int(valid_int_inf()) == INT64_MAX);
    assert(lumen_to_int(valid_int_high()) == INT64_MAX);
    assert(lumen_to_int(valid_int_nan()) == 0);
    assert(expect_runtime_error(strict_gcd_nan));
}

static void test_input_eof(void) {
#ifdef _WIN32
    const char *empty = "NUL";
#else
    const char *empty = "/dev/null";
#endif
    assert(freopen(empty, "rb", stdin) != NULL);
    int64_t before = lumen_live_count();
    assert(lumen_is_nil(lumen_input(lumen_nil())));
    assert(lumen_live_count() == before);
}

int main(void) {
    volatile uint64_t stack_anchor = 0;
    lumen_gc_init((void *)&stack_anchor);
    arena_enabled = 1;

    test_int_range();
    test_arena_insert();
    test_callback_root();
    test_drop_alias();
    test_checked_realloc();
    test_checked_sizes();
    test_closure_arity();
    test_float_to_int_validation();
    test_input_eof();
    return 0;
}
