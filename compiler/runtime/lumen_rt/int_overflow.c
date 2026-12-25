/* Arithmetic on `int`: errors for results that do not fit in 64 bits, and the
   functions that wrap around. */

void lumen_int_overflow(int op, int line) {
    static const struct { const char *what, *wrap; } names[] = {
        [INT_ADD] = {"`+`", ", or math.wrapping_add to wrap around"},
        [INT_SUB] = {"`-`", ", or math.wrapping_sub to wrap around"},
        [INT_MUL] = {"`*`", ", or math.wrapping_mul to wrap around"},
        [INT_POW] = {"`**`", ""},
        [INT_FLOORDIV] = {"`//`", ""},
        [INT_DIV] = {"`/`", ""},
        [INT_NEG] = {"`-`", ""},
        [INT_ABS] = {"abs()", ""},
        [INT_SUM] = {"sum()", ""},
        [INT_LCM] = {"math.lcm()", ""},
    };
    char msg[160];
    if (line) lumen_set_line(line);
    snprintf(msg, sizeof msg,
             "integer overflow: the result of %s does not fit in 64 bits; use floats or bigint%s",
             names[op].what, names[op].wrap);
    lumen_die(msg);
    __builtin_unreachable();
}

/* The operators in programs that are built without the optimizer. */
int64_t lumen_checked_sadd(int64_t a, int64_t b, int32_t op, int32_t line) {
    int64_t r;
    if (__builtin_add_overflow(a, b, &r)) lumen_int_overflow(op, line);
    return r;
}

int64_t lumen_checked_ssub(int64_t a, int64_t b, int32_t op, int32_t line) {
    int64_t r;
    if (__builtin_sub_overflow(a, b, &r)) lumen_int_overflow(op, line);
    return r;
}

int64_t lumen_checked_smul(int64_t a, int64_t b, int32_t op, int32_t line) {
    int64_t r;
    if (__builtin_mul_overflow(a, b, &r)) lumen_int_overflow(op, line);
    return r;
}

static int64_t wrapping_arg(LumenVal v, const char *name) {
    if (!is_int(v)) {
        char msg[64];
        snprintf(msg, sizeof msg, "%s takes two ints", name);
        lumen_die(msg);
    }
    return lumen_to_int(v);
}

LumenVal lumen_math_wrapping_add(LumenVal a, LumenVal b) {
    uint64_t x = (uint64_t)wrapping_arg(a, "math.wrapping_add"), y = (uint64_t)wrapping_arg(b, "math.wrapping_add");
    return lumen_from_int((int64_t)(x + y));
}

LumenVal lumen_math_wrapping_sub(LumenVal a, LumenVal b) {
    uint64_t x = (uint64_t)wrapping_arg(a, "math.wrapping_sub"), y = (uint64_t)wrapping_arg(b, "math.wrapping_sub");
    return lumen_from_int((int64_t)(x - y));
}

LumenVal lumen_math_wrapping_mul(LumenVal a, LumenVal b) {
    uint64_t x = (uint64_t)wrapping_arg(a, "math.wrapping_mul"), y = (uint64_t)wrapping_arg(b, "math.wrapping_mul");
    return lumen_from_int((int64_t)(x * y));
}

/* An integer division by zero in a `@nogc` function. */
void lumen_divided_by_zero(int32_t line) {
    lumen_line_put((uint32_t)line);
    lumen_die("division by zero");
}
