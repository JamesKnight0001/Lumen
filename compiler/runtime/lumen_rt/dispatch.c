
/* Name-only lookup: the vector helper checks the per-candidate argument count
   itself because default padding makes it differ from the call's arg count. */
static int dyn_find_name(LumenVal recv, const LumenDynTable *t) {
    if (!lumen_is_ptr(recv)) return -1;
    LumenObj *o = unbox_ptr(recv);
    if (o->kind != OBJ_STRUCT) return -1;
    LumenStruct *s = (LumenStruct *)o;
    for (int i = 0; i < t->n; i++) {
        if (strcmp(s->name, t->names[i]) == 0) return i;
    }
    char b[256];
    snprintf(b, sizeof b, "no method '%s' on struct '%s'", lumen_source_name(t->method), lumen_source_name(s->name));
    lumen_die(b);
    return -1;
}

/* Call an unknown-arity function with argc LumenVal arguments. The limit
   matches the compiler's DYN_MAX_ARGS. */
static LumenVal dyn_call(void *fn, LumenVal recv, int argc, const LumenVal *argv) {
    switch (argc) {
        case 0: return ((LumenVal (*)(LumenVal))fn)(recv);
        case 1: return ((LumenVal (*)(LumenVal, LumenVal))fn)(recv, argv[0]);
        case 2: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal))fn)(recv, argv[0], argv[1]);
        case 3: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2]);
        case 4: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3]);
        case 5: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4]);
        case 6: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5]);
        case 7: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5], argv[6]);
        case 8: return ((LumenVal (*)(LumenVal, LumenVal, LumenVal, LumenVal, LumenVal,
                                     LumenVal, LumenVal, LumenVal, LumenVal))fn)(
            recv, argv[0], argv[1], argv[2], argv[3], argv[4], argv[5], argv[6], argv[7]);
        default:
            lumen_die("dynamic method: unsupported argument count");
    }
    return lumen_nil();
}

/* Vector form: handles arities above 3 and methods whose defaults the compiler
   padded at the call site. `user_args[i]` holds `arities[i]` values for
   candidate i; `bi_args` holds the call's original args for the builtin. */
LumenVal lumen_dynv(LumenVal recv, const LumenDynTable *t, void *fallback,
                    int bi_argc, const LumenVal *bi_args,
                    const LumenVal *const *user_args) {
    int i = dyn_find_name(recv, t);
    if (i >= 0) {
        int argc = t->user_argcs[i];
        if (argc < 0) {
            char b[256];
            snprintf(b, sizeof b, "method '%s' expects %d argument(s), got %d",
                     t->method, t->arities[i] + 1, bi_argc + 1);
            lumen_die(b);
        }
        return dyn_call((void *)t->fns[i], recv, argc, user_args[i]);
    }
    if (fallback) return dyn_call(fallback, recv, bi_argc, bi_args);
    lumen_die("no method on value");
    return lumen_nil();
}

/* The C types of a callback: its result, then its arguments. A number of bits,
   negative for a signed type, CB_BOOL, or 0 for a whole word. */
#define CB_BOOL 1
static signed char lumen_cb_widths[LUMEN_CB_POOL][9];

/* C may leave anything in the bits above a narrow value. */
static int64_t cb_narrow(int64_t word, int width) {
    switch (width) {
    case CB_BOOL: return (uint8_t)word != 0;
    case -8: return (int8_t)word;
    case 8: return (uint8_t)word;
    case -16: return (int16_t)word;
    case 16: return (uint16_t)word;
    case -32: return (int32_t)word;
    case 32: return (uint32_t)word;
    default: return word;
    }
}

static int64_t cb_dispatch(
    int idx,
    int64_t a0, int64_t a1, int64_t a2, int64_t a3,
    int64_t a4, int64_t a5, int64_t a6, int64_t a7
) {
    lumen_lock_acq(&lumen_cb_lock);
    if (idx < 0 || idx >= LUMEN_CB_POOL || !lumen_cb_used[idx]) {
        lumen_lock_rel(&lumen_cb_lock);
        return 0;
    }
    LumenVal f = lumen_cb_fns[idx];
    signed char widths[9];
    memcpy(widths, lumen_cb_widths[idx], sizeof widths);
    lumen_lock_rel(&lumen_cb_lock);

    LumenFunc *fn = as_func(f);
    int n = fn->arity;
    if (n > 8) n = 8;
    int64_t words[8] = {a0, a1, a2, a3, a4, a5, a6, a7};
    LumenVal av[8];
    for (int i = 0; i < n; i++) {
        int64_t word = cb_narrow(words[i], widths[i + 1]);
        av[i] = widths[i + 1] == CB_BOOL ? lumen_bool(word != 0) : lumen_from_int(word);
    }

    // Native toolkit frames sit below this call. Catch Lumen errors here so a
    // raise or runtime failure cannot longjmp through GTK, Win32, or C frames.
    // The first pending error is available through cffi.callback_error().
    LumenJmp *guard = lumen_try_push();
    if (lumen_setjmp(guard) != 0) {
        lumen_try_unwind_arena();
        if (!lumen_callback_err_pending) {
            snprintf(lumen_callback_err_buf, sizeof(lumen_callback_err_buf), "%s", lumen_err_buf);
            lumen_callback_err_pending = 1;
        }
        return 0;
    }
    uint32_t line = lumen_line();
    LumenVal r = call_closure(f, av, n);
    lumen_line_put(line); /* as in run1 */
    int64_t result = lumen_ffi_argint(r);
    lumen_try_pop();
    return widths[0] == CB_BOOL ? result != 0 : cb_narrow(result, widths[0]);
}

#define LUMEN_CB_THUNK(H, L) \
    static int64_t lumen_cb_thunk_##H##_##L( \
        int64_t a0, int64_t a1, int64_t a2, int64_t a3, \
        int64_t a4, int64_t a5, int64_t a6, int64_t a7 \
    ) { \
        return cb_dispatch((0x##H * 16 + 0x##L), a0, a1, a2, a3, a4, a5, a6, a7); \
    }

#define LUMEN_CB_ROW(H) \
    LUMEN_CB_THUNK(H, 0) LUMEN_CB_THUNK(H, 1) LUMEN_CB_THUNK(H, 2) LUMEN_CB_THUNK(H, 3) \
    LUMEN_CB_THUNK(H, 4) LUMEN_CB_THUNK(H, 5) LUMEN_CB_THUNK(H, 6) LUMEN_CB_THUNK(H, 7) \
    LUMEN_CB_THUNK(H, 8) LUMEN_CB_THUNK(H, 9) LUMEN_CB_THUNK(H, a) LUMEN_CB_THUNK(H, b) \
    LUMEN_CB_THUNK(H, c) LUMEN_CB_THUNK(H, d) LUMEN_CB_THUNK(H, e) LUMEN_CB_THUNK(H, f)

LUMEN_CB_ROW(0) LUMEN_CB_ROW(1) LUMEN_CB_ROW(2) LUMEN_CB_ROW(3)
LUMEN_CB_ROW(4) LUMEN_CB_ROW(5) LUMEN_CB_ROW(6) LUMEN_CB_ROW(7)
LUMEN_CB_ROW(8) LUMEN_CB_ROW(9) LUMEN_CB_ROW(a) LUMEN_CB_ROW(b)
LUMEN_CB_ROW(c) LUMEN_CB_ROW(d) LUMEN_CB_ROW(e) LUMEN_CB_ROW(f)
#undef LUMEN_CB_ROW
#undef LUMEN_CB_THUNK

#define LUMEN_CB_PTR_ROW(H) \
    (void *)lumen_cb_thunk_##H##_0, (void *)lumen_cb_thunk_##H##_1, (void *)lumen_cb_thunk_##H##_2, (void *)lumen_cb_thunk_##H##_3, \
    (void *)lumen_cb_thunk_##H##_4, (void *)lumen_cb_thunk_##H##_5, (void *)lumen_cb_thunk_##H##_6, (void *)lumen_cb_thunk_##H##_7, \
    (void *)lumen_cb_thunk_##H##_8, (void *)lumen_cb_thunk_##H##_9, (void *)lumen_cb_thunk_##H##_a, (void *)lumen_cb_thunk_##H##_b, \
    (void *)lumen_cb_thunk_##H##_c, (void *)lumen_cb_thunk_##H##_d, (void *)lumen_cb_thunk_##H##_e, (void *)lumen_cb_thunk_##H##_f,

static void *const lumen_cb_thunks[LUMEN_CB_POOL] = {
    LUMEN_CB_PTR_ROW(0) LUMEN_CB_PTR_ROW(1) LUMEN_CB_PTR_ROW(2) LUMEN_CB_PTR_ROW(3)
    LUMEN_CB_PTR_ROW(4) LUMEN_CB_PTR_ROW(5) LUMEN_CB_PTR_ROW(6) LUMEN_CB_PTR_ROW(7)
    LUMEN_CB_PTR_ROW(8) LUMEN_CB_PTR_ROW(9) LUMEN_CB_PTR_ROW(a) LUMEN_CB_PTR_ROW(b)
    LUMEN_CB_PTR_ROW(c) LUMEN_CB_PTR_ROW(d) LUMEN_CB_PTR_ROW(e) LUMEN_CB_PTR_ROW(f)
};
#undef LUMEN_CB_PTR_ROW

static LumenVal cb_register(LumenVal fn, const signed char *widths) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback: argument must be a function");
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity < 0 || func->arity > 8)
        lumen_die("callback: functions must accept at most 8 arguments");
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (!lumen_cb_used[i]) {
            lumen_cb_used[i] = 1;
            gc_publish(fn);
            lumen_cb_fns[i] = fn;
            memcpy(lumen_cb_widths[i], widths, sizeof lumen_cb_widths[i]);
            void *thunk = lumen_cb_thunks[i];
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_from_int((int64_t)(intptr_t)thunk);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    lumen_die("callback: too many live callbacks (max 256)");
    return lumen_nil();
}

LumenVal lumen_cb_register(LumenVal fn) {
    static const signed char whole_words[9];
    return cb_register(fn, whole_words);
}

/* Whether a signature may have this word, and the width of its type. The same
   words as `parse_kind` in compiler/src/ffi_callbacks.rs. */
static int lumen_cb_signature_word(const char *start, size_t length, int result, signed char *width) {
    while (length && (*start == ' ' || *start == '\t')) { start++; length--; }
    while (length && (start[length - 1] == ' ' || start[length - 1] == '\t')) length--;
    const signed char long_bits = sizeof(long) == 4 ? 32 : 0;
    const struct { const char *name; signed char width; } words[] = {
        {"ptr", 0}, {"bool", CB_BOOL}, {"i8", -8}, {"c_schar", -8}, {"u8", 8}, {"c_uchar", 8},
        {"i16", -16}, {"c_short", -16}, {"u16", 16}, {"c_ushort", 16}, {"i32", -32}, {"c_int", -32},
        {"u32", 32}, {"c_uint", 32}, {"i64", 0}, {"int", 0}, {"isize", 0}, {"ssize_t", 0},
        {"u64", 0}, {"usize", 0}, {"size_t", 0}, {"c_long", (signed char)-long_bits}, {"c_ulong", long_bits},
    };
    *width = 0;
    if (result && ((length == 4 && !memcmp(start, "void", 4)) || (length == 3 && !memcmp(start, "nil", 3)))) return 1;
    for (size_t i = 0; i < sizeof words / sizeof words[0]; i++) {
        if (strlen(words[i].name) == length && !memcmp(start, words[i].name, length)) {
            *width = words[i].width;
            return 1;
        }
    }
    return 0;
}

LumenVal lumen_cb_register_typed(LumenVal fn, LumenVal signature) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback: first argument must be a function");
    LumenStr *text = as_str(signature);
    const char *start = text->data;
    size_t length = text->len;
    while (length && (*start == ' ' || *start == '\t')) { start++; length--; }
    while (length && (start[length - 1] == ' ' || start[length - 1] == '\t')) length--;
    const char *open = memchr(start, '(', length);
    if (!open || !length || start[length - 1] != ')') lumen_die("callback: signature must be result(arg, ...)");
    signed char widths[9] = {0};
    if (!lumen_cb_signature_word(start, (size_t)(open - start), 1, &widths[0])) lumen_die("callback: unsupported return signature type (floating-point callbacks are unsupported)");
    const char *at = open + 1, *end = start + length - 1;
    int arity = 0;
    while (at < end && (*at == ' ' || *at == '\t')) at++;
    while (at < end) {
        const char *comma = memchr(at, ',', (size_t)(end - at));
        const char *part_end = comma ? comma : end;
        arity++;
        if (arity > 8) lumen_die("callback: functions may accept at most 8 arguments");
        if (!lumen_cb_signature_word(at, (size_t)(part_end - at), 0, &widths[arity])) lumen_die("callback: unsupported parameter signature type (floating-point callbacks are unsupported)");
        if (!comma) break;
        at = comma + 1;
        if (at == end) lumen_die("callback: empty parameter type");
    }
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity != arity) lumen_die("callback: signature arity differs from callable");
    return cb_register(fn, widths);
}

static double cb_dispatch_f64(
    int idx,
    double a0, double a1, double a2, double a3,
    double a4, double a5, double a6, double a7
) {
    lumen_lock_acq(&lumen_cb_lock);
    if (idx < 0 || idx >= LUMEN_CB_POOL || !lumen_cb_used[idx]) {
        lumen_lock_rel(&lumen_cb_lock);
        return 0.0;
    }
    LumenVal f = lumen_cb_fns[idx];
    lumen_lock_rel(&lumen_cb_lock);

    LumenFunc *fn = as_func(f);
    int n = fn->arity;
    if (n > 8) n = 8;
    LumenVal av[8] = {
        lumen_from_double(a0), lumen_from_double(a1),
        lumen_from_double(a2), lumen_from_double(a3),
        lumen_from_double(a4), lumen_from_double(a5),
        lumen_from_double(a6), lumen_from_double(a7),
    };
    // Keep Lumen errors inside the callback boundary for float callbacks too.
    // Otherwise a raise would longjmp through the native caller's C frames.
    LumenJmp *guard = lumen_try_push();
    if (lumen_setjmp(guard) != 0) {
        lumen_try_unwind_arena();
        if (!lumen_callback_err_pending) {
            snprintf(lumen_callback_err_buf, sizeof lumen_callback_err_buf, "%s", lumen_err_buf);
            lumen_callback_err_pending = 1;
        }
        return 0.0;
    }
    uint32_t line = lumen_line();
    LumenVal r = call_closure(f, av, n);
    lumen_line_put(line); /* as in run1 */
    double result = 0.0;
    if (is_double(r)) result = lumen_to_double(r);
    else if (is_int(r)) result = (double)lumen_to_int(r);
    lumen_try_pop();
    return result;
}

#define LUMEN_CB_F64_THUNK(H, L) \
    static double lumen_cb_f64_thunk_##H##_##L( \
        double a0, double a1, double a2, double a3, \
        double a4, double a5, double a6, double a7 \
    ) { \
        return cb_dispatch_f64((0x##H * 16 + 0x##L), a0, a1, a2, a3, a4, a5, a6, a7); \
    }

#define LUMEN_CB_F64_ROW(H) \
    LUMEN_CB_F64_THUNK(H, 0) LUMEN_CB_F64_THUNK(H, 1) LUMEN_CB_F64_THUNK(H, 2) LUMEN_CB_F64_THUNK(H, 3) \
    LUMEN_CB_F64_THUNK(H, 4) LUMEN_CB_F64_THUNK(H, 5) LUMEN_CB_F64_THUNK(H, 6) LUMEN_CB_F64_THUNK(H, 7) \
    LUMEN_CB_F64_THUNK(H, 8) LUMEN_CB_F64_THUNK(H, 9) LUMEN_CB_F64_THUNK(H, a) LUMEN_CB_F64_THUNK(H, b) \
    LUMEN_CB_F64_THUNK(H, c) LUMEN_CB_F64_THUNK(H, d) LUMEN_CB_F64_THUNK(H, e) LUMEN_CB_F64_THUNK(H, f)

LUMEN_CB_F64_ROW(0) LUMEN_CB_F64_ROW(1) LUMEN_CB_F64_ROW(2) LUMEN_CB_F64_ROW(3)
LUMEN_CB_F64_ROW(4) LUMEN_CB_F64_ROW(5) LUMEN_CB_F64_ROW(6) LUMEN_CB_F64_ROW(7)
LUMEN_CB_F64_ROW(8) LUMEN_CB_F64_ROW(9) LUMEN_CB_F64_ROW(a) LUMEN_CB_F64_ROW(b)
LUMEN_CB_F64_ROW(c) LUMEN_CB_F64_ROW(d) LUMEN_CB_F64_ROW(e) LUMEN_CB_F64_ROW(f)
#undef LUMEN_CB_F64_ROW
#undef LUMEN_CB_F64_THUNK

#define LUMEN_CB_F64_PTR_ROW(H) \
    (void *)lumen_cb_f64_thunk_##H##_0, (void *)lumen_cb_f64_thunk_##H##_1, (void *)lumen_cb_f64_thunk_##H##_2, (void *)lumen_cb_f64_thunk_##H##_3, \
    (void *)lumen_cb_f64_thunk_##H##_4, (void *)lumen_cb_f64_thunk_##H##_5, (void *)lumen_cb_f64_thunk_##H##_6, (void *)lumen_cb_f64_thunk_##H##_7, \
    (void *)lumen_cb_f64_thunk_##H##_8, (void *)lumen_cb_f64_thunk_##H##_9, (void *)lumen_cb_f64_thunk_##H##_a, (void *)lumen_cb_f64_thunk_##H##_b, \
    (void *)lumen_cb_f64_thunk_##H##_c, (void *)lumen_cb_f64_thunk_##H##_d, (void *)lumen_cb_f64_thunk_##H##_e, (void *)lumen_cb_f64_thunk_##H##_f,

static void *const lumen_cb_f64_thunks[LUMEN_CB_POOL] = {
    LUMEN_CB_F64_PTR_ROW(0) LUMEN_CB_F64_PTR_ROW(1) LUMEN_CB_F64_PTR_ROW(2) LUMEN_CB_F64_PTR_ROW(3)
    LUMEN_CB_F64_PTR_ROW(4) LUMEN_CB_F64_PTR_ROW(5) LUMEN_CB_F64_PTR_ROW(6) LUMEN_CB_F64_PTR_ROW(7)
    LUMEN_CB_F64_PTR_ROW(8) LUMEN_CB_F64_PTR_ROW(9) LUMEN_CB_F64_PTR_ROW(a) LUMEN_CB_F64_PTR_ROW(b)
    LUMEN_CB_F64_PTR_ROW(c) LUMEN_CB_F64_PTR_ROW(d) LUMEN_CB_F64_PTR_ROW(e) LUMEN_CB_F64_PTR_ROW(f)
};
#undef LUMEN_CB_F64_PTR_ROW

LumenVal lumen_cb_register_f64(LumenVal fn) {
    if (obj_kind(fn) != OBJ_FUNC) lumen_die("callback_f64: argument must be a function");
    LumenFunc *func = (LumenFunc *)unbox_ptr(fn);
    if (func->arity < 0 || func->arity > 8)
        lumen_die("callback_f64: functions must accept at most 8 arguments");
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (!lumen_cb_used[i]) {
            lumen_cb_used[i] = 1;
            gc_publish(fn);
            lumen_cb_fns[i] = fn;
            void *thunk = lumen_cb_f64_thunks[i];
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_from_int((int64_t)(intptr_t)thunk);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    lumen_die("callback_f64: too many live callbacks (max 256)");
    return lumen_nil();
}

LumenVal lumen_cffi_callback_free(LumenVal ptr_val) {
    int64_t iv = lumen_require_int(ptr_val, "cffi.callback_free: pointer must be an int");
    void *target = (void *)(uintptr_t)iv;
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (lumen_cb_used[i] &&
            (lumen_cb_thunks[i] == target || lumen_cb_f64_thunks[i] == target)) {
            lumen_cb_used[i] = 0;
            lumen_cb_fns[i] = lumen_nil();
            lumen_lock_rel(&lumen_cb_lock);
            return lumen_bool(1);
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    return lumen_bool(0);
}

LumenVal lumen_cffi_callback_stats(LumenVal ptr_val) {
    int64_t iv = lumen_require_int(ptr_val, "callback_stats: pointer must be an int");
    void *target = (void *)(uintptr_t)iv;
    int found = 0, active = 0;
    lumen_lock_acq(&lumen_cb_lock);
    for (int i = 0; i < LUMEN_CB_POOL; i++) {
        if (lumen_cb_thunks[i] == target || lumen_cb_f64_thunks[i] == target) {
            found = 1; active = lumen_cb_used[i]; break;
        }
    }
    lumen_lock_rel(&lumen_cb_lock);
    if (!found) lumen_die("callback_stats: unknown callback pointer");
    LumenVal result = lumen_map_new();
    lumen_map_set(result, lumen_str_new("active"), lumen_bool(active));
    lumen_map_set(result, lumen_str_new("in_flight"), lumen_from_int(0));
    lumen_map_set(result, lumen_str_new("rejected_calls"), lumen_from_int(0));
    lumen_map_set(result, lumen_str_new("rejection_reason"), lumen_nil());
    return result;
}

LumenVal lumen_cbuf_new_copy(const void *src, int64_t len) {
    if (len < 0) len = 0;
    LumenCBuf *b = xalloc(sizeof(LumenCBuf));
    gc_register(b);
    b->kind = OBJ_CBUF;
    b->rc = 1;
    b->len = (size_t)len;
    b->data = xalloc((size_t)len ? (size_t)len : 1);
    if (src && len > 0) memcpy(b->data, src, (size_t)len);
    else if (len > 0) memset(b->data, 0, (size_t)len);
    return box_ptr(b);
}

void lumen_export_struct_copy(LumenVal v, void *dst, int64_t len) {
    if (!dst || len <= 0) return;
    if (lumen_is_ptr(v) && obj_kind(v) == OBJ_CBUF) {
        LumenCBuf *b = (LumenCBuf *)unbox_ptr(v);
        size_t n = b->len < (size_t)len ? b->len : (size_t)len;
        if (n < (size_t)len) memset(dst, 0, (size_t)len);
        if (n > 0) memcpy(dst, b->data, n);
        return;
    }
    int64_t addr = lumen_ffi_argint(v);
    if (addr) memcpy(dst, (const void *)(intptr_t)addr, (size_t)len);
    else memset(dst, 0, (size_t)len);
}

/* A Lumen struct value passed where C takes a repr(C) struct by value: write
   each field at its C offset. desc[0].name is the struct's name and
   desc[0].offset its field count; desc[1..] are the fields, with kinds from
   cabi::pack_kind. desc is NULL when a field has no plain Lumen value (nested
   struct, array, bitfield). A cbuf or pointer is copied as before. */
typedef struct { const char *name; int64_t offset; int64_t kind; } LumenCFieldDesc;
void lumen_ffi_struct_arg(LumenVal v, void *dst, int64_t len, const LumenCFieldDesc *desc) {
    if (!dst || len <= 0 || !lumen_is_ptr(v) || obj_kind(v) != OBJ_STRUCT) {
        lumen_export_struct_copy(v, dst, len);
        return;
    }
    LumenStruct *s = (LumenStruct *)unbox_ptr(v);
    char msg[256];
    if (!desc) lumen_die("FFI: this repr(C) struct has nested, array or bitfield fields; pass it as a cffi.cbuf or pointer");
    if (s->name && desc[0].name && strcmp(s->name, desc[0].name) != 0) {
        snprintf(msg, sizeof msg, "FFI: expected struct '%s', got '%s'", lumen_source_name(desc[0].name), lumen_source_name(s->name));
        lumen_die(msg);
    }
    memset(dst, 0, (size_t)len);
    for (int64_t i = 1; i <= desc[0].offset; i++) {
        const LumenCFieldDesc *d = &desc[i];
        LumenVal fv = 0;
        size_t j = 0;
        for (; j < s->nfields; j++) {
            if (s->field_names[j] && strcmp(s->field_names[j], d->name) == 0) { fv = s->field_vals[j]; break; }
        }
        if (j == s->nfields) {
            snprintf(msg, sizeof msg, "FFI: struct '%s' has no field '%s'", lumen_source_name(desc[0].name), d->name);
            lumen_die(msg);
        }
        uint8_t *p = (uint8_t *)dst + d->offset;
        switch (d->kind) {
        case 1: case 2: { uint8_t x = (uint8_t)lumen_ffi_argint(fv); memcpy(p, &x, 1); break; }
        case 3: case 4: { uint16_t x = (uint16_t)lumen_ffi_argint(fv); memcpy(p, &x, 2); break; }
        case 5: case 6: { uint32_t x = (uint32_t)lumen_ffi_argint(fv); memcpy(p, &x, 4); break; }
        case 9: { uint32_t x = (uint32_t)lumen_ffi_argf32(fv); memcpy(p, &x, 4); break; }
        case 10: { int64_t x = lumen_ffi_argdouble(fv); memcpy(p, &x, 8); break; }
        case 11: { uint8_t x = lumen_ffi_argint(fv) != 0; memcpy(p, &x, 1); break; }
        default: { int64_t x = lumen_ffi_argint(fv); memcpy(p, &x, sizeof(void *)); break; }
        }
    }
}

/* The receiver of a `@nogc` method, which wants an address. The fields of a
   struct value go to memory, twice, and `lumen_receiver_out` puts back those
   that the method changed, also when it ends with an error. The compiler makes
   `LUMEN_RECEIVER_HEAD` bytes and two copies of the struct on the stack. */
typedef struct LumenReceiver {
    struct LumenReceiver *outer;
    const LumenCFieldDesc *desc;
    LumenVal value;
    int64_t len;
    int64_t try_depth;
    int64_t unused;
} LumenReceiver;
_Static_assert(sizeof(LumenReceiver) == 48, "RECEIVER_HEAD of llvm_nogc/functions.rs");
static LUMEN_TLS LumenReceiver *lumen_receivers;

LumenVal lumen_receiver_in(LumenVal v, LumenReceiver *r, int64_t len, const LumenCFieldDesc *desc) {
    r->value = lumen_nil();
    if (!lumen_is_ptr(v) || obj_kind(v) != OBJ_STRUCT) return v;
    if (!desc) lumen_die("a `@nogc` method cannot take this struct from ordinary code: it has nested, array or bitfield fields; call it from a `@nogc` function");
    uint8_t *place = (uint8_t *)(r + 1);
    lumen_ffi_struct_arg(v, place, len, desc);
    memcpy(place + len, place, (size_t)len);
    *r = (LumenReceiver){lumen_receivers, desc, v, len, lumen_try_depth, 0};
    lumen_receivers = r;
    return lumen_from_int((int64_t)(intptr_t)place);
}

void lumen_receiver_out(LumenReceiver *r) {
    if (!lumen_is_ptr(r->value)) return;
    lumen_receivers = r->outer;
    /* The size and the element kind that `lumen_list_from_cbytes` takes. */
    static const struct { uint8_t size, kind; } forms[] = {
        {0, 0}, {1, 0}, {1, 1}, {2, 0}, {2, 1}, {4, 0}, {4, 1}, {8, 0}, {8, 1}, {4, 2}, {8, 2}, {1, 3}, {sizeof(void *), 1},
    };
    const uint8_t *place = (const uint8_t *)(r + 1);
    for (int64_t i = 1; i <= r->desc[0].offset; i++) {
        const LumenCFieldDesc *d = &r->desc[i];
        int64_t size = forms[d->kind].size;
        if (memcmp(place + d->offset, place + r->len + d->offset, (size_t)size) == 0) continue;
        LumenVal all = lumen_list_from_cbytes(place + d->offset, 1, size, forms[d->kind].kind);
        lumen_struct_set(r->value, d->name, lumen_list_get(all, 0));
    }
}

/* An error leaves the `@nogc` methods that began inside that many `try` blocks. */
static void lumen_receivers_unwind_to(int64_t depth) {
    while (lumen_receivers && lumen_receivers->try_depth >= depth) lumen_receiver_out(lumen_receivers);
}

LumenVal lumen_list_from_cbytes(const void *src, int64_t count, int64_t elem_size, int64_t elem_kind) {
    if (count < 0) count = 0;
    LumenVal out = lumen_list_new(count);
    if (!src || count == 0 || elem_size <= 0) return out;
    const uint8_t *p = (const uint8_t *)src;
    for (int64_t i = 0; i < count; i++) {
        const uint8_t *el = p + (size_t)i * (size_t)elem_size;
        LumenVal item = lumen_nil();
        if (elem_kind == 2) {
            double d = 0.0;
            if (elem_size == 8) { memcpy(&d, el, 8); }
            else if (elem_size == 4) { float f; memcpy(&f, el, 4); d = (double)f; }
            else if (elem_size == 2) { uint16_t u; memcpy(&u, el, 2); d = (double)lumen_raw_f16_to_f32(u); }
            item = lumen_from_double(d);
        } else if (elem_kind == 5) {
            uint16_t u; memcpy(&u, el, 2);
            item = lumen_from_double((double)lumen_raw_bf16_to_f32(u));
        } else if (elem_kind == 3) {
            item = lumen_bool(*el != 0);
        } else if (elem_kind == 0) {
            int64_t iv = 0;
            if (elem_size == 1) { int8_t v; memcpy(&v, el, 1); iv = v; }
            else if (elem_size == 2) { int16_t v; memcpy(&v, el, 2); iv = v; }
            else if (elem_size == 4) { int32_t v; memcpy(&v, el, 4); iv = v; }
            else { memcpy(&iv, el, 8); }
            item = lumen_from_int(iv);
        } else {
            uint64_t uv = 0;
            if (elem_size == 1) { uint8_t v; memcpy(&v, el, 1); uv = v; }
            else if (elem_size == 2) { uint16_t v; memcpy(&v, el, 2); uv = v; }
            else if (elem_size == 4) { uint32_t v; memcpy(&v, el, 4); uv = v; }
            else { memcpy(&uv, el, 8); }
            item = lumen_from_int((int64_t)uv);
        }
        lumen_list_push(out, item);
    }
    return out;
}

static LumenVal lumen_cfn_call(LumenVal fn_v, LumenVal fm_v, LumenVal rk_v, int n, LumenVal *av) {
    void *fnptr = (void *)(intptr_t)lumen_to_int(fn_v);
    int64_t fmask = lumen_to_int(fm_v);
    int64_t rkind = lumen_to_int(rk_v);
    if (!fnptr) lumen_die("null C function pointer call");
    int64_t words[8] = {0};
    for (int i = 0; i < n && i < 8; i++) {
        if ((fmask >> i) & 1) {
            words[i] = ((fmask >> (i + 16)) & 1) ? lumen_ffi_argf32(av[i]) : lumen_ffi_argdouble(av[i]);
        } else {
            words[i] = lumen_ffi_argint(av[i]);
        }
    }
    int64_t out_xmm = 0;
#if !defined(_WIN32) && (defined(__x86_64__) || defined(__aarch64__)) && (defined(__GNUC__) || defined(__clang__))
    int64_t rax = lumen_raw_ffi_call_masked(fnptr, (int64_t)n, words, fmask, &out_xmm);
#else
    int64_t rax = lumen_raw_ffi_call(fnptr, (int64_t)n, words, &out_xmm);
#endif
    if (rkind == 3) return lumen_nil();
    if (rkind == 1) {
        double d; memcpy(&d, &out_xmm, 8);
        return lumen_from_double(d);
    }
    if (rkind == 2) {
        uint32_t u = (uint32_t)(uint64_t)out_xmm;
        float f; memcpy(&f, &u, 4);
        return lumen_from_double((double)f);
    }
    return lumen_from_int(rax);
}

static LumenVal lumen_cfn_d0(LumenVal fn, LumenVal fm, LumenVal rk) {
    return lumen_cfn_call(fn, fm, rk, 0, NULL);
}
static LumenVal lumen_cfn_d1(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0) {
    LumenVal av[1] = {a0};
    return lumen_cfn_call(fn, fm, rk, 1, av);
}
static LumenVal lumen_cfn_d2(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1) {
    LumenVal av[2] = {a0, a1};
    return lumen_cfn_call(fn, fm, rk, 2, av);
}
static LumenVal lumen_cfn_d3(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2) {
    LumenVal av[3] = {a0, a1, a2};
    return lumen_cfn_call(fn, fm, rk, 3, av);
}
static LumenVal lumen_cfn_d4(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3) {
    LumenVal av[4] = {a0, a1, a2, a3};
    return lumen_cfn_call(fn, fm, rk, 4, av);
}
static LumenVal lumen_cfn_d5(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4) {
    LumenVal av[5] = {a0, a1, a2, a3, a4};
    return lumen_cfn_call(fn, fm, rk, 5, av);
}
static LumenVal lumen_cfn_d6(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5) {
    LumenVal av[6] = {a0, a1, a2, a3, a4, a5};
    return lumen_cfn_call(fn, fm, rk, 6, av);
}
static LumenVal lumen_cfn_d7(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5, LumenVal a6) {
    LumenVal av[7] = {a0, a1, a2, a3, a4, a5, a6};
    return lumen_cfn_call(fn, fm, rk, 7, av);
}
static LumenVal lumen_cfn_d8(LumenVal fn, LumenVal fm, LumenVal rk, LumenVal a0, LumenVal a1, LumenVal a2, LumenVal a3, LumenVal a4, LumenVal a5, LumenVal a6, LumenVal a7) {
    LumenVal av[8] = {a0, a1, a2, a3, a4, a5, a6, a7};
    return lumen_cfn_call(fn, fm, rk, 8, av);
}

LumenVal lumen_export_cb_wrap(void *c_fnptr, int64_t arity, int64_t float_mask, int64_t ret_kind) {
    if (!c_fnptr) return lumen_nil();
    static void *const disp[9] = {
        (void *)lumen_cfn_d0, (void *)lumen_cfn_d1, (void *)lumen_cfn_d2,
        (void *)lumen_cfn_d3, (void *)lumen_cfn_d4, (void *)lumen_cfn_d5,
        (void *)lumen_cfn_d6, (void *)lumen_cfn_d7, (void *)lumen_cfn_d8,
    };
    if (arity < 0 || arity > 8) lumen_die("export callback arity must be 0..=8");
    LumenVal clo = lumen_closure_new(disp[arity], arity, 3, "<fn>");
    lumen_closure_set_cap(clo, 0, lumen_from_int((int64_t)(intptr_t)c_fnptr));
    lumen_closure_set_cap(clo, 1, lumen_from_int(float_mask));
    lumen_closure_set_cap(clo, 2, lumen_from_int(ret_kind));
    return clo;
}

LumenVal lumen_cffi_callback_error(void) {
    if (!lumen_callback_err_pending) return lumen_nil();
    LumenVal message = lumen_str_new(lumen_callback_err_buf);
    lumen_callback_err_buf[0] = '\0';
    lumen_callback_err_pending = 0;
    return message;
}

LumenVal lumen_cffi_callback_error_clear(void) {
    lumen_callback_err_buf[0] = '\0';
    lumen_callback_err_pending = 0;
    return lumen_nil();
}

LumenVal lumen_is_digit(LumenVal v) {
    if (!is_str(v)) die_needs("is_digit", "a string", v);
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool(c >= '0' && c <= '9');
}
LumenVal lumen_is_alpha(LumenVal v) {
    if (!is_str(v)) die_needs("is_alpha", "a string", v);
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'));
}
LumenVal lumen_is_space(LumenVal v) {
    if (!is_str(v)) die_needs("is_space", "a string", v);
    LumenStr *s = as_str(v);
    int c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_bool(c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v');
}

LumenVal lumen_input(LumenVal prompt) {
    if (lumen_is_ptr(prompt) && obj_kind(prompt) == OBJ_STR) {
        fputs(((LumenStr *)unbox_ptr(prompt))->data, stdout);
        output_flush(stdout);
    }
    size_t cap = 128, len = 0;
    char *buf = xalloc(cap);
    int ch;
    lumen_stdin_wait();
    while ((ch = fgetc(stdin)) != EOF && ch != '\n') {
        if (ch == '\r') continue;
        if (len + 1 >= cap) {
            cap = lumen_size_capacity(cap, lumen_size_add(len, 2, "input too large"));
            buf = xrealloc(buf, cap);
        }
        buf[len++] = (char)ch;
    }
    if (ch == EOF && len == 0) {
        xfree(buf);
        return lumen_nil();
    }
    buf[len] = 0;
    LumenVal r = lumen_str_new(buf);
    xfree(buf);
    return r;
}
