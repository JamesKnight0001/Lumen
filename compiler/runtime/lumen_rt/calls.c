
// A function-pointer parameter of a @nogc function, called from managed code.
// Only a native address (an integer, or nil for NULL) is valid: a Lumen
// closure object is not code, and calling it would crash.
int64_t lumen_ffi_argfnptr(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    if (lumen_is_nil(v)) return 0;
    lumen_die("a @nogc function pointer parameter needs a @nogc function or a native address; "
              "pass the @nogc function by name, as in apply(square, 3)");
    return 0;
}

// C text returned by an extern declared `-> str` or `-> str?`. The text is
// borrowed, so it is copied and never freed. `who` is "library!function".
LumenVal lumen_ffi_retstr(int64_t word, const char *who, int64_t nullable) {
    const uint8_t *s = (const uint8_t *)(uintptr_t)word;
    char msg[256];
    if (!s) {
        if (nullable) return lumen_nil();
        snprintf(msg, sizeof msg, "FFI: %s returned NULL for str", who);
        lumen_die(msg);
    }
    size_t n = strlen((const char *)s);
    for (size_t i = 0; i < n;) {
        uint8_t a = s[i];
        size_t tail = a < 0x80 ? 0 : a >= 0xC2 && a <= 0xDF ? 1 : a >= 0xE0 && a <= 0xEF ? 2
                    : a >= 0xF0 && a <= 0xF4 ? 3 : 4;
        // The terminating NUL is not a continuation byte, so a cut-off
        // sequence stops there and never reads past the end.
        int ok = tail < 4;
        for (size_t k = 1; ok && k <= tail; k++) ok = (s[i + k] & 0xC0) == 0x80;
        if (ok && tail > 1) {
            uint8_t b = s[i + 1];
            ok = !((a == 0xE0 && b < 0xA0) || (a == 0xED && b >= 0xA0) ||
                   (a == 0xF0 && b < 0x90) || (a == 0xF4 && b >= 0x90));
        }
        if (!ok) {
            snprintf(msg, sizeof msg, "FFI: %s returned invalid UTF-8 for str", who);
            lumen_die(msg);
        }
        i += tail + 1;
    }
    return lumen_str_new_len((const char *)s, n);
}

int64_t lumen_ffi_argdouble(LumenVal v) {
    // FFI float arg: coerce any numeric Lumen value to a double, then return its
    // raw bits so the caller/asm can place it in an xmm register unchanged.
    double d;
    if (is_double(v)) d = lumen_to_double(v);
    else if (is_int(v)) d = (double)lumen_to_int(v);
    else if (lumen_is_bool(v)) d = (double)(v & 1);
    else d = 0.0;
    int64_t bits;
    memcpy(&bits, &d, 8);
    return bits;
}

int64_t lumen_ffi_argf32(LumenVal v) {
    double d;
    if (is_double(v)) d = lumen_to_double(v);
    else if (is_int(v)) d = (double)lumen_to_int(v);
    else if (lumen_is_bool(v)) d = (double)(v & 1);
    else d = 0.0;
    float f = (float)d;
    uint32_t bits;
    memcpy(&bits, &f, sizeof bits);
    return (int64_t)bits;
}

// The value of argument `v` of an extern call. A list, map, struct or function
// is no C value, and text or a buffer is no number. `what` is the message up
// to the type, from `argument_text` in ffi_descriptor.rs.
static int ffi_is_object(LumenVal v) {
    if (!lumen_is_ptr(v) || is_int(v)) return 0;
    int kind = ((LumenObj *)unbox_ptr(v))->kind;
    return kind != OBJ_STR && kind != OBJ_CBUF;
}

static void ffi_refuse(const char *what, LumenVal v) {
    char msg[512];
    snprintf(msg, sizeof msg, "%s, got %s", what, lumen_kind_name(v));
    lumen_die(msg);
}

/* The word arguments of an extern call. The rule and the texts are those of
   ExternDescriptor::validate_call in ffi_descriptor.rs. */
static void ffi_refuse_with(const char *what, LumenVal v, const char *fix) {
    char msg[512];
    if (is_int(v)) snprintf(msg, sizeof msg, "%s, got %lld%s", what, (long long)lumen_to_int(v), fix);
    else snprintf(msg, sizeof msg, "%s, got %s%s", what, lumen_kind_name(v), fix);
    lumen_die(msg);
}

static int64_t ffi_not_an_int(LumenVal v, const char *what) {
    int is_text = lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_STR;
    ffi_refuse_with(what, v, is_double(v) || is_text ? "; convert it with int(x)" : "");
    return 0;
}

/* An integer that keeps its bits in this width, signed or not. */
static int64_t ffi_narrow(LumenVal v, const char *what, int bits) {
    if (lumen_is_bool(v)) return v & 1;
    if (!is_int(v)) return ffi_not_an_int(v, what);
    int64_t n = lumen_to_int(v);
    if (n < -((int64_t)1 << (bits - 1)) || n >= (int64_t)1 << bits) {
        char fix[80];
        snprintf(fix, sizeof fix, "; for its low %d bits, write n & 0x%llx", bits,
                 (1ull << bits) - 1);
        ffi_refuse_with(what, v, fix);
    }
    return n;
}

int64_t lumen_ffi_argi8_of(LumenVal v, const char *what) { return ffi_narrow(v, what, 8); }
int64_t lumen_ffi_argi16_of(LumenVal v, const char *what) { return ffi_narrow(v, what, 16); }
int64_t lumen_ffi_argi32_of(LumenVal v, const char *what) { return ffi_narrow(v, what, 32); }

int64_t lumen_ffi_argbool_of(LumenVal v, const char *what) {
    if (lumen_is_bool(v)) return v & 1;
    if (is_int(v) && (uint64_t)lumen_to_int(v) < 2) return lumen_to_int(v);
    ffi_refuse_with(what, v, is_int(v) || is_double(v) ? "; compare it, as in x != 0" : "");
    return 0;
}

/* A word: an integer, or an address as a number. */
int64_t lumen_ffi_argi64_of(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    if (lumen_is_bool(v)) return v & 1;
    if (lumen_is_nil(v)) return 0;
    if (lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == OBJ_CBUF) return lumen_ffi_argint(v);
    return ffi_not_an_int(v, what);
}

/* An address: that of a buffer or a text, a number, or nil for NULL. */
int64_t lumen_ffi_argptr_of(LumenVal v, const char *what) {
    if (lumen_is_bool(v) || is_double(v) || ffi_is_object(v)) ffi_refuse(what, v);
    return lumen_ffi_argint(v);
}

int64_t lumen_ffi_argint_of(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    if (ffi_is_object(v)) ffi_refuse(what, v);
    return lumen_ffi_argint(v);
}

int64_t lumen_ffi_argdouble_of(LumenVal v, const char *what) {
    if (is_double(v)) {
        double d = lumen_to_double(v);
        int64_t bits;
        memcpy(&bits, &d, 8);
        return bits;
    }
    if (lumen_is_ptr(v) && !is_int(v)) ffi_refuse(what, v);
    return lumen_ffi_argdouble(v);
}

int64_t lumen_ffi_argf32_of(LumenVal v, const char *what) {
    if (lumen_is_ptr(v) && !is_int(v)) ffi_refuse(what, v);
    return lumen_ffi_argf32(v);
}

int64_t lumen_ffi_argvar(LumenVal v) {
    if (is_double(v)) {
        double d = lumen_to_double(v);
        int64_t bits;
        memcpy(&bits, &d, 8);
        return bits;
    }
    return lumen_ffi_argint(v);
}

int64_t lumen_ffi_argvar_of(LumenVal v, const char *what) {
    if (ffi_is_object(v)) ffi_refuse(what, v);
    return lumen_ffi_argvar(v);
}

/* Sorts the variadic arguments of a C call, for a target that passes integers
   and floats in separate registers. `words` gets `ints` integer registers,
   `floats` float registers, and then the stack, in the order of the call. */
void lumen_ffi_sort_variadic(const LumenVal *values, const int64_t *bits, int64_t n,
                             int64_t *words, int64_t count, int64_t ints, int64_t floats) {
    int64_t i = 0, f = ints, s = ints + floats;
    memset(words, 0, (size_t)count * sizeof *words);
    for (int64_t k = 0; k < n; k++) {
        int64_t *next = is_double(values[k]) ? (f < ints + floats ? &f : &s) : (i < ints ? &i : &s);
        words[(*next)++] = bits[k];
    }
}

#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
extern int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm);
__asm__(
    ".globl lumen_raw_ffi_call\n"
    "lumen_raw_ffi_call:\n"
    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rsi\n"
    "    pushq %rdi\n"
    "    pushq %rbx\n"
    "    movq %rcx, %rax\n"
    "    movq %rdx, %rbx\n"
    "    movq %r8, %rdi\n"
    "    pushq %r9\n"
    "    movq %rbx, %r11\n"
    "    subq $4, %r11\n"
    "    jg 1f\n"
    "    xorq %r11, %r11\n"
    "1:  leaq 32(,%r11,8), %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    andq $-16, %rsp\n"
    "    movq $4, %r10\n"
    "2:  cmpq %rbx, %r10\n"
    "    jge 3f\n"
    "    movq (%rdi,%r10,8), %r11\n"
    "    leaq -4(%r10), %rcx\n"
    "    movq %r11, 32(%rsp,%rcx,8)\n"
    "    incq %r10\n"
    "    jmp 2b\n"
    "3:  cmpq $1, %rbx\n"
    "    jl 9f\n"
    "    movq (%rdi), %rcx\n"
    "    movq (%rdi), %xmm0\n"
    "    cmpq $2, %rbx\n"
    "    jl 9f\n"
    "    movq 8(%rdi), %rdx\n"
    "    movq 8(%rdi), %xmm1\n"
    "    cmpq $3, %rbx\n"
    "    jl 9f\n"
    "    movq 16(%rdi), %r8\n"
    "    movq 16(%rdi), %xmm2\n"
    "    cmpq $4, %rbx\n"
    "    jl 9f\n"
    "    movq 24(%rdi), %r9\n"
    "    movq 24(%rdi), %xmm3\n"
    "9:  call *%rax\n"
    "    leaq -32(%rbp), %rsp\n"
    "    popq %r10\n"
    "    movq %xmm0, (%r10)\n"
    "    popq %rbx\n"
    "    popq %rdi\n"
    "    popq %rsi\n"
    "    popq %rbp\n"
    "    ret\n"
);
#elif !defined(_WIN32) && defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
extern int64_t rt_sysv_call_regs(void *fn, const int64_t *gp, const int64_t *fp, int64_t nfp,
                                 const int64_t *stk, int64_t nstk, int64_t *out_xmm);
__asm__(
    ".text\n"
    ".globl rt_sysv_call_regs\n"
    "rt_sysv_call_regs:\n"
    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rbx\n"
    "    pushq %r12\n"
    "    pushq %r13\n"
    "    pushq %r14\n"
    "    movq %rdi, %r12\n"       /* r12 = fn */
    "    movq %rsi, %rbx\n"       /* rbx = gp */
    "    movq %rdx, %r13\n"       /* r13 = fp */
    "    movq 16(%rbp), %r14\n"   /* r14 = out_xmm */
    "    movq %rcx, %rax\n"       /* rax = nfp (preserved cleanly in %r10) */
    "    movq %rcx, %r10\n"
    "    movq %r9, %r11\n"        /* r11 = nstk */
    "    testq %r11, %r11\n"
    "    jle 2f\n"
    "    movq %r11, %rcx\n"
    "    shlq $3, %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    xorq %rcx, %rcx\n"
    "1:  movq (%r8,%rcx,8), %rax\n"
    "    movq %rax, (%rsp,%rcx,8)\n"
    "    incq %rcx\n"
    "    cmpq %r11, %rcx\n"
    "    jl 1b\n"
    "2:  movq 0(%r13), %xmm0\n"
    "    movq 8(%r13), %xmm1\n"
    "    movq 16(%r13), %xmm2\n"
    "    movq 24(%r13), %xmm3\n"
    "    movq 32(%r13), %xmm4\n"
    "    movq 40(%r13), %xmm5\n"
    "    movq 48(%r13), %xmm6\n"
    "    movq 56(%r13), %xmm7\n"
    "    movq 0(%rbx), %rdi\n"
    "    movq 8(%rbx), %rsi\n"
    "    movq 16(%rbx), %rdx\n"
    "    movq 24(%rbx), %rcx\n"
    "    movq 32(%rbx), %r8\n"
    "    movq 40(%rbx), %r9\n"
    "    movl %r10d, %eax\n"
    "    call *%r12\n"
    "    movq %xmm0, (%r14)\n"
    "    leaq -32(%rbp), %rsp\n"
    "    popq %r14\n"
    "    popq %r13\n"
    "    popq %r12\n"
    "    popq %rbx\n"
    "    popq %rbp\n"
    "    ret\n"
);

static int64_t lumen_raw_ffi_call_masked(void *fnptr, int64_t argc, const int64_t *args,
                                         int64_t fmask, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    int ngp = 0, nfp = 0, nstk = 0;
    for (int64_t i = 0; i < argc && i < 16; i++) {
        if ((fmask >> i) & 1) {
            if (nfp < 8) fp[nfp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        } else {
            if (ngp < 6) gp[ngp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        }
    }
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, nfp, stk, nstk, out_xmm ? out_xmm : &dummy);
}

static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    for (int64_t i = 0; i < argc && i < 6; i++) gp[i] = args[i];
    for (int64_t i = 0; i < argc && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 6; i < argc && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, argc > 8 ? 8 : argc, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#elif !defined(_WIN32) && defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
extern int64_t rt_aapcs64_call_regs(void *fn, const int64_t *gp, const int64_t *fp,
                                    const int64_t *stk, int64_t nstk, int64_t *out_xmm);
__asm__(
    ".text\n"
    ".globl rt_aapcs64_call_regs\n"
    "rt_aapcs64_call_regs:\n"
    "    stp x29, x30, [sp, #-48]!\n"
    "    mov x29, sp\n"
    "    stp x19, x20, [sp, #16]\n"
    "    stp x21, x22, [sp, #32]\n"
    "    mov x19, x0\n"
    "    mov x20, x1\n"
    "    mov x21, x2\n"
    "    mov x22, x5\n"
    "    cbz x4, 2f\n"
    "    add x9, x4, #1\n"
    "    lsr x9, x9, #1\n"
    "    lsl x9, x9, #4\n"
    "    sub sp, sp, x9\n"
    "    mov x10, #0\n"
    "1:  ldr x11, [x3, x10, lsl #3]\n"
    "    str x11, [sp, x10, lsl #3]\n"
    "    add x10, x10, #1\n"
    "    cmp x10, x4\n"
    "    blt 1b\n"
    "2:  ldp d0, d1, [x21, #0]\n"
    "    ldp d2, d3, [x21, #16]\n"
    "    ldp d4, d5, [x21, #32]\n"
    "    ldp d6, d7, [x21, #48]\n"
    "    ldp x0, x1, [x20, #0]\n"
    "    ldp x2, x3, [x20, #16]\n"
    "    ldp x4, x5, [x20, #32]\n"
    "    ldp x6, x7, [x20, #48]\n"
    "    blr x19\n"
    "    str d0, [x22]\n"
    "    mov sp, x29\n"
    "    ldp x19, x20, [sp, #16]\n"
    "    ldp x21, x22, [sp, #32]\n"
    "    ldp x29, x30, [sp], #48\n"
    "    ret\n"
);

static int64_t lumen_raw_ffi_call_masked(void *fnptr, int64_t argc, const int64_t *args,
                                         int64_t fmask, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    int ngp = 0, nfp = 0, nstk = 0;
    for (int64_t i = 0; i < argc && i < 16; i++) {
        if ((fmask >> i) & 1) {
            if (nfp < 8) fp[nfp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        } else {
            if (ngp < 8) gp[ngp++] = args[i];
            else if (nstk < 16) stk[nstk++] = args[i];
        }
    }
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}

static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    for (int64_t i = 0; i < argc && i < 8; i++) { gp[i] = args[i]; fp[i] = args[i]; }
    int64_t nstk = 0;
    for (int64_t i = 8; i < argc && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#else
static int64_t lumen_raw_ffi_call(void *fnptr, int64_t argc, const int64_t *args, int64_t *out_xmm) {
    typedef int64_t (*CFn)(int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t, int64_t);
    int64_t a[8] = {0};
    for (int64_t i = 0; i < argc && i < 8; i++) a[i] = args[i];
    if (out_xmm) *out_xmm = 0;
    return ((CFn)fnptr)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]);
}
#endif

#if defined(_WIN32) && (defined(__x86_64__) || defined(_M_X64)) && (defined(__GNUC__) || defined(__clang__))
// x64 calling convention to invoke a virtual method by raw function pointer:
//   - obj is passed as the implicit `this` in the first integer slot (rcx),
//   - the first 3 user args go in rdx/r8/r9 (mirrored into xmm1-3 in case the
//     callee expects floating-point), and any beyond that are spilled to the
//     stack above the 32-byte shadow space, keeping rsp 16-byte aligned,
//   - integer return comes back in rax; the xmm0 return is copied out via out_xmm
//     so the C caller can reinterpret it as a double when needed.
extern int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm);
__asm__(
    ".globl lumen_com_trampoline\n"
    "lumen_com_trampoline:\n"

    "    pushq %rbp\n"
    "    movq %rsp, %rbp\n"
    "    pushq %rsi\n"
    "    pushq %rdi\n"
    "    pushq %rbx\n"
    "    movq %rcx, %rax\n"
    "    movq %rdx, %rsi\n"
    "    movq %r8, %rbx\n"
    "    movq %r9, %rdi\n"
    "    movq 48(%rbp), %r10\n"
    "    pushq %r10\n"

    "    movq %rbx, %r11\n"
    "    subq $3, %r11\n"
    "    jg 1f\n"
    "    xorq %r11, %r11\n"
    "1:  leaq 32(,%r11,8), %rcx\n"
    "    addq $15, %rcx\n"
    "    andq $-16, %rcx\n"
    "    subq %rcx, %rsp\n"
    "    andq $-16, %rsp\n"

    "    movq $3, %r10\n"
    "2:  cmpq %rbx, %r10\n"
    "    jge 3f\n"
    "    movq (%rdi,%r10,8), %r11\n"
    "    leaq -3(%r10), %rcx\n"
    "    movq %r11, 32(%rsp,%rcx,8)\n"
    "    incq %r10\n"
    "    jmp 2b\n"
    "3:\n"

    "    movq %rsi, %rcx\n"
    "    cmpq $1, %rbx\n"
    "    jl 9f\n"
    "    movq (%rdi), %rdx\n"
    "    movq (%rdi), %xmm1\n"
    "    cmpq $2, %rbx\n"
    "    jl 9f\n"
    "    movq 8(%rdi), %r8\n"
    "    movq 8(%rdi), %xmm2\n"
    "    cmpq $3, %rbx\n"
    "    jl 9f\n"
    "    movq 16(%rdi), %r9\n"
    "    movq 16(%rdi), %xmm3\n"
    "9:  call *%rax\n"

    "    leaq -32(%rbp), %rsp\n"
    "    popq %r10\n"
    "    movq %xmm0, (%r10)\n"
    "    popq %rbx\n"
    "    popq %rdi\n"
    "    popq %rsi\n"
    "    popq %rbp\n"
    "    ret\n"
);
#elif !defined(_WIN32) && defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__))
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    int64_t gp[6] = {0}, fp[8] = {0}, stk[16] = {0};
    gp[0] = (int64_t)(uintptr_t)obj;
    for (int64_t i = 0; i < nargs && i < 5; i++) gp[i + 1] = args[i];
    for (int64_t i = 0; i < nargs && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 5; i < nargs && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_sysv_call_regs(fnptr, gp, fp, nargs > 8 ? 8 : nargs, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#elif !defined(_WIN32) && defined(__aarch64__) && (defined(__GNUC__) || defined(__clang__))
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    int64_t gp[8] = {0}, fp[8] = {0}, stk[16] = {0};
    gp[0] = (int64_t)(uintptr_t)obj;
    for (int64_t i = 0; i < nargs && i < 7; i++) gp[i + 1] = args[i];
    for (int64_t i = 0; i < nargs && i < 8; i++) fp[i] = args[i];
    int64_t nstk = 0;
    for (int64_t i = 7; i < nargs && nstk < 16; i++) stk[nstk++] = args[i];
    int64_t dummy = 0;
    return rt_aapcs64_call_regs(fnptr, gp, fp, stk, nstk, out_xmm ? out_xmm : &dummy);
}
#else
static int64_t lumen_com_trampoline(void *fnptr, void *obj, int64_t nargs,
                                    const int64_t *args, int64_t *out_xmm) {
    (void)fnptr; (void)obj; (void)nargs; (void)args; (void)out_xmm;
    lumen_die("vcall: COM/vtable calls are only supported on Win64");
    return 0;
}
#endif

LumenVal lumen_com_vcall(LumenVal obj_v, LumenVal slot_v, LumenVal args_v, LumenVal retkind_v) {
    void *obj = (void *)(intptr_t)lumen_ffi_argint(obj_v);
    int64_t slot = lumen_ffi_argint(slot_v);
    int64_t retkind = lumen_ffi_argint(retkind_v);
    if (!obj) lumen_die("vcall: null object");
    if (slot < 0) lumen_die("vcall: negative slot");
    /* The slot indexes a COM vtable we did not allocate, so we cannot know its
       true length. Cap to a generous bound (vtables almost never exceed a few
       hundred slots) to keep a hostile/huge slot from reading arbitrary memory. */
    if (slot > 4096) lumen_die("vcall: slot out of range");

    const int64_t *args = NULL;
    int64_t nargs = 0;
    if (lumen_is_ptr(args_v)) {
        LumenObj *o = unbox_ptr(args_v);
        if (o->kind == OBJ_CBUF) {
            LumenCBuf *b = (LumenCBuf *)o;
            if (b->len % 8 != 0) lumen_die("vcall: argument buffer length not a multiple of 8");
            args = (const int64_t *)b->data;
            nargs = (int64_t)(b->len / 8);
        }
    }
    // A COM object's first word points to its vtable; the method lives at [slot].
    void *vtbl = *(void **)obj;
    void *fnptr = ((void **)vtbl)[slot];

    int64_t out_xmm = 0;
    int64_t rax = lumen_com_trampoline(fnptr, obj, nargs, args, &out_xmm);
    if (retkind == 1) {
        double d;
        memcpy(&d, &out_xmm, 8);
        return lumen_from_double(d);
    }
    return lumen_from_int(rax);
}

LumenVal lumen_list_pop(LumenVal lst) {
    if (lumen_is_ptr(lst) && ((LumenObj *)unbox_ptr(lst))->kind == OBJ_MAP) lumen_die("method 'pop' on map expects 1 or 2 argument(s), got 0");
    LumenList *l = unbox_ptr(lst);
    LumenLock *held = change_begin(l, &l->state);
    if (l->len == 0) change_fail(held, &l->state, "pop from empty list");
    LumenVal last = l->items[l->len - 1];
    __atomic_store_n(&l->len, l->len - 1, __ATOMIC_RELEASE);
    change_end(held, &l->state);
    return last;
}
/* xs.pop(i): takes item `i` out and returns it. */
static LumenVal list_pop_at(LumenVal lst, LumenVal index) {
    if (!is_int(index)) lumen_die("list.pop: the index must be an integer");
    LumenList *l = unbox_ptr(lst);
    int64_t i = lumen_to_int(index);
    LumenLock *held = change_begin(l, &l->state);
    if (l->len == 0) change_fail(held, &l->state, "pop from empty list");
    if (i < 0 || (size_t)i >= l->len) change_fail(held, &l->state, "pop index out of range");
    LumenVal *at = &l->items[i];
    LumenVal item = *at;
    items_move(l, at, at + 1, l->len - (size_t)i - 1);
    __atomic_store_n(&l->len, l->len - 1, __ATOMIC_RELEASE);
    change_end(held, &l->state);
    return item;
}
int64_t lumen_insert_index(LumenVal v) {
    if (!is_int(v)) lumen_die("insert index must be int");
    return lumen_to_int(v);
}
void lumen_list_insert(LumenVal lst, int64_t idx, LumenVal v) {
    LumenList *l = unbox_ptr(lst);
    gc_write(l, v);
    LumenLock *held = change_begin(l, &l->state);
    if (idx < 0 || (size_t)idx > l->len) change_fail(held, &l->state, "insert index out of range");
    if (l->len == l->cap) lumen_list_grow(l, l->len + 1);
    LumenVal *at = &l->items[idx];
    items_move(l, at + 1, at, l->len - (size_t)idx);
    __atomic_store_n(at, v, __ATOMIC_RELAXED);
    __atomic_store_n(&l->len, l->len + 1, __ATOMIC_RELEASE);
    change_end(held, &l->state);
}
LumenVal lumen_list_contains(LumenVal lst, LumenVal v);

static LumenVal items_of(LumenVal v, const char *name);

LumenVal lumen_sum(LumenVal lst) {
    lst = items_of(lst, "sum");
    LumenList *l = list_steady(lst);
    int all_int = 1;
    for (size_t i = 0; i < l->len; i++) if (!is_int(l->items[i])) { all_int = 0; break; }
    if (all_int) {
        int64_t s = 0;
        for (size_t i = 0; i < l->len; i++) s = lumen_i64_add(s, lumen_to_int(l->items[i]), INT_SUM);
        return lumen_from_int(s);
    }
    double s = 0;
    for (size_t i = 0; i < l->len; i++) {
        if (!is_num(l->items[i])) {
            char msg[128];
            snprintf(msg, sizeof msg, "sum() needs numbers, not %.80s", lumen_kind_name(l->items[i]));
            lumen_die(msg);
        }
        s += as_num(l->items[i]);
    }
    return lumen_from_double(s);
}
/* Whether `v` goes before `best` (`sign` -1) or after it (1). */
static int picks(LumenVal v, LumenVal best, int sign) {
    if (is_num(v) && is_num(best)) {
        double x = as_num(v), y = as_num(best);
        if (x != x || y != y) return 0;
    }
    return value_order(v, best, 0, "<") * sign > 0;
}
LumenVal lumen_min(LumenVal lst) {
    /* `__lt__` may collect garbage, and nothing else holds the items. */
    volatile LumenVal items = items_of(lst, "min");
    LumenList *l = list_steady(items);
    if (l->len == 0) { lumen_die("min() of an empty list"); }
    LumenVal best = l->items[0];
    for (size_t i = 1; i < l->len; i++)
        if (picks(l->items[i], best, -1)) best = l->items[i];
    return best;
}
LumenVal lumen_max(LumenVal lst) {
    /* `__lt__` may collect garbage, and nothing else holds the items. */
    volatile LumenVal items = items_of(lst, "max");
    LumenList *l = list_steady(items);
    if (l->len == 0) { lumen_die("max() of an empty list"); }
    LumenVal best = l->items[0];
    for (size_t i = 1; i < l->len; i++)
        if (picks(l->items[i], best, 1)) best = l->items[i];
    return best;
}
LumenVal lumen_abs(LumenVal v) {
    if (is_int(v)) {
        int64_t n = lumen_to_int(v);
        return lumen_from_int(n < 0 ? lumen_i64_sub(0, n, INT_ABS) : n);
    }
    if (!is_double(v)) die_needs("abs", "a number", v);
    return lumen_from_double(fabs(lumen_to_double(v)));
}

LumenVal lumen_round(LumenVal v) {
    if (is_int(v)) return v;
    if (!is_double(v)) die_needs("round", "a number", v);
    // round() returns an int. Saturate inf/-inf to i64_MAX/MIN, NaN to 0;
    // matches interp. No abort (was "round result out of range").
    return lumen_from_int(lumen_double_to_i64_sat(round(as_num(v))));
}

/* round(x, digits): see round_digits in src/builtins/base.rs. */
static int64_t lumen_round_integer(int64_t n, int64_t digits) {
    if (digits < -19) return 0;
    uint64_t unit = 1, size = n < 0 ? 0 - (uint64_t)n : (uint64_t)n;
    for (int64_t i = digits; i < 0; i++) unit *= 10;
    uint64_t rest = size % unit;
    size -= rest;
    if (rest >= unit - rest) size += unit;
    /* 10^19 is more than any integer; a carry past 2^64 ends below `unit`. */
    if (size > (uint64_t)INT64_MAX + (n < 0) || (size < unit && rest >= unit - rest))
        lumen_die("round(): the result does not fit in an integer");
    return n < 0 ? (int64_t)(0 - size) : (int64_t)size;
}

static double lumen_round_float(double x, int64_t digits) {
    char text[768];
    if (!isfinite(x) || x == 0.0) return x;
    if (digits >= 0) {
        if (fabs(x) >= 9007199254740992.0 || digits > 323) return x;
        double steps = ldexp(x, (int)digits + 1);
        if (isfinite(steps) && steps == trunc(steps) && fmod(steps, 2.0) != 0.0) {
            double next = nextafter(x, x > 0 ? INFINITY : -INFINITY);
            if (fabs(next - x) >= pow(10.0, (double)-digits)) return x;
            x = next;
        }
        snprintf(text, sizeof text, "%.*f", (int)digits, x);
        return strtod(text, NULL);
    }
    /* A zero in front takes the carry of 99 to 100. */
    int len = snprintf(text, sizeof text, "0%.0f", trunc(fabs(x)));
    if (digits < 1 - len) return copysign(0.0, x);
    char *cut = text + len + digits;
    if (*cut >= '5') {
        char *last = cut - 1;
        while (*last == '9') *last-- = '0';
        ++*last;
    }
    memset(cut, '0', (size_t)-digits);
    return copysign(strtod(text, NULL), x);
}

LumenVal lumen_round_digits(LumenVal v, LumenVal digits) {
    if (!is_int(digits)) lumen_die("round(): the number of digits must be an integer");
    int64_t n = lumen_to_int(digits);
    if (is_int(v)) return n >= 0 ? v : lumen_from_int(lumen_round_integer(lumen_to_int(v), n));
    if (!is_double(v)) lumen_die("round(): expected a number");
    return lumen_from_double(lumen_round_float(lumen_to_double(v), n));
}

void lumen_assert(LumenVal cond) {
    if (!lumen_truthy(cond)) { lumen_die("assertion failed"); }
}

LumenVal lumen_type(LumenVal v) {
    return lumen_str_new(lumen_kind_name(v));
}

static LumenStr *as_str(LumenVal v) {
    if (lumen_is_ptr(v)) { LumenObj *o = unbox_ptr(v); if (o->kind == OBJ_STR) return (LumenStr*)o; }
    char msg[128];
    snprintf(msg, sizeof msg, "expected a string, got %.80s", lumen_kind_name(v));
    lumen_die(msg);
}
static const char *rt_text_arg(LumenVal v) { return as_str(v)->data; }
/* An int argument of a string or list method. */
int64_t rt_int_arg(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    char msg[128];
    snprintf(msg, sizeof msg, "expected an int, got %.80s", lumen_kind_name(v));
    lumen_die(msg);
}
