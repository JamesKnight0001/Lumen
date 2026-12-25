
/* ---- decimal.* ----------------------------------------------------------- */
typedef struct { int sign; char *dig; size_t len; size_t scale; } RtDec;
static RtDec rt_dec_parse(const char *s, size_t n) {
    RtDec d = {1, NULL, 0, 0};
    size_t i = 0;
    while (i < n && (s[i] == ' ' || (s[i] >= '\t' && s[i] <= '\r'))) i++;
    if (i < n && (s[i] == '-' || s[i] == '+')) { if (s[i] == '-') d.sign = -1; i++; }
    char *buf = (char *)rt_alloc(n + 2);
    size_t k = 0; int seen_dot = 0;
    for (; i < n; i++) {
        if (s[i] == '.' && !seen_dot) { seen_dot = 1; continue; }
        if (s[i] >= '0' && s[i] <= '9') { buf[k++] = s[i]; if (seen_dot) d.scale++; }
    }
    buf[k] = '\0';
    RtBig b = rt_big_parse(buf, k);
    free(buf);
    d.dig = b.dig; d.len = b.len;
    if (d.len == 1 && d.dig[0] == '0') { d.sign = 1; d.scale = 0; }
    return d;
}
static char *rt_scale_up(const char *dig, size_t len, size_t add_z, size_t *out_len) {
    if (len == 1 && dig[0] == '0') { char *z = (char *)rt_alloc(2); z[0] = '0'; z[1] = '\0'; *out_len = 1; return z; }
    char *out = (char *)rt_alloc(len + add_z + 1);
    memcpy(out, dig, len);
    memset(out + len, '0', add_z);
    out[len + add_z] = '\0';
    *out_len = len + add_z;
    return out;
}
static LumenVal rt_dec_format(int sign, const char *dig, size_t len, size_t scale) {
    if (len == 1 && dig[0] == '0') return lumen_str_new("0");
    size_t eff_len = len, eff_scale = scale;
    while (eff_scale > 0 && eff_len > 0 && dig[eff_len - 1] == '0') { eff_len--; eff_scale--; }
    if (eff_len == 0) return lumen_str_new("0");
    char *out = (char *)rt_alloc(eff_len + eff_scale + 8);
    size_t p = 0;
    if (sign < 0) out[p++] = '-';
    if (eff_scale == 0) {
        memcpy(out + p, dig, eff_len); p += eff_len;
    } else if (eff_len <= eff_scale) {
        out[p++] = '0'; out[p++] = '.';
        for (size_t z = 0; z < eff_scale - eff_len; z++) out[p++] = '0';
        memcpy(out + p, dig, eff_len); p += eff_len;
    } else {
        size_t int_part = eff_len - eff_scale;
        memcpy(out + p, dig, int_part); p += int_part;
        out[p++] = '.';
        memcpy(out + p, dig + int_part, eff_scale); p += eff_scale;
    }
    out[p] = '\0';
    LumenVal v = lumen_str_new_len(out, p);
    free(out);
    return v;
}
static LumenVal rt_dec_add_signed(RtDec a, RtDec b) {
    size_t s = a.scale > b.scale ? a.scale : b.scale;
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, s - a.scale, &al);
    char *bd = rt_scale_up(b.dig, b.len, s - b.scale, &bl);
    LumenVal out;
    if (a.sign == b.sign) {
        size_t nl = 0; char *nd = rt_mag_add(ad, al, bd, bl, &nl);
        out = rt_dec_format(a.sign, nd, nl, s); free(nd);
    } else {
        int c = rt_mag_cmp(ad, al, bd, bl);
        if (c == 0) out = lumen_str_new("0");
        else if (c > 0) {
            size_t nl = 0; char *nd = rt_mag_sub(ad, al, bd, bl, &nl);
            out = rt_dec_format(a.sign, nd, nl, s); free(nd);
        } else {
            size_t nl = 0; char *nd = rt_mag_sub(bd, bl, ad, al, &nl);
            out = rt_dec_format(b.sign, nd, nl, s); free(nd);
        }
    }
    free(ad); free(bd);
    return out;
}
static RtDec rt_dec_parse_val(LumenVal v) {
    if (is_int(v)) {
        char buf[32];
        int len = snprintf(buf, sizeof buf, "%" PRId64, lumen_to_int(v));
        return rt_dec_parse(buf, (size_t)len);
    }
    size_t n = 0;
    const char *s = rt_str_ptr(v, &n);
    return rt_dec_parse(s, n);
}
LumenVal lumen_decimal_add(LumenVal av, LumenVal bv) {
    rt_number_check(av, 1, "decimal.add");
    rt_number_check(bv, 1, "decimal.add");
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    LumenVal o = rt_dec_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_sub(LumenVal av, LumenVal bv) {
    rt_number_check(av, 1, "decimal.sub");
    rt_number_check(bv, 1, "decimal.sub");
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    b.sign = -b.sign; LumenVal o = rt_dec_add_signed(a, b); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_mul(LumenVal av, LumenVal bv) {
    rt_number_check(av, 1, "decimal.mul");
    rt_number_check(bv, 1, "decimal.mul");
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t nl = 0; char *nd = rt_mag_mul(a.dig, a.len, b.dig, b.len, &nl);
    LumenVal o = rt_dec_format(a.sign * b.sign, nd, nl, a.scale + b.scale);
    free(nd); free(a.dig); free(b.dig); return o;
}
static LumenVal rt_dec_div(LumenVal av, LumenVal bv, int64_t sc, const char *what) {
    rt_number_check(av, 1, what);
    rt_number_check(bv, 1, what);
    if (sc < 0) sc = 0;
    /* Far more digits than fit in memory would end the program. */
    if (sc > 1000000) {
        char msg[80];
        snprintf(msg, sizeof msg, "%s: scale must be at most 1000000", what);
        lumen_die(msg);
    }
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, b.scale + (size_t)sc, &al);
    char *bd = rt_scale_up(b.dig, b.len, a.scale, &bl);
    char *q = NULL, *r = NULL; size_t ql = 0, rl = 0;
    if (bl == 1 && bd[0] == '0') {
        free(ad); free(bd); free(a.dig); free(b.dig);
        char msg[64];
        snprintf(msg, sizeof msg, "%s: division by zero", what);
        lumen_die(msg);
    }
    rt_mag_divmod(ad, al, bd, bl, &q, &ql, &r, &rl);
    LumenVal o = rt_dec_format(a.sign * b.sign, q, ql, (size_t)sc);
    free(q); free(r); free(ad); free(bd); free(a.dig); free(b.dig); return o;
}
LumenVal lumen_decimal_div_scale(LumenVal av, LumenVal bv, LumenVal sv) {
    rt_number_check(av, 1, "decimal.div_scale");
    rt_number_check(bv, 1, "decimal.div_scale");
    return rt_dec_div(av, bv, lumen_require_int(sv, "decimal.div_scale: scale must be an int"), "decimal.div_scale");
}
LumenVal lumen_decimal_div(LumenVal av, LumenVal bv) {
    return rt_dec_div(av, bv, 28, "decimal.div");
}
LumenVal lumen_decimal_round(LumenVal av, LumenVal sv) {
    rt_number_check(av, 1, "decimal.round");
    int64_t sc = lumen_require_int(sv, "decimal.round: scale must be an int");
    if (sc < 0) sc = 0;
    RtDec a = rt_dec_parse_val(av);
    if (a.scale <= (size_t)sc) {
        LumenVal o = rt_dec_format(a.sign, a.dig, a.len, a.scale); free(a.dig); return o;
    }
    size_t drop = a.scale - (size_t)sc;
    size_t ql = a.len > drop ? a.len - drop : 0;
    int round_up = (a.len >= drop && a.dig[a.len - drop] >= '5');
    char *q = (char *)rt_alloc(ql + 2);
    if (ql == 0) { q[0] = '0'; ql = 1; } else memcpy(q, a.dig, ql);
    q[ql] = '\0';
    if (round_up) {
        size_t nl = 0; char *nq = rt_mag_add(q, ql, "1", 1, &nl); free(q); q = nq; ql = nl;
    }
    LumenVal o = rt_dec_format(a.sign, q, ql, (size_t)sc);
    free(q); free(a.dig); return o;
}
LumenVal lumen_decimal_cmp(LumenVal av, LumenVal bv) {
    rt_number_check(av, 1, "decimal.cmp");
    rt_number_check(bv, 1, "decimal.cmp");
    RtDec a = rt_dec_parse_val(av), b = rt_dec_parse_val(bv);
    size_t s = a.scale > b.scale ? a.scale : b.scale;
    size_t al = 0, bl = 0;
    char *ad = rt_scale_up(a.dig, a.len, s - a.scale, &al);
    char *bd = rt_scale_up(b.dig, b.len, s - b.scale, &bl);
    int az = (al == 1 && ad[0] == '0'), bz = (bl == 1 && bd[0] == '0');
    int r = (az && bz) ? 0 : (a.sign != b.sign) ? (a.sign < b.sign ? -1 : 1) : (a.sign * rt_mag_cmp(ad, al, bd, bl));
    free(ad); free(bd); free(a.dig); free(b.dig); return lumen_from_int(r);
}
LumenVal lumen_decimal_abs(LumenVal av) {
    rt_number_check(av, 1, "decimal.abs");
    RtDec a = rt_dec_parse_val(av);
    LumenVal o = rt_dec_format(1, a.dig, a.len, a.scale); free(a.dig); return o;
}
LumenVal lumen_decimal_neg(LumenVal av) {
    rt_number_check(av, 1, "decimal.neg");
    RtDec a = rt_dec_parse_val(av);
    LumenVal o = rt_dec_format(-a.sign, a.dig, a.len, a.scale); free(a.dig); return o;
}
LumenVal lumen_decimal_to_float(LumenVal av) {
    if (is_int(av)) return lumen_from_double((double)lumen_to_int(av));
    if (is_double(av)) return av;
    /* What `float` reads in the other engines: no hex, nothing after it. */
    size_t n = 0;
    const char *s = rt_is_str(av) ? rt_str_ptr(av, &n) : NULL;
    if (s) {
        const char *end = s + n;
        while (s < end && (*s == ' ' || (*s >= '\t' && *s <= '\r'))) s++;
        while (end > s && (end[-1] == ' ' || (end[-1] >= '\t' && end[-1] <= '\r'))) end--;
        size_t len = (size_t)(end - s);
        if (len > 0 && !memchr(s, 'x', len) && !memchr(s, 'X', len) && !memchr(s, '(', len)) {
            char *stop = NULL;
            double x = strtod(s, &stop);
            if (stop == end) return lumen_from_double(x);
        }
    }
    rt_no_number(av, "decimal.to_float", "a number", "a number or a string with one");
}

/* ---- 3-arg range + list combinators -------------------------------------- */
/* A bound or the step of a range. `range_error` in interp/operators.rs says
   the same. */
int64_t lumen_range_bound(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    char msg[128];
    snprintf(msg, sizeof msg, "a range needs ints, not %.80s", lumen_kind_name(v));
    lumen_die(msg);
}
void lumen_range_step_check(int64_t st) {
    if (st == 0) lumen_die("range(): step must not be zero");
}
LumenVal lumen_range_step(LumenVal lov, LumenVal hiv, LumenVal stv) {
    int64_t lo = lumen_range_bound(lov);
    int64_t hi = lumen_range_bound(hiv);
    int64_t st = lumen_range_bound(stv);
    if (st == 0) lumen_die("range(): step must not be zero");
    uint64_t span = 0;
    if (st > 0 && lo < hi) span = ((uint64_t)hi - (uint64_t)lo - 1) / (uint64_t)st + 1;
    else if (st < 0 && lo > hi) span = ((uint64_t)lo - (uint64_t)hi - 1) / (0 - (uint64_t)st) + 1;
    if (span > 100000000ULL) lumen_die("range() is too large");
    LumenVal lst = lumen_list_new(0);
    for (uint64_t k = 0; k < span; k++)
        lumen_list_push(lst, lumen_from_int((int64_t)((uint64_t)lo + k * (uint64_t)st)));
    return lst;
}
static LumenList *l1_snapshot_list(LumenVal lv, const char *who, LumenVal *snap_out) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die(who);
    LumenList *l = (LumenList *)unbox_ptr(lv);
    if (is_shared(l)) {
        LumenList *copy = list_copy_shared(l);
        *snap_out = box_ptr(copy);
        return copy;
    }
    LumenVal snap = lumen_list_new((int64_t)l->len);
    LumenList *s = (LumenList *)unbox_ptr(snap);
    if (l->len > 0) { memcpy(s->items, l->items, l->len * sizeof(LumenVal)); s->len = l->len; }
    *snap_out = snap;
    return s;
}
LumenVal lumen_list_reduce(LumenVal lv, LumenVal init, LumenVal f) {
    function_arg(lv, f, "reduce");
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "reduce() on non-list", (LumenVal *)&snap_keep);
    LumenVal acc = init;
    for (size_t i = 0; i < s->len; i++) acc = ask2(f, acc, s->items[i]);
    (void)snap_keep;
    return acc;
}
LumenVal lumen_list_flat_map(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "flat_map");
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "flat_map() on non-list", (LumenVal *)&snap_keep);
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < s->len; i++) {
        LumenVal r = ask1(f, s->items[i]);
        if (lumen_is_ptr(r) && obj_kind(r) == OBJ_LIST) {
            LumenList *sub = list_steady(r);
            for (size_t j = 0; j < sub->len; j++) lumen_list_push(out, sub->items[j]);
        } else {
            lumen_list_push(out, r);
        }
    }
    (void)snap_keep;
    return out;
}
LumenVal lumen_list_any(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "any");
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "any() on non-list", (LumenVal *)&snap_keep);
    for (size_t i = 0; i < s->len; i++) {
        if (lumen_truthy(ask1(f, s->items[i]))) { (void)snap_keep; return lumen_true(); }
    }
    (void)snap_keep;
    return lumen_false();
}
LumenVal lumen_list_all(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "all");
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "all() on non-list", (LumenVal *)&snap_keep);
    for (size_t i = 0; i < s->len; i++) {
        if (!lumen_truthy(ask1(f, s->items[i]))) { (void)snap_keep; return lumen_false(); }
    }
    (void)snap_keep;
    return lumen_true();
}
LumenVal lumen_list_chunk(LumenVal lv, LumenVal nv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("chunk() on non-list");
    int64_t sz = int_arg(nv, "chunk");
    if (sz <= 0) lumen_die("chunk(): size must be > 0");
    LumenList *l = list_steady(lv);
    LumenVal out = lumen_list_new(0);
    for (size_t i = 0; i < l->len; i += (size_t)sz) {
        size_t end = i + (size_t)sz; if (end > l->len) end = l->len;
        LumenVal sub = lumen_list_new((int64_t)(end - i));
        for (size_t k = i; k < end; k++) lumen_list_push(sub, l->items[k]);
        lumen_list_push(out, sub);
    }
    return out;
}
LumenVal lumen_list_group_by(LumenVal lv, LumenVal f) {
    function_arg(lv, f, "group_by");
    volatile LumenVal snap_keep;
    LumenList *s = l1_snapshot_list(lv, "group_by() on non-list", (LumenVal *)&snap_keep);
    LumenVal mp = lumen_map_new();
    for (size_t i = 0; i < s->len; i++) {
        LumenVal k = ask1(f, s->items[i]);
        LumenVal grp = lumen_map_get(mp, k);
        if (lumen_is_nil(grp)) { grp = lumen_list_new(4); lumen_map_set(mp, k, grp); }
        lumen_list_push(grp, s->items[i]);
    }
    (void)snap_keep;
    return mp;
}
LumenVal lumen_list_zip(LumenVal av, LumenVal bv);
/* The method `xs.zip(ys)`. The function `zip` has a text of its own. */
LumenVal lumen_list_zip_with(LumenVal xs, LumenVal ys) {
    if (obj_kind(ys) != OBJ_LIST) die_argument("zip", "a list", ys);
    return lumen_list_zip(xs, ys);
}
LumenVal lumen_list_zip(LumenVal av, LumenVal bv) {
    if (!lumen_is_ptr(av) || obj_kind(av) != OBJ_LIST) lumen_die("zip() arguments must be lists");
    if (!lumen_is_ptr(bv) || obj_kind(bv) != OBJ_LIST) lumen_die("zip() arguments must be lists");
    LumenList *a = list_steady(av), *b = list_steady(bv);
    size_t n = a->len < b->len ? a->len : b->len;
    LumenVal out = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, a->items[i]); lumen_list_push(pair, b->items[i]);
        lumen_list_push(out, pair);
    }
    return out;
}
LumenVal lumen_list_enumerate(LumenVal lv) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) die_needs("enumerate", "a list", lv);
    LumenList *l = list_steady(lv);
    LumenVal out = lumen_list_new((int64_t)l->len);
    for (size_t i = 0; i < l->len; i++) {
        LumenVal pair = lumen_list_new(2);
        lumen_list_push(pair, lumen_from_int((int64_t)i)); lumen_list_push(pair, l->items[i]);
        lumen_list_push(out, pair);
    }
    return out;
}
