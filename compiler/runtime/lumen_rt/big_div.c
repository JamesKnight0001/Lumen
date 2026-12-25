/* Division of big integers and their change to and from hexadecimal digits.
   src/builtins/big_div.rs explains the steps. */

static uint32_t big_scale(uint32_t *x, size_t n, uint32_t by) {
    uint64_t carry = 0;
    for (size_t i = 0; i < n; i++) {
        uint64_t t = (uint64_t)x[i] * by + carry;
        carry = t / BIG_LIMB;
        x[i] = (uint32_t)(t % BIG_LIMB);
    }
    return (uint32_t)carry;
}

static uint32_t big_divide_short(uint32_t *x, size_t n, uint32_t by) {
    uint64_t rest = 0;
    for (size_t i = n; i-- > 0;) {
        uint64_t t = rest * BIG_LIMB + x[i];
        x[i] = (uint32_t)(t / by);
        rest = t % by;
    }
    return (uint32_t)rest;
}

/* x[0..n] -= by * y[0..n-1]; 1 if the result is below zero. */
static int big_take_product(uint32_t *x, const uint32_t *y, size_t n, uint64_t by) {
    uint64_t carry = 0;
    for (size_t i = 0; i < n; i++) {
        uint64_t t = by * y[i] + carry;
        uint32_t low = (uint32_t)(t % BIG_LIMB);
        carry = t / BIG_LIMB;
        if (x[i] < low) { x[i] += (uint32_t)BIG_LIMB - low; carry++; }
        else x[i] -= low;
    }
    int below = x[n] < carry;
    x[n] = (uint32_t)((uint64_t)x[n] + (below ? BIG_LIMB : 0) - carry);
    return below;
}

static void big_put_back(uint32_t *x, const uint32_t *y, size_t n) {
    uint32_t carry = 0;
    for (size_t i = 0; i <= n; i++) {
        uint32_t t = x[i] + carry + (i < n ? y[i] : 0);
        carry = t >= BIG_LIMB;
        x[i] = t - (carry ? (uint32_t)BIG_LIMB : 0);
    }
}

/* q[0..nx-n] and the rest in x[0..n-1]; `x` has room for nx + 1 limbs, and
   nx >= n >= 2. */
static void big_divide(uint32_t *q, uint32_t *x, size_t nx, uint32_t *y, size_t n) {
    uint32_t by = (uint32_t)(BIG_LIMB / ((uint64_t)y[n - 1] + 1));
    big_scale(y, n, by);
    x[nx] = big_scale(x, nx, by);
    uint64_t first = y[n - 1];
    for (size_t j = nx - n + 1; j-- > 0;) {
        uint64_t head = (uint64_t)x[j + n] * BIG_LIMB + x[j + n - 1];
        uint64_t guess = head / first, rest = head % first;
        while (guess >= BIG_LIMB || guess * y[n - 2] > rest * BIG_LIMB + x[j + n - 2]) {
            guess--;
            rest += first;
            if (rest >= BIG_LIMB) break;
        }
        if (big_take_product(x + j, y, n, guess)) {
            guess--;
            big_put_back(x + j, y, n);
        }
        q[j] = (uint32_t)guess;
    }
    big_divide_short(x, n, by);
}

/* Quotient and rest of two numbers without leading zeros, as digits. */
static void rt_mag_divmod(const char *a, size_t la, const char *b, size_t lb, char **q_out, size_t *ql_out, char **r_out, size_t *rl_out) {
    if (lb == 1 && b[0] == '0') lumen_die("bigint: division by zero");
    size_t nx, n;
    uint32_t *given = big_limbs(a, la, &nx), *y = big_limbs(b, lb, &n);
    uint32_t *x = (uint32_t *)rt_alloc((nx + 1) * sizeof *x);
    memcpy(x, given, nx * sizeof *x);
    free(given);
    if (nx < n) {
        *q_out = (char *)rt_alloc(2); memcpy(*q_out, "0", 2); *ql_out = 1;
        *r_out = big_digits(x, nx, rl_out);
    } else if (n == 1) {
        uint32_t rest = big_divide_short(x, nx, y[0]);
        *q_out = big_digits(x, nx, ql_out);
        *r_out = big_digits(&rest, 1, rl_out);
    } else {
        uint32_t *q = (uint32_t *)rt_alloc((nx - n + 1) * sizeof *q);
        big_divide(q, x, nx, y, n);
        *q_out = big_digits(q, nx - n + 1, ql_out);
        *r_out = big_digits(x, n, rl_out);
        free(q);
    }
    free(x); free(y);
}

/* x = x * by + more, in limbs of any base; the new number of limbs. */
static size_t big_grow(uint32_t *x, size_t n, uint64_t base, uint64_t by, uint32_t more) {
    uint64_t carry = more;
    for (size_t i = 0; i < n; i++) {
        uint64_t t = x[i] * by + carry;
        x[i] = (uint32_t)(t % base);
        carry = t / base;
    }
    for (; carry; carry /= base) x[n++] = (uint32_t)(carry % base);
    return n;
}

#define BIG_HEX_LIMB ((uint64_t)1 << 32)

/* The decimal digits of `len` hexadecimal digits. */
static char *big_from_hex(const char *hex, size_t len, size_t *out_len) {
    uint32_t *x = (uint32_t *)rt_alloc((len / 7 + 2) * sizeof *x);
    size_t n = 0;
    for (size_t i = 0; i < len;) {
        size_t end = i + (i ? 8 : (len % 8 ? len % 8 : 8));
        uint32_t limb = 0;
        for (; i < end; i++) limb = limb << 4 | (uint32_t)rt_hex_nibble(hex[i]);
        n = big_grow(x, n, BIG_LIMB, BIG_HEX_LIMB, limb);
    }
    char *out = big_digits(x, n, out_len);
    free(x);
    return out;
}

/* The hexadecimal digits of `len` decimal digits. */
static char *big_to_hex(const char *dig, size_t len, size_t *out_len) {
    size_t count, n = 0;
    uint32_t *limbs = big_limbs(dig, len, &count);
    uint32_t *x = (uint32_t *)rt_alloc((count + 1) * sizeof *x);
    for (size_t i = count; i-- > 0;) n = big_grow(x, n, BIG_HEX_LIMB, BIG_LIMB, limbs[i]);
    free(limbs);
    char *out = (char *)rt_alloc(n * 8 + 2), *p = out;
    *p = '\0';
    for (size_t i = n; i-- > 0;) p += sprintf(p, p == out ? "%x" : "%08x", (unsigned)x[i]);
    if (p == out) { *p++ = '0'; *p = '\0'; }
    free(x);
    *out_len = (size_t)(p - out);
    return out;
}
