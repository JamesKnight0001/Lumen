
/* ---- Multiplication of big integers --------------------------------------
   The digits are taken nine at a time ("limbs", the lowest first). Long
   numbers are split in halves (Karatsuba), so a million digits take a fraction
   of a second. src/builtins/big_mul.rs has the same steps. */
#define BIG_LIMB 1000000000u
#define BIG_LIMB_DIGITS 9
#define BIG_SPLIT 40            /* limbs from which splitting pays */

/* out[0 .. la+lb] = a * b */
static void big_mul_short(uint32_t *out, const uint32_t *a, size_t la, const uint32_t *b, size_t lb) {
    memset(out, 0, (la + lb) * sizeof *out);
    for (size_t i = 0; i < la; i++) {
        uint64_t carry = 0, x = a[i];
        for (size_t j = 0; j < lb; j++) {
            uint64_t t = x * b[j] + out[i + j] + carry;
            carry = t / BIG_LIMB;
            out[i + j] = (uint32_t)(t - carry * BIG_LIMB);
        }
        out[i + lb] = (uint32_t)carry;
    }
}
/* out += a; the sum fits in `out`. */
static void big_add_to(uint32_t *out, const uint32_t *a, size_t la) {
    uint32_t carry = 0;
    for (size_t i = 0; i < la || carry; i++) {
        uint32_t t = out[i] + carry + (i < la ? a[i] : 0);
        carry = t >= BIG_LIMB;
        out[i] = carry ? t - BIG_LIMB : t;
    }
}
/* out -= a; `a` is not larger than `out`. */
static void big_take_from(uint32_t *out, const uint32_t *a, size_t la) {
    uint32_t borrow = 0;
    for (size_t i = 0; i < la || borrow; i++) {
        uint32_t t = (i < la ? a[i] : 0) + borrow;
        borrow = out[i] < t;
        out[i] = borrow ? out[i] + BIG_LIMB - t : out[i] - t;
    }
}
/* out[0 .. 2n] = a * b, both of `n` limbs. `room` has 4n + 512 limbs. */
static void big_mul_even(uint32_t *out, const uint32_t *a, const uint32_t *b, size_t n, uint32_t *room) {
    if (n < BIG_SPLIT) { big_mul_short(out, a, n, b, n); return; }
    size_t low = n / 2, high = n - low, h = high + 1;
    uint32_t *sa = room, *sb = room + h, *mid = room + 2 * h, *rest = room + 4 * h;
    memcpy(sa, a + low, high * sizeof *sa); sa[high] = 0; big_add_to(sa, a, low);
    memcpy(sb, b + low, high * sizeof *sb); sb[high] = 0; big_add_to(sb, b, low);
    big_mul_even(mid, sa, sb, h, rest);
    big_mul_even(out, a, b, low, rest);
    big_mul_even(out + 2 * low, a + low, b + low, high, rest);
    big_take_from(mid, out, 2 * low);
    big_take_from(mid, out + 2 * low, 2 * high);
    size_t used = 2 * h;
    while (used && !mid[used - 1]) used--;
    big_add_to(out + low, mid, used);
}
/* out[0 .. la+lb] = a * b for any lengths, la >= lb. */
static void big_mul_any(uint32_t *out, const uint32_t *a, size_t la, const uint32_t *b, size_t lb) {
    if (lb < BIG_SPLIT) { big_mul_short(out, a, la, b, lb); return; }
    uint32_t *room = (uint32_t *)rt_alloc((6 * lb + 512) * sizeof *room), *part = room + 4 * lb + 512;
    memset(out, 0, (la + lb) * sizeof *out);
    size_t at = 0;
    for (; at + lb <= la; at += lb) {
        big_mul_even(part, a + at, b, lb, room);
        big_add_to(out + at, part, 2 * lb);
    }
    if (at < la) {
        big_mul_any(part, b, lb, a + at, la - at);
        big_add_to(out + at, part, la - at + lb);
    }
    free(room);
}

static uint32_t *big_limbs(const char *dig, size_t len, size_t *count) {
    size_t n = (len + BIG_LIMB_DIGITS - 1) / BIG_LIMB_DIGITS;
    uint32_t *out = (uint32_t *)rt_alloc(n * sizeof *out);
    for (size_t i = 0, end = len; i < n; i++) {
        size_t from = end > BIG_LIMB_DIGITS ? end - BIG_LIMB_DIGITS : 0;
        uint32_t v = 0;
        for (size_t k = from; k < end; k++) v = v * 10 + (uint32_t)(dig[k] - '0');
        out[i] = v;
        end = from;
    }
    *count = n;
    return out;
}

/* The digits of a number, without leading zeros. */
static char *big_digits(const uint32_t *limbs, size_t n, size_t *out_len) {
    char *res = (char *)rt_alloc(n * BIG_LIMB_DIGITS + 2), *p = res + n * BIG_LIMB_DIGITS;
    if (!n) *p++ = '0';
    *p = '\0';
    size_t zeros = 0, len = (size_t)(p - res);
    for (size_t i = 0; i < n; i++)
        for (uint32_t v = limbs[i], k = 0; k < BIG_LIMB_DIGITS; k++, v /= 10) *--p = (char)('0' + v % 10);
    while (zeros + 1 < len && res[zeros] == '0') zeros++;
    len -= zeros;
    memmove(res, res + zeros, len + 1);
    *out_len = len;
    return res;
}

/* The product of two numbers without leading zeros, as digits. */
static char *rt_mag_mul(const char *a, size_t la, const char *b, size_t lb, size_t *out_len) {
    size_t na, nb;
    uint32_t *x = big_limbs(a, la, &na), *y = big_limbs(b, lb, &nb);
    uint32_t *z = (uint32_t *)rt_alloc((na + nb) * sizeof *z);
    if (na >= nb) big_mul_any(z, x, na, y, nb); else big_mul_any(z, y, nb, x, na);
    free(x); free(y);
    char *res = big_digits(z, na + nb, out_len);
    free(z);
    return res;
}
