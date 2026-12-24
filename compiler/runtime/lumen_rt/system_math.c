/* ---- math functions of the system on Windows ------------------------------
   The compiler links its own C library into a program. Its `sin` and `cos`
   use an instruction that is wrong for large numbers (sin(1.0e10) had five
   right digits less), and its `pow` and `exp` differ from those in the
   compiler, so `lumen run` and a build gave different digits. These take the
   place of the linked ones everywhere, also in code that LLVM makes, and call
   ucrtbase.dll, which belongs to Windows. system_math.rs has the same list. */
#ifdef _WIN32
static void *system_math(const char *name) {
    HMODULE library = system_library("ucrtbase.dll");
    void *function = library ? (void *)GetProcAddress(library, name) : NULL;
    if (function) return function;
    fprintf(stderr, "lumen: ucrtbase.dll of Windows has no function %s\n", name);
    exit(1);
}
#define SYSTEM_MATH(name, parameters, arguments) \
    double name parameters { \
        static double (*function) parameters; \
        double (*known) parameters = __atomic_load_n(&function, __ATOMIC_ACQUIRE); \
        if (__builtin_expect(!known, 0)) { \
            known = (double (*) parameters)system_math(#name); \
            __atomic_store_n(&function, known, __ATOMIC_RELEASE); \
        } \
        return known arguments; \
    }
#define SYSTEM_MATH_1(name) SYSTEM_MATH(name, (double x), (x))
#define SYSTEM_MATH_2(name) SYSTEM_MATH(name, (double x, double y), (x, y))
SYSTEM_MATH_1(sin)
SYSTEM_MATH_1(cos)
SYSTEM_MATH_1(tan)
SYSTEM_MATH_1(asin)
SYSTEM_MATH_1(acos)
SYSTEM_MATH_1(atan)
SYSTEM_MATH_1(sinh)
SYSTEM_MATH_1(cosh)
SYSTEM_MATH_1(tanh)
SYSTEM_MATH_1(exp)
SYSTEM_MATH_1(expm1)
SYSTEM_MATH_1(log)
SYSTEM_MATH_1(log1p)
SYSTEM_MATH_1(log2)
SYSTEM_MATH_1(log10)
SYSTEM_MATH_1(cbrt)
SYSTEM_MATH_1(erf)
SYSTEM_MATH_1(erfc)
SYSTEM_MATH_2(pow)
SYSTEM_MATH_2(atan2)
SYSTEM_MATH_2(hypot)
#endif

