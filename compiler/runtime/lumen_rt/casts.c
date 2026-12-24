// `v as T` for a value whose type is known only at run time. The rules and the
// messages are those of compiler/src/casts.rs, which `lumen run` uses. `what`
// is the message up to the type of the value.

static void cast_refuse(const char *what, LumenVal v, const char *more) {
    char msg[512];
    snprintf(msg, sizeof msg, "%s, got %s%s", what, lumen_kind_name(v), more);
    lumen_die(msg);
}

static int cast_is(LumenVal v, int kind) {
    return !is_int(v) && lumen_is_ptr(v) && ((LumenObj *)unbox_ptr(v))->kind == kind;
}

static int64_t cast_word(LumenVal v, const char *what) {
    if (is_double(v)) {
        double d = lumen_to_double(v);
        if (!(d >= -9223372036854775808.0 && d < 9223372036854775808.0))
            cast_refuse(what, v, " that does not fit 64 bits");
        return (int64_t)d;
    }
    if (lumen_is_bool(v)) return (int64_t)(v & 1);
    if (lumen_is_nil(v)) return 0;
    if (!cast_is(v, OBJ_CBUF)) cast_refuse(what, v, "");
    return (int64_t)(intptr_t)((LumenCBuf *)unbox_ptr(v))->data;
}

// The caller cuts the result to the width of the type.
int64_t lumen_cast_int(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    if (cast_is(v, OBJ_STR)) cast_refuse(what, v, "; use int(s) to read a number");
    return cast_word(v, what);
}

int64_t lumen_cast_address(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    if (cast_is(v, OBJ_STR)) return (int64_t)(intptr_t)((LumenStr *)unbox_ptr(v))->data;
    return cast_word(v, what);
}

double lumen_cast_f64(LumenVal v, const char *what) {
    if (is_double(v)) return lumen_to_double(v);
    if (is_int(v)) return (double)lumen_to_int(v);
    if (lumen_is_bool(v)) return (double)(v & 1);
    if (!lumen_is_nil(v)) cast_refuse(what, v, cast_is(v, OBJ_STR) ? "; use float(s) to read a number" : "");
    return 0.0;
}

double lumen_cast_f16(LumenVal v, const char *what) {
    return lumen_raw_f16_to_f32(lumen_raw_f32_to_f16((float)lumen_cast_f64(v, what)));
}

double lumen_cast_bf16(LumenVal v, const char *what) {
    return lumen_raw_bf16_to_f32(lumen_raw_f32_to_bf16((float)lumen_cast_f64(v, what)));
}

int32_t lumen_cast_bool(LumenVal v, const char *what) {
    if (lumen_is_bool(v)) return (int32_t)(v & 1);
    if (!lumen_is_nil(v)) cast_refuse(what, v, is_int(v) || is_double(v) ? "; compare it, as in x != 0" : "");
    return 0;
}
