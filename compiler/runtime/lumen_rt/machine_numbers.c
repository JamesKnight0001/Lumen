/* Numbers with the types of the machine, for the `extern "C"` functions of
   assembly programs. `src/machine_numbers.rs` writes the calls and does the same
   for the interpreters: the codes of its `Op` and `TYPES` are the ones here. */

enum { M_ADD, M_SUB, M_MUL, M_DIV, M_FLOORDIV, M_MOD, M_SHL, M_SHR, M_LT, M_LE, M_GT, M_GE, M_MIN, M_MAX,
       M_NEG, M_ABS, M_NOT, M_CONVERT, M_ADOPT };
enum { M_I8, M_I16, M_I32, M_I64, M_U8, M_U16, M_U32, M_U64, M_F32, M_F64, M_BOOL };

static int64_t machine_cut(int type, int64_t n) {
    switch (type) {
    case M_I8: return (int8_t)n;
    case M_I16: return (int16_t)n;
    case M_I32: return (int32_t)n;
    case M_U8: return (uint8_t)n;
    case M_U16: return (uint16_t)n;
    case M_U32: return (uint32_t)n;
    default: return n;
    }
}

/* The nearest number for one that does not fit, and 0 for NaN. */
static int64_t machine_whole(double x, int type) {
    if (x != x) return 0;
    if (type == M_U64 && x >= 0)
        return x >= 18446744073709551616.0 ? -1 : (int64_t)(uint64_t)x;
    if (type == M_I64 || type == M_U64 || type == M_U32)
        return x >= 9223372036854775808.0 ? INT64_MAX : x < -9223372036854775808.0 ? INT64_MIN : (int64_t)x;
    return x >= 2147483647.0 ? INT32_MAX : x <= -2147483648.0 ? INT32_MIN : (int32_t)x;
}

static LumenVal machine_convert(LumenVal v, int from, int to) {
    if (is_int(v)) {
        int64_t n = lumen_to_int(v);
        if (to == M_F32) return lumen_from_double(from == M_U64 ? (float)(uint64_t)n : (float)n);
        if (to == M_F64) return lumen_from_double(from == M_U64 ? (double)(uint64_t)n : (double)n);
        if (to == M_BOOL) return lumen_bool(n != 0);
        return lumen_from_int(machine_cut(to, n));
    }
    if (lumen_is_bool(v)) {
        int b = v == lumen_true();
        if (to == M_F32 || to == M_F64) return lumen_from_double(b);
        return to == M_BOOL ? v : lumen_from_int(b);
    }
    if (!is_double(v)) return v;
    double x = lumen_to_double(v);
    if (to == M_F32) return lumen_from_double((float)x);
    if (to == M_F64) return v;
    if (to == M_BOOL) return lumen_bool(x != 0);
    return lumen_from_int(machine_cut(to, machine_whole(x, to)));
}

static LumenVal machine_ints(int op, int type, int64_t a, int64_t b) {
    int bits = type == M_BOOL ? 1 : 8 << (type & 3);
    int is_unsigned = type >= M_U8 && type <= M_U64;
    int fits = b >= 0 && b < bits;
    uint64_t ua = (uint64_t)a, ub = (uint64_t)b;
    int order = type == M_U64 ? (ua > ub) - (ua < ub) : (a > b) - (a < b);
    int64_t n = a;
    if ((op == M_DIV || op == M_FLOORDIV || op == M_MOD) && b == 0) lumen_die("division by zero");
    switch (op) {
    case M_ADD: n = (int64_t)(ua + ub); break;
    case M_SUB: n = (int64_t)(ua - ub); break;
    case M_MUL: n = (int64_t)(ua * ub); break;
    case M_DIV:
    case M_FLOORDIV:
        if (type == M_U64) n = (int64_t)(ua / ub);
        else if (b == -1) n = (int64_t)(0 - ua);
        else n = a / b - (op == M_FLOORDIV && a % b != 0 && (a ^ b) < 0);
        break;
    case M_MOD: n = type == M_U64 ? (int64_t)(ua % ub) : b == -1 ? 0 : a % b; break;
    case M_SHL: n = fits ? (int64_t)(ua << b) : 0; break;
    case M_SHR: n = is_unsigned ? (fits ? (int64_t)(ua >> b) : 0) : a >> (fits ? b : bits - 1); break;
    case M_LT: return lumen_bool(order < 0);
    case M_LE: return lumen_bool(order <= 0);
    case M_GT: return lumen_bool(order > 0);
    case M_GE: return lumen_bool(order >= 0);
    case M_MIN: n = order <= 0 ? a : b; break;
    case M_MAX: n = order >= 0 ? a : b; break;
    case M_NEG: n = (int64_t)(0 - ua); break;
    case M_ABS: n = a < 0 ? (int64_t)(0 - ua) : a; break;
    case M_NOT: n = ~a; break;
    }
    return lumen_from_int(machine_cut(type, n));
}

static LumenVal machine_floats(int op, int type, double a, double b) {
    double x = a;
    switch (op) {
    case M_ADD: x = a + b; break;
    case M_SUB: x = a - b; break;
    case M_MUL: x = a * b; break;
    case M_DIV: x = a / b; break;
    case M_FLOORDIV: x = floor(type == M_F32 ? (float)(a / b) : a / b); break;
    case M_MOD: x = fmod(a, b); break;
    case M_MIN: x = a == b ? a : fmin(a, b); break;
    case M_MAX: x = a == b ? a : fmax(a, b); break;
    case M_NEG: x = -a; break;
    }
    return lumen_from_double(type == M_F32 ? (float)x : x);
}

LumenVal lumen_types_machine(LumenVal op_code, LumenVal type_code, LumenVal a, LumenVal b) {
    int op = (int)lumen_to_int(op_code), type = (int)lumen_to_int(type_code);
    if (op == M_CONVERT) return machine_convert(a, type, (int)lumen_to_int(b));
    if (op == M_ADOPT) return machine_convert(a, is_int(a) ? M_I64 : lumen_is_bool(a) ? M_BOOL : M_F64, type);
    if (is_int(a) && is_int(b)) return machine_ints(op, type, lumen_to_int(a), lumen_to_int(b));
    if (is_double(a) && is_double(b)) return machine_floats(op, type, lumen_to_double(a), lumen_to_double(b));
    lumen_die("this `extern \"C\"` function mixes types that only the LLVM backend can compute, use `lumen build --backend llvm`");
    return a;
}
