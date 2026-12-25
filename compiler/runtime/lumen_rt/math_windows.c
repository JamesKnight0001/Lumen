/* The math functions of C on Windows.
   The static library of the MinGW toolchain has x87 versions of sin and cos.
   They are wrong for large numbers, cos(1e22) gave -0.88 and is 0.52, and its
   exp and pow differ from the ones of the interpreters in the last digits.
   ucrtbase.dll is a part of Windows and has accurate versions. A definition
   here comes before one of a static library, so all code gets them: this file,
   compiled Lumen code and the C libraries of a program. The compiler has the
   same in src/windows_math.rs. */
#ifdef _WIN32

/* Not static: the headers of MinGW declare some callers `inline`. */
FARPROC lumen_windows_math(FARPROC *known, const char *name) {
    FARPROC f = __atomic_load_n(known, __ATOMIC_RELAXED);
    if (f) return f;
    HMODULE library = system_library("ucrtbase.dll");
    f = library ? GetProcAddress(library, name) : NULL;
    if (!f) {
        fprintf(stderr, "ucrtbase.dll of Windows has no function %s\n", name);
        exit(1);
    }
    __atomic_store_n(known, f, __ATOMIC_RELAXED);
    return f;
}

#define MATH_1(T, NAME) \
    T NAME(T x) { \
        static FARPROC known; \
        return ((T (*)(T))lumen_windows_math(&known, #NAME))(x); \
    }
#define MATH_2(T, NAME) \
    T NAME(T x, T y) { \
        static FARPROC known; \
        return ((T (*)(T, T))lumen_windows_math(&known, #NAME))(x, y); \
    }
#define MATH_BOTH_1(NAME) MATH_1(double, NAME) MATH_1(float, NAME##f)
#define MATH_BOTH_2(NAME) MATH_2(double, NAME) MATH_2(float, NAME##f)

MATH_BOTH_1(sin)
MATH_BOTH_1(cos)
MATH_BOTH_1(tan)
MATH_BOTH_1(asin)
MATH_BOTH_1(acos)
MATH_BOTH_1(atan)
MATH_BOTH_1(sinh)
MATH_BOTH_1(cosh)
MATH_BOTH_1(tanh)
MATH_BOTH_1(exp)
MATH_BOTH_1(exp2)
MATH_BOTH_1(expm1)
MATH_BOTH_1(log)
MATH_BOTH_1(log2)
MATH_BOTH_1(log10)
MATH_BOTH_1(log1p)
MATH_BOTH_1(cbrt)
MATH_BOTH_1(erf)
MATH_BOTH_1(erfc)
MATH_BOTH_1(lgamma)
MATH_BOTH_1(tgamma)
MATH_BOTH_2(pow)
MATH_BOTH_2(atan2)

#endif
