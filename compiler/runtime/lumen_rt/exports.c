
// Error text for fallible exports. Cleared on a successful guarded call; set by
// the wrapper's catch path. The pointer stays valid until the next export call.
static LUMEN_TLS char lumen_last_error_buf[512];
const char *lumen_last_error(void) { return lumen_last_error_buf; }
void lumen_clear_last_error(void) { lumen_last_error_buf[0] = '\0'; }
void lumen_store_last_error(LumenVal v) {
    if (!lumen_is_ptr(v)) { lumen_last_error_buf[0] = '\0'; return; }
    LumenObj *o = unbox_ptr(v);
    if (o->kind != OBJ_STR) { lumen_last_error_buf[0] = '\0'; return; }
    LumenStr *s = (LumenStr *)o;
    size_t n = s->len < sizeof(lumen_last_error_buf) - 1 ? s->len : sizeof(lumen_last_error_buf) - 1;
    memcpy(lumen_last_error_buf, s->data, n);
    lumen_last_error_buf[n] = '\0';
}

#include <math.h>
LumenVal lumen_math_sqrt(LumenVal v){ return lumen_from_double(sqrt(rt_number(v, "math.sqrt"))); }
LumenVal lumen_math_sin(LumenVal v){ return lumen_from_double(sin(rt_number(v, "math.sin"))); }
LumenVal lumen_math_cos(LumenVal v){ return lumen_from_double(cos(rt_number(v, "math.cos"))); }
LumenVal lumen_math_tan(LumenVal v){ return lumen_from_double(tan(rt_number(v, "math.tan"))); }
LumenVal lumen_math_abs(LumenVal v){ return lumen_from_double(fabs(rt_number(v, "math.abs"))); }
LumenVal lumen_math_floor(LumenVal v){ return lumen_from_double(floor(rt_number(v, "math.floor"))); }
LumenVal lumen_math_ceil(LumenVal v){ return lumen_from_double(ceil(rt_number(v, "math.ceil"))); }
LumenVal lumen_math_pow(LumenVal a, LumenVal b){ return lumen_from_double(pow(rt_number(a, "math.pow"), rt_number(b, "math.pow"))); }
LumenVal lumen_math_log(LumenVal v){ return lumen_from_double(log(rt_number(v, "math.log"))); }
LumenVal lumen_math_log10(LumenVal v){ return lumen_from_double(log10(rt_number(v, "math.log10"))); }
LumenVal lumen_math_exp(LumenVal v){ return lumen_from_double(exp(rt_number(v, "math.exp"))); }

LumenVal lumen_math_log2(LumenVal v){ return lumen_from_double(log2(rt_number(v, "math.log2"))); }

/* The nearest double to the cube root. C libraries differ in the last digit:
   glibc gives 3.0000000000000004 for 27. One Newton step with the exact error
   of r * r * r corrects it. The same as `builtins::cube_root` in the compiler. */
double lumen_cbrt(double x) {
    /* The cube of a tiny root has too few digits left to compare with. */
    if (x != 0 && fabs(x) < 0x1p-900) return lumen_cbrt(x * 0x1p+600) * 0x1p-200;
    double r = cbrt(x);
    double square = r * r, cube = square * r;
    double error = (cube - x) + (fma(square, r, -cube) + fma(r, r, -square) * r);
    double better = r - error / (3 * square);
    return x != 0 && isfinite(better) ? better : r;
}
LumenVal lumen_math_cbrt(LumenVal v){ return lumen_from_double(lumen_cbrt(rt_number(v, "math.cbrt"))); }
LumenVal lumen_math_asin(LumenVal v){ return lumen_from_double(asin(rt_number(v, "math.asin"))); }
LumenVal lumen_math_acos(LumenVal v){ return lumen_from_double(acos(rt_number(v, "math.acos"))); }
LumenVal lumen_math_atan(LumenVal v){ return lumen_from_double(atan(rt_number(v, "math.atan"))); }
LumenVal lumen_math_atan2(LumenVal a, LumenVal b){ return lumen_from_double(atan2(rt_number(a, "math.atan2"), rt_number(b, "math.atan2"))); }
LumenVal lumen_math_sinh(LumenVal v){ return lumen_from_double(sinh(rt_number(v, "math.sinh"))); }
LumenVal lumen_math_cosh(LumenVal v){ return lumen_from_double(cosh(rt_number(v, "math.cosh"))); }
LumenVal lumen_math_tanh(LumenVal v){ return lumen_from_double(tanh(rt_number(v, "math.tanh"))); }
LumenVal lumen_math_hypot(LumenVal a, LumenVal b){ return lumen_from_double(hypot(rt_number(a, "math.hypot"), rt_number(b, "math.hypot"))); }
LumenVal lumen_math_round(LumenVal v){ return lumen_from_double(round(rt_number(v, "math.round"))); }
LumenVal lumen_math_trunc(LumenVal v){ return lumen_from_double(trunc(rt_number(v, "math.trunc"))); }
LumenVal lumen_math_min(LumenVal a, LumenVal b){ double x=rt_number(a, "math.min"), y=rt_number(b, "math.min"); return lumen_from_double(x<y?x:y); }
LumenVal lumen_math_max(LumenVal a, LumenVal b){ double x=rt_number(a, "math.max"), y=rt_number(b, "math.max"); return lumen_from_double(x>y?x:y); }
LumenVal lumen_math_sign(LumenVal v){ double x=rt_number(v, "math.sign"); return lumen_from_double(x>0?1.0:(x<0?-1.0:0.0)); }
LumenVal lumen_math_deg(LumenVal v){ return lumen_from_double(rt_number(v, "math.deg") * (180.0/3.14159265358979311600)); }
LumenVal lumen_math_rad(LumenVal v){ return lumen_from_double(rt_number(v, "math.rad") * (3.14159265358979311600/180.0)); }
LumenVal lumen_math_isnan(LumenVal v){ double x=rt_number(v, "math.isnan"); return lumen_bool(x != x); }
LumenVal lumen_math_isinf(LumenVal v){ double x=rt_number(v, "math.isinf"); return lumen_bool(x > 1.7976931348623157e308 || x < -1.7976931348623157e308); }

LumenVal lumen_math_pi(void){ return lumen_from_double(3.14159265358979311600); }
LumenVal lumen_math_e(void){ return lumen_from_double(2.71828182845904509080); }
LumenVal lumen_math_tau(void){ return lumen_from_double(6.28318530717958623200); }
LumenVal lumen_math_inf(void){ return lumen_from_double(1.0/0.0); }
LumenVal lumen_math_nan(void){ return lumen_from_double((double)NAN); }

static int64_t lumen_num_to_i64(LumenVal v, const char *what) {
    if (is_int(v)) return lumen_to_int(v);
    return lumen_double_to_i64(as_num(v), what);
}

LumenVal lumen_math_gcd(LumenVal a, LumenVal b){
    rt_number(a, "math.gcd");
    rt_number(b, "math.gcd");
    int64_t x = lumen_num_to_i64(a, "gcd number out of range");
    int64_t y = lumen_num_to_i64(b, "gcd number out of range");
    uint64_t ux = x < 0 ? UINT64_C(0) - (uint64_t)x : (uint64_t)x;
    uint64_t uy = y < 0 ? UINT64_C(0) - (uint64_t)y : (uint64_t)y;
    while (uy) { uint64_t t = ux % uy; ux = uy; uy = t; }
    return lumen_from_int((int64_t)ux);
}

LumenVal lumen_math_lcm(LumenVal a, LumenVal b){
    rt_number(a, "math.lcm");
    rt_number(b, "math.lcm");
    int64_t x = lumen_num_to_i64(a, "lcm number out of range");
    int64_t y = lumen_num_to_i64(b, "lcm number out of range");
    if (x == 0 || y == 0) return lumen_from_int(0);
    uint64_t ux = x < 0 ? UINT64_C(0) - (uint64_t)x : (uint64_t)x;
    uint64_t uy = y < 0 ? UINT64_C(0) - (uint64_t)y : (uint64_t)y;
    uint64_t g = ux, h = uy; while (h) { uint64_t t = g % h; g = h; h = t; }
    uint64_t r;
    if (__builtin_mul_overflow(ux / g, uy, &r) || r > INT64_MAX) lumen_int_overflow(INT_LCM, 0);
    return lumen_from_int((int64_t)r);
}

LumenVal lumen_math_factorial(LumenVal n){
    int64_t k;
    if (is_int(n)) k = lumen_to_int(n);
    else {
        double x = rt_number(n, "math.factorial");
        if (!isfinite(x) || x != floor(x)) lumen_die("math.factorial needs a whole number");
        k = x < -9e18 ? -1 : x > 9e18 ? INT64_MAX : (int64_t)x;
    }
    if (k < 0) return lumen_from_int(0);
    if (k > 20) {
        char msg[120];
        snprintf(msg, sizeof msg, "math.factorial: %" PRId64 "! does not fit in an int; multiply with bigint.mul for larger results", k);
        lumen_die(msg);
    }
    int64_t r = 1; for (int64_t i = 2; i <= k; i++) r *= i;
    return lumen_from_int(r);
}

LumenVal lumen_math_fmod(LumenVal a, LumenVal b){ return lumen_from_double(fmod(rt_number(a, "math.fmod"), rt_number(b, "math.fmod"))); }
LumenVal lumen_math_copysign(LumenVal a, LumenVal b){ return lumen_from_double(copysign(rt_number(a, "math.copysign"), rt_number(b, "math.copysign"))); }
LumenVal lumen_math_log1p(LumenVal v){ return lumen_from_double(log1p(rt_number(v, "math.log1p"))); }
LumenVal lumen_math_expm1(LumenVal v){ return lumen_from_double(expm1(rt_number(v, "math.expm1"))); }
LumenVal lumen_math_isfinite(LumenVal v){ double x=rt_number(v, "math.isfinite"); return lumen_bool(x==x && x<1.7976931348623157e308 && x>-1.7976931348623157e308); }

const char *lumen_cstr(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return ((LumenStr*)o)->data;
    }
    return "";
}

static LumenCBuf *as_cbuf(LumenVal v, const char *who) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_CBUF) return (LumenCBuf *)o;
    }
    char m[64];
    snprintf(m, sizeof(m), "%s: expected a cbuf", who);
    lumen_die(m);
}

LumenVal lumen_cbuf(LumenVal size_v) {
    int64_t n = lumen_ffi_argint(size_v);
    if (n < 0) lumen_die("cbuf: size must be >= 0");
    LumenCBuf *b = xalloc(sizeof(LumenCBuf));
    gc_register(b);
    b->kind = OBJ_CBUF;
    b->rc = 1;
    b->len = (size_t)n;
    b->data = xalloc((size_t)n ? (size_t)n : 1);
    memset(b->data, 0, (size_t)n);
    return box_ptr(b);
}

LumenVal lumen_cbuf_addr(LumenVal v) {
    LumenCBuf *b = as_cbuf(v, "cbuf_addr");
    return lumen_from_int((int64_t)(intptr_t)b->data);
}

LumenVal lumen_cbuf_len(LumenVal v) {
    LumenCBuf *b = as_cbuf(v, "cbuf_len");
    return lumen_from_int((int64_t)b->len);
}

static void cbuf_check(LumenCBuf *b, int64_t off, size_t width, const char *who) {
    if (off < 0 || (size_t)off > b->len || width > b->len - (size_t)off) {
        char m[80];
        snprintf(m, sizeof(m), "%s: offset %lld out of bounds (size %zu)",
                 who, (long long)off, b->len);
        lumen_die(m);
    }
}

LumenVal lumen_cset_i8(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i8"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 1, "cset_i8"); int8_t x = (int8_t)lumen_ffi_argint_of(val, "cffi.set_i8 expected a number");
    memcpy(b->data + off, &x, 1); return lumen_nil();
}
LumenVal lumen_cset_i16(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i16"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 2, "cset_i16"); int16_t x = (int16_t)lumen_ffi_argint_of(val, "cffi.set_i16 expected a number");
    memcpy(b->data + off, &x, 2); return lumen_nil();
}
LumenVal lumen_cset_i32(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cset_i32"); int32_t x = (int32_t)lumen_ffi_argint_of(val, "cffi.set_i32 expected a number");
    memcpy(b->data + off, &x, 4); return lumen_nil();
}
LumenVal lumen_cset_i64(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_i64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_i64"); int64_t x = lumen_ffi_argint_of(val, "cffi.set_i64 expected a number or buffer");
    memcpy(b->data + off, &x, 8); return lumen_nil();
}
LumenVal lumen_cset_ptr(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_ptr"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_ptr"); int64_t x = lumen_ffi_argint_of(val, "cffi.set_ptr expected a number or buffer");
    memcpy(b->data + off, &x, 8); return lumen_nil();
}
LumenVal lumen_cset_f32(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_f32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cset_f32");
    double d; int64_t bits = lumen_ffi_argdouble_of(val, "cffi.set_f32 expected a number"); memcpy(&d, &bits, 8);
    float f = (float)d; memcpy(b->data + off, &f, 4); return lumen_nil();
}
LumenVal lumen_cset_f64(LumenVal v, LumenVal off_v, LumenVal val) {
    LumenCBuf *b = as_cbuf(v, "cset_f64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cset_f64");
    int64_t bits = lumen_ffi_argdouble_of(val, "cffi.set_f64 expected a number"); memcpy(b->data + off, &bits, 8);
    return lumen_nil();
}

LumenVal lumen_cget_i8(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i8"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 1, "cget_i8"); int8_t x; memcpy(&x, b->data + off, 1);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i16(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i16"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 2, "cget_i16"); int16_t x; memcpy(&x, b->data + off, 2);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i32(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cget_i32"); int32_t x; memcpy(&x, b->data + off, 4);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_cget_i64(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_i64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_i64"); int64_t x; memcpy(&x, b->data + off, 8);
    return lumen_from_int(x);
}
LumenVal lumen_cget_ptr(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_ptr"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_ptr"); int64_t x; memcpy(&x, b->data + off, 8);
    return lumen_from_int(x);
}
LumenVal lumen_cget_f32(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_f32"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 4, "cget_f32"); float f; memcpy(&f, b->data + off, 4);
    return lumen_from_double((double)f);
}
LumenVal lumen_cget_f64(LumenVal v, LumenVal off_v) {
    LumenCBuf *b = as_cbuf(v, "cget_f64"); int64_t off = lumen_ffi_argint(off_v);
    cbuf_check(b, off, 8, "cget_f64"); double d; memcpy(&d, b->data + off, 8);
    return lumen_from_double(d);
}

static uint32_t cffi_utf8_next(const uint8_t *bytes, size_t len, size_t *offset) {
    size_t i = *offset;
    if (i >= len) lumen_die("cffi.utf16_buf: truncated UTF-8");
    uint8_t a = bytes[i++];
    uint32_t cp;
    size_t tail;
    if (a < 0x80) { cp = a; tail = 0; }
    else if (a >= 0xC2 && a <= 0xDF) { cp = a & 0x1F; tail = 1; }
    else if (a >= 0xE0 && a <= 0xEF) { cp = a & 0x0F; tail = 2; }
    else if (a >= 0xF0 && a <= 0xF4) { cp = a & 0x07; tail = 3; }
    else lumen_die("cffi.utf16_buf: invalid UTF-8");
    if (tail > len - i) lumen_die("cffi.utf16_buf: truncated UTF-8");
    for (size_t n = 0; n < tail; n++) {
        uint8_t b = bytes[i++];
        if ((b & 0xC0) != 0x80) lumen_die("cffi.utf16_buf: invalid UTF-8");
        if (n == 0 && ((a == 0xE0 && b < 0xA0) || (a == 0xED && b >= 0xA0) ||
                       (a == 0xF0 && b < 0x90) || (a == 0xF4 && b >= 0x90)))
            lumen_die("cffi.utf16_buf: invalid UTF-8");
        cp = (cp << 6) | (b & 0x3F);
    }
    if (cp == 0) lumen_die("cffi.utf16_buf: string contains an interior NUL");
    *offset = i;
    return cp;
}

static void cffi_put_utf8(uint8_t *out, size_t *len, uint32_t cp) {
    if (cp < 0x80) out[(*len)++] = (uint8_t)cp;
    else if (cp < 0x800) {
        out[(*len)++] = (uint8_t)(0xC0 | (cp >> 6));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    } else if (cp < 0x10000) {
        out[(*len)++] = (uint8_t)(0xE0 | (cp >> 12));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    } else {
        out[(*len)++] = (uint8_t)(0xF0 | (cp >> 18));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[(*len)++] = (uint8_t)(0x80 | (cp & 0x3F));
    }
}

LumenVal lumen_cffi_utf16_buf(LumenVal value) {
    if (!lumen_is_ptr(value) || ((LumenObj *)unbox_ptr(value))->kind != OBJ_STR)
        lumen_die("cffi.utf16_buf: expected a string");
    LumenStr *string = (LumenStr *)unbox_ptr(value);
    size_t offset = 0, units = 0;
    while (offset < string->len) {
        uint32_t cp = cffi_utf8_next((const uint8_t *)string->data, string->len, &offset);
        size_t add = cp > 0xFFFF ? 2 : 1;
        if (units > (SIZE_MAX - 2) / 2 - add) lumen_die("cffi.utf16_buf: string is too large");
        units += add;
    }
    size_t byte_len = units * 2 + 2;
    LumenVal buffer_value = lumen_cbuf(lumen_from_int((int64_t)byte_len));
    LumenCBuf *buffer = as_cbuf(buffer_value, "utf16_buf");
    offset = 0;
    size_t write = 0;
    while (offset < string->len) {
        uint32_t cp = cffi_utf8_next((const uint8_t *)string->data, string->len, &offset);
        if (cp <= 0xFFFF) {
            uint16_t unit = (uint16_t)cp;
            buffer->data[write++] = (uint8_t)unit;
            buffer->data[write++] = (uint8_t)(unit >> 8);
        } else {
            cp -= 0x10000;
            uint16_t high = (uint16_t)(0xD800 | (cp >> 10));
            uint16_t low = (uint16_t)(0xDC00 | (cp & 0x3FF));
            buffer->data[write++] = (uint8_t)high;
            buffer->data[write++] = (uint8_t)(high >> 8);
            buffer->data[write++] = (uint8_t)low;
            buffer->data[write++] = (uint8_t)(low >> 8);
        }
    }
    buffer->data[write++] = 0;
    buffer->data[write] = 0;
    return buffer_value;
}

LumenVal lumen_cffi_utf16_read(LumenVal value) {
    LumenCBuf *buffer = as_cbuf(value, "cffi.utf16_read");
    if (buffer->len % 2 != 0) lumen_die("cffi.utf16_read: buffer size must be even");
    size_t units = buffer->len / 2, count = 0;
    int terminated = 0;
    while (count < units) {
        uint16_t u = (uint16_t)buffer->data[count * 2] | (uint16_t)((uint16_t)buffer->data[count * 2 + 1] << 8);
        if (u == 0) { terminated = 1; break; }
        count++;
    }
    if (!terminated) lumen_die("cffi.utf16_read: missing NUL terminator");
    if (count > (SIZE_MAX - 1) / 3) lumen_die("cffi.utf16_read: string is too large");
    size_t capacity = count * 3 + 1, output_len = 0;
    uint8_t *output = xalloc(capacity);
    for (size_t i = 0; i < count; i++) {
        uint16_t u = (uint16_t)buffer->data[i * 2] | (uint16_t)((uint16_t)buffer->data[i * 2 + 1] << 8);
        uint32_t cp;
        if (u >= 0xD800 && u <= 0xDBFF) {
            if (++i >= count) { xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence"); }
            uint16_t low = (uint16_t)buffer->data[i * 2] | (uint16_t)((uint16_t)buffer->data[i * 2 + 1] << 8);
            if (low < 0xDC00 || low > 0xDFFF) { xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence"); }
            cp = 0x10000 + (((uint32_t)u - 0xD800) << 10) + ((uint32_t)low - 0xDC00);
        } else if (u >= 0xDC00 && u <= 0xDFFF) {
            xfree(output); lumen_die("cffi.utf16_read: invalid UTF-16 surrogate sequence");
        } else {
            cp = u;
        }
        cffi_put_utf8(output, &output_len, cp);
    }
    LumenVal result = lumen_str_new_len((const char *)output, output_len);
    xfree(output);
    return result;
}

LumenVal lumen_peek_i64(LumenVal addr_v) {
    int64_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint_of(addr_v, "cffi.peek_i64 expected an address"), 8);
    return lumen_from_int(x);
}
LumenVal lumen_poke_i64(LumenVal addr_v, LumenVal val) {
    int64_t x = lumen_ffi_argint_of(val, "cffi.poke_i64 expected a number or buffer");
    memcpy((void *)(intptr_t)lumen_ffi_argint_of(addr_v, "cffi.poke_i64 expected an address"), &x, 8);
    return lumen_nil();
}
LumenVal lumen_peek_i32(LumenVal addr_v) {
    int32_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint_of(addr_v, "cffi.peek_i32 expected an address"), 4);
    return lumen_from_int((int64_t)x);
}
LumenVal lumen_poke_i32(LumenVal addr_v, LumenVal val) {
    int32_t x = (int32_t)lumen_ffi_argint_of(val, "cffi.poke_i32 expected a number");
    memcpy((void *)(intptr_t)lumen_ffi_argint_of(addr_v, "cffi.poke_i32 expected an address"), &x, 4);
    return lumen_nil();
}
LumenVal lumen_peek_i16(LumenVal addr_v) {
    int16_t x; memcpy(&x, (void *)(intptr_t)lumen_ffi_argint_of(addr_v, "cffi.peek_i16 expected an address"), 2);
    return lumen_from_int((int64_t)x);
}

LumenVal lumen_str_ptr(LumenVal v) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) return lumen_from_int((int64_t)(intptr_t)((LumenStr *)o)->data);
    }
    return lumen_from_int(0);
}

static int hexnib(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}
LumenVal lumen_guid(LumenVal s_v) {
    const char *s = lumen_cstr(s_v);

    unsigned char nib[32];
    int n = 0;
    for (const char *p = s; *p && n < 32; p++) {
        int h = hexnib(*p);
        if (h >= 0) nib[n++] = (unsigned char)h;
    }
    if (n != 32) lumen_die("guid: expected 32 hex digits");
    unsigned char b[16];
    for (int i = 0; i < 16; i++) b[i] = (unsigned char)((nib[i * 2] << 4) | nib[i * 2 + 1]);

    LumenCBuf *cb;
    LumenVal cbv = lumen_cbuf(lumen_from_int(16));
    cb = (LumenCBuf *)unbox_ptr(cbv);
    unsigned char *d = cb->data;
    d[0]=b[3]; d[1]=b[2]; d[2]=b[1]; d[3]=b[0];
    d[4]=b[5]; d[5]=b[4];
    d[6]=b[7]; d[7]=b[6];
    for (int i = 8; i < 16; i++) d[i] = b[i];
    return cbv;
}

LumenVal lumen_os_read(LumenVal path) {
    FILE *f = fopen(rt_text_arg(path), "rb");
    if (!f) return lumen_nil();
    if (lumen_fseek(f, 0, SEEK_END) != 0) { fclose(f); return lumen_nil(); }
    int64_t n = lumen_ftell(f);
    if (n < 0) { fclose(f); return lumen_nil(); }
    rewind(f);
    size_t file_len = (size_t)n;
    char *buf = xalloc(lumen_size_add(file_len, 1, "file too large"));
    size_t got = fread(buf, 1, file_len, f);
    fclose(f);
    buf[got] = '\0';
    LumenVal r = lumen_str_new_len(buf, got);
    xfree(buf);
    return r;
}

static LumenVal os_wmode(LumenVal path, LumenVal text, const char *mode) {
    /* Write full bytes; internal strings may contain embedded NULs (LB-09). */
    size_t n = 0;
    const char *name = rt_text_arg(path), *s = str_bytes(text, &n);
    FILE *f = fopen(name, mode);
    if (!f) return lumen_false();
    size_t wrote = fwrite(s, 1, n, f);
    int ok = (fclose(f) == 0) && (wrote == n);
    return lumen_bool(ok);
}

LumenVal lumen_os_write(LumenVal path, LumenVal text) { return os_wmode(path, text, "wb"); }

LumenVal lumen_os_append(LumenVal path, LumenVal text) { return os_wmode(path, text, "ab"); }

LumenVal lumen_os_exists(LumenVal path) {
    struct stat st;
    return lumen_bool(stat(rt_text_arg(path), &st) == 0);
}

LumenVal lumen_os_is_file(LumenVal path) {
    struct stat st;
    if (stat(rt_text_arg(path), &st) != 0) return lumen_false();
    return lumen_bool((st.st_mode & S_IFMT) == S_IFREG);
}

LumenVal lumen_os_is_dir(LumenVal path) {
    struct stat st;
    if (stat(rt_text_arg(path), &st) != 0) return lumen_false();
    return lumen_bool((st.st_mode & S_IFMT) == S_IFDIR);
}

LumenVal lumen_os_remove(LumenVal path) { return lumen_bool(remove(rt_text_arg(path)) == 0); }

LumenVal lumen_os_rmdir(LumenVal path) { return lumen_bool(rmdir(rt_text_arg(path)) == 0); }

LumenVal lumen_os_rename(LumenVal from, LumenVal to) {
    return lumen_bool(rename(rt_text_arg(from), rt_text_arg(to)) == 0);
}

LumenVal lumen_os_mkdir(LumenVal path) {
#if defined(_WIN32)
    return lumen_bool(mkdir(rt_text_arg(path)) == 0);
#else
    return lumen_bool(mkdir(rt_text_arg(path), 0777) == 0);
#endif
}

static int os_cmpstr(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

LumenVal lumen_os_listdir(LumenVal path) {
    DIR *d = opendir(rt_text_arg(path));
    if (!d) return lumen_nil();
    char **names = NULL;
    size_t n = 0, cap = 0;
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        if (n == cap) {
            size_t needed = cap ? lumen_size_add(n, 1, "directory listing too large") : (size_t)8;
            cap = lumen_size_capacity(cap, needed);
            names = xrealloc(names, lumen_size_mul(cap, sizeof(char *), "directory listing too large"));
        }
        names[n] = xalloc(lumen_size_add(strlen(e->d_name), 1, "directory entry too long"));
        strcpy(names[n], e->d_name);
        n = lumen_size_add(n, 1, "directory listing too large");
    }
    closedir(d);
    if (n > 1) qsort(names, n, sizeof(char *), os_cmpstr);
    LumenVal list = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) { lumen_list_push(list, lumen_str_new(names[i])); xfree(names[i]); }
    xfree(names);
    return list;
}

/* A copy of an environment variable as UTF-8, or NULL when it is not set.
   Release with free. */
static char *rt_getenv_dup(const char *name) {
#ifdef _WIN32
    wchar_t *key = lumen_wide(name), *val = NULL;
    char *out = NULL;
    DWORD cap = 256;
    while (key) {
        wchar_t *grown = (wchar_t *)realloc(val, cap * sizeof(wchar_t));
        if (!grown) break;
        val = grown;
        SetLastError(ERROR_SUCCESS);
        DWORD n = GetEnvironmentVariableW(key, val, cap);
        if (n == 0 && GetLastError() != ERROR_SUCCESS) break;
        if (n < cap) {
            out = lumen_narrow(val, WC_ERR_INVALID_CHARS);
            break;
        }
        cap = n + 1; /* too small: n is the size it needs */
    }
    free(key);
    free(val);
    return out;
#else
    const char *v = getenv(name);
    return v ? strdup(v) : NULL;
#endif
}

/* A Lumen string from a malloc'd C string, which it releases, also when the
   allocation raises. */
static LumenVal rt_str_take(char *s) {
    rt_scratch_add(s);
    LumenVal v = lumen_str_new(s);
    rt_scratch_free(s);
    return v;
}

LumenVal lumen_os_getenv(LumenVal name) {
    char *v = rt_getenv_dup(rt_text_arg(name));
    return v ? rt_str_take(v) : lumen_nil();
}

LumenVal lumen_os_setenv(LumenVal name, LumenVal val) {
    const char *k = rt_text_arg(name);
    const char *v = rt_text_arg(val);
#ifdef _WIN32
    if (!*k || strchr(k, '=')) return lumen_false();
    wchar_t *wk = lumen_wide(k), *wv = lumen_wide(v);
    int ok = 0;
    if (wk && wv) {
        /* The C library keeps its own copy, which C code in this process reads.
           It takes an empty value as a removal, so the process environment is
           set last. */
        _wputenv_s(wk, wv);
        ok = SetEnvironmentVariableW(wk, wv) != 0;
    }
    free(wk);
    free(wv);
    return lumen_bool(ok);
#else
    return lumen_bool(setenv(k, v, 1) == 0);
#endif
}

LumenVal lumen_os_cwd(void) {
    char buf[4096];
    if (getcwd(buf, sizeof(buf))) return lumen_str_new(buf);
    return lumen_nil();
}

LumenVal lumen_os_time(void) {
    return lumen_from_int((int64_t)time(NULL));
}

LumenVal lumen_os_clock(void) {
    static double t0 = -1.0;
    double now = gc_now_ms();
    if (t0 < 0.0) t0 = now;
    return lumen_from_int((int64_t)(now - t0));
}

LumenVal lumen_os_getpid(void) {
    return lumen_from_int((int64_t)getpid());
}

LumenVal lumen_os_sep(void) {
#ifdef _WIN32
    return lumen_str_new("\\");
#else
    return lumen_str_new("/");
#endif
}

LumenVal lumen_os_platform(void) {
#ifdef _WIN32
    return lumen_str_new("windows");
#elif defined(__APPLE__)
    return lumen_str_new("macos");
#else
    return lumen_str_new("linux");
#endif
}

LumenVal lumen_os_system(LumenVal cmd) {
    int rc = system(rt_text_arg(cmd));
#ifndef _WIN32

    if (rc != -1 && WIFEXITED(rc)) rc = WEXITSTATUS(rc);
#endif
    return lumen_from_int((int64_t)rc);
}

LumenVal lumen_os_exec(LumenVal cmd) {
#ifdef _WIN32
    FILE *p = popen(rt_text_arg(cmd), "rb");   /* the bytes as they are, as `lumen run` gives them */
#else
    FILE *p = popen(rt_text_arg(cmd), "r");
#endif
    if (!p) return lumen_nil();
    size_t cap = 256, len = 0;
    char *buf = xalloc(cap);
    size_t n;
    char tmp[4096];
    while ((n = fread(tmp, 1, sizeof(tmp), p)) > 0) {
        size_t needed = lumen_size_add(lumen_size_add(len, n, "command output too large"),
                                       1, "command output too large");
        if (needed > cap) {
            cap = lumen_size_capacity(cap, needed);
            buf = xrealloc(buf, cap);
        }
        memcpy(buf + len, tmp, n);
        len = lumen_size_add(len, n, "command output too large");
    }
    buf[len] = '\0';
    pclose(p);
    LumenVal s = lumen_str_new_len(buf, len);
    xfree(buf);
    return s;
}

LumenVal lumen_os_exit(LumenVal code) {
    int c = is_int(code) ? lumen_i64_to_int(lumen_to_int(code), "exit code out of range") : 0;
    exit(c);
}

static int lumen_argc = 0;
static char **lumen_argv = NULL;
#ifdef _WIN32
/* The CRT converts argv to the ANSI code page, which loses characters. Split
 * the UTF-16 command line instead, by the rules the CRT and
 * CommandLineToArgvW document, and convert each argument to UTF-8. Parsing it
 * here avoids linking shell32 into every executable. An unpaired surrogate
 * becomes U+FFFD. */
static void lumen_args_from_command_line(const wchar_t *p) {
    size_t units = wcslen(p);
    /* An argument takes at least one unit, except an empty argv[0]. */
    char **argv = xrealloc(NULL, lumen_size_mul(units + 2, sizeof(char *), "argument list too large"));
    wchar_t *arg = xrealloc(NULL, lumen_size_mul(units + 1, sizeof(wchar_t), "argument list too large"));
    int argc = 0;
    for (;;) {
        size_t n = 0;
        int quoted = 0;
        if (argc > 0) {
            while (*p == L' ' || *p == L'\t') p++;
            if (!*p) break;
        }
        for (; *p && (quoted || (*p != L' ' && *p != L'\t')); p++) {
            size_t slashes = 0;
            /* A backslash is ordinary in the program name. */
            while (argc > 0 && *p == L'\\') {
                slashes++;
                p++;
            }
            if (*p != L'"') {
                while (slashes > 0) {
                    arg[n++] = L'\\';
                    slashes--;
                }
                if (!*p || (!quoted && (*p == L' ' || *p == L'\t'))) break;
                arg[n++] = *p;
                continue;
            }
            for (size_t i = 0; i < slashes / 2; i++) arg[n++] = L'\\';
            if (slashes % 2) {
                arg[n++] = L'"';
            } else if (argc > 0 && quoted && p[1] == L'"') {
                arg[n++] = L'"';
                p++;
            } else {
                quoted = !quoted;
            }
        }
        int wide = lumen_i64_to_int((int64_t)n, "argument too long");
        int bytes = wide ? WideCharToMultiByte(CP_UTF8, 0, arg, wide, NULL, 0, NULL, NULL) : 0;
        char *text = xrealloc(NULL, (size_t)bytes + 1);
        if (bytes) WideCharToMultiByte(CP_UTF8, 0, arg, wide, text, bytes, NULL, NULL);
        text[bytes] = '\0';
        argv[argc++] = text;
    }
    xfree(arg);
    lumen_argc = argc;
    lumen_argv = argv;
}
#endif

void lumen_set_args(int argc, char **argv) {
#ifdef _WIN32
    (void)argc;
    (void)argv;
    lumen_args_from_command_line(GetCommandLineW());
#else
    lumen_argc = argc;
    lumen_argv = argv;
#endif
}

/* The arguments after the program's own path. */
LumenVal lumen_os_user_args(void) {
    LumenVal list = lumen_list_new((int64_t)(lumen_argc > 1 ? lumen_argc - 1 : 1));
    for (int i = 1; i < lumen_argc; i++) {
        lumen_list_push(list, lumen_str_new(lumen_argv[i] ? lumen_argv[i] : ""));
    }
    return list;
}

LumenVal lumen_os_args(void) {
    LumenVal list = lumen_list_new((int64_t)(lumen_argc > 0 ? lumen_argc : 1));
    for (int i = 0; i < lumen_argc; i++) {
        lumen_list_push(list, lumen_str_new(lumen_argv[i] ? lumen_argv[i] : ""));
    }
    return list;
}
