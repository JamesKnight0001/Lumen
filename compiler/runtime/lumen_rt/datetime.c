
/* ---- datetime.* --------------------------------------------------------- */

static void l2_civil_from_days(int64_t z, int64_t *yr, int *mo, int *da) {
    z += 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    uint64_t doe = (uint64_t)(z - era * 146097);
    uint64_t yoe = (doe - doe/1460 + doe/36524 - doe/146096) / 365;
    int64_t y = (int64_t)yoe + era * 400;
    uint64_t doy = doe - (365*yoe + yoe/4 - yoe/100);
    uint64_t mp = (5*doy + 2) / 153;
    int d = (int)(doy - (153*mp + 2)/5 + 1);
    int m = (int)(mp < 10 ? mp + 3 : mp - 9);
    *yr = y + (m <= 2); *mo = m; *da = d;
}
static int64_t l2_days_from_civil(int64_t y, int m, int d) {
    y -= (m <= 2);
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    uint64_t yoe = (uint64_t)(y - era * 400);
    uint64_t doy = (uint64_t)((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1);
    uint64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + (int64_t)doe - 719468;
}
static void l2_split_unix(int64_t secs, int64_t *yr, int *mo, int *da, int *hr, int *mi, int *sc, int *wd) {
    int64_t days = secs >= 0 ? (secs / 86400) : ((secs - 86399) / 86400);
    int64_t rem = secs - days * 86400;
    *hr = (int)(rem / 3600); *mi = (int)((rem % 3600) / 60); *sc = (int)(rem % 60);
    int w = (int)((days + 4) % 7); if (w < 0) w += 7; *wd = w;
    l2_civil_from_days(days, yr, mo, da);
}

LumenVal lumen_datetime_now_ms(void) { return lumen_time_now(); }
LumenVal lumen_datetime_now_utc(void) { return lumen_from_int(lumen_to_int(lumen_time_now()) / 1000); }
LumenVal lumen_datetime_monotonic_ns(void) {
#ifdef _WIN32
    static LARGE_INTEGER freq = {{0}}, t0 = {{0}};
    if (freq.QuadPart == 0) { QueryPerformanceFrequency(&freq); QueryPerformanceCounter(&t0); }
    LARGE_INTEGER now; QueryPerformanceCounter(&now);
    int64_t dt = now.QuadPart - t0.QuadPart;
    int64_t secs = dt / freq.QuadPart, rem = dt % freq.QuadPart;
    return lumen_from_int(secs * INT64_C(1000000000) + (rem * INT64_C(1000000000)) / freq.QuadPart);
#else
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return lumen_from_int((int64_t)ts.tv_sec * INT64_C(1000000000) + (int64_t)ts.tv_nsec);
#endif
}
LumenVal lumen_datetime_format(LumenVal sv, LumenVal fv) {
    int64_t secs = lumen_to_int(sv);
    size_t fn = 0; const char *fmt = rt_str_ptr(fv, &fn);
    int64_t yr=0; int mo=0, da=0, hr=0, mi=0, sc=0, wd=0;
    l2_split_unix(secs, &yr, &mo, &da, &hr, &mi, &sc, &wd);
    if (fn == 0 || (fn == 3 && memcmp(fmt, "iso", 3) == 0)) {
        char buf[40]; snprintf(buf, sizeof buf, "%04lld-%02d-%02dT%02d:%02d:%02dZ", (long long)yr, mo, da, hr, mi, sc);
        return lumen_str_new(buf);
    }
    JBuf out; jb_init(&out);
    for (size_t i = 0; i < fn; i++) {
        if (fmt[i] == '%' && i + 1 < fn) {
            char c = fmt[++i]; char tmp[16];
            if (c == 'Y') { snprintf(tmp, sizeof tmp, "%04lld", (long long)yr); jb_puts(&out, tmp); }
            else if (c == 'm') { snprintf(tmp, sizeof tmp, "%02d", mo); jb_puts(&out, tmp); }
            else if (c == 'd') { snprintf(tmp, sizeof tmp, "%02d", da); jb_puts(&out, tmp); }
            else if (c == 'H') { snprintf(tmp, sizeof tmp, "%02d", hr); jb_puts(&out, tmp); }
            else if (c == 'M') { snprintf(tmp, sizeof tmp, "%02d", mi); jb_puts(&out, tmp); }
            else if (c == 'S') { snprintf(tmp, sizeof tmp, "%02d", sc); jb_puts(&out, tmp); }
            else if (c == '%') jb_putc(&out, '%');
            else { jb_putc(&out, '%'); jb_putc(&out, c); }
        } else {
            jb_putc(&out, fmt[i]);
        }
    }
    LumenVal res = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p); return res;
}
/* Two digits at `at`, from `low` to `high`, or -1. */
static int l2_two_digits(const char *s, size_t n, size_t at, int low, int high) {
    if (at + 2 > n || !l2_is_digit(s[at]) || !l2_is_digit(s[at + 1])) return -1;
    int v = (s[at] - '0') * 10 + (s[at + 1] - '0');
    return v >= low && v <= high ? v : -1;
}
/* The rules are those of parse_time in stdlib_l2/datetime.rs. */
LumenVal lumen_datetime_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n); l2_trim(&s, &n);
    int century = l2_two_digits(s, n, 0, 0, 99), rest = l2_two_digits(s, n, 2, 0, 99);
    int month = l2_two_digits(s, n, 5, 1, 12), day = l2_two_digits(s, n, 8, 1, 31);
    if (century < 0 || rest < 0 || month < 0 || day < 0 || s[4] != '-' || s[7] != '-') return lumen_nil();
    int year = century * 100 + rest, leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    if (day > (month == 2 ? 28 + leap : month == 4 || month == 6 || month == 9 || month == 11 ? 30 : 31)) return lumen_nil();
    int64_t at = l2_days_from_civil(year, month, day) * 86400;
    if (n < 19 || (s[10] != 'T' && s[10] != ' ')) return lumen_from_int(at);
    int hour = l2_two_digits(s, n, 11, 0, 23), minute = l2_two_digits(s, n, 14, 0, 59), second = l2_two_digits(s, n, 17, 0, 60);
    if (hour < 0 || minute < 0 || second < 0) return lumen_nil();
    at += hour * 3600 + minute * 60 + second;
    size_t z = 19;
    if (z < n && s[z] == '.') do z++; while (z < n && l2_is_digit(s[z]));
    if (z < n && (s[z] == '+' || s[z] == '-')) {
        int h = l2_two_digits(s, n, z + 1, 0, 23), m = l2_two_digits(s, n, z + 4, 0, 59);
        if (h < 0 || m < 0) return lumen_nil();
        at -= (s[z] == '-' ? -1 : 1) * (h * 3600 + m * 60);
    }
    return lumen_from_int(at);
}
LumenVal lumen_datetime_parts(LumenVal sv) {
    int64_t yr=0; int mo=0, da=0, hr=0, mi=0, sc=0, wd=0;
    l2_split_unix(lumen_to_int(sv), &yr, &mo, &da, &hr, &mi, &sc, &wd);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("year"), lumen_from_int(yr));
    lumen_map_set(m, lumen_str_new("month"), lumen_from_int(mo));
    lumen_map_set(m, lumen_str_new("day"), lumen_from_int(da));
    lumen_map_set(m, lumen_str_new("hour"), lumen_from_int(hr));
    lumen_map_set(m, lumen_str_new("minute"), lumen_from_int(mi));
    lumen_map_set(m, lumen_str_new("second"), lumen_from_int(sc));
    lumen_map_set(m, lumen_str_new("weekday"), lumen_from_int(wd));
    return m;
}
LumenVal lumen_datetime_from_parts(LumenVal yv, LumenVal mov, LumenVal dav, LumenVal hv, LumenVal miv, LumenVal sv) {
    int64_t y = lumen_to_int(yv), mo = lumen_to_int(mov), da = lumen_to_int(dav);
    if (mo < 1) mo = 1; if (mo > 12) mo = 12;
    if (da < 1) da = 1; if (da > 31) da = 31;
    return lumen_from_int(l2_days_from_civil(y, (int)mo, (int)da) * 86400 + lumen_to_int(hv)*3600 + lumen_to_int(miv)*60 + lumen_to_int(sv));
}
LumenVal lumen_datetime_tz_offset(void) {
#ifdef _WIN32
    long tz = 0; _get_timezone(&tz); return lumen_from_int(-(int64_t)tz);
#else
    time_t now = time(NULL);
    struct tm lt;
    if (!localtime_r(&now, &lt)) return lumen_from_int(0);
    return lumen_from_int((int64_t)lt.tm_gmtoff);
#endif
}

/* ---- math.* extras, log.*, cli.parse, uuid.* ---------------------------- */

LumenVal lumen_math_erf(LumenVal xv) { return lumen_from_double(erf(as_num(xv))); }
LumenVal lumen_math_erfc(LumenVal xv) { return lumen_from_double(erfc(as_num(xv))); }
LumenVal lumen_math_tgamma(LumenVal xv) { return lumen_from_double(tgamma(as_num(xv))); }
LumenVal lumen_math_lgamma(LumenVal xv) { return lumen_from_double(lgamma(as_num(xv))); }
LumenVal lumen_math_complex(LumenVal rv, LumenVal iv) {
    LumenVal l = lumen_list_new(2);
    lumen_list_push(l, lumen_from_double(as_num(rv)));
    lumen_list_push(l, lumen_from_double(as_num(iv)));
    return l;
}
static void l2_c_pair(LumenVal v, double *re, double *im) {
    if (!lumen_is_ptr(v) || obj_kind(v) != OBJ_LIST) lumen_die("math.complex: expected [re, im]");
    LumenList *l = (LumenList *)unbox_ptr(v);
    if (l->len < 2) lumen_die("math.complex: expected [re, im]");
    *re = as_num(l->items[0]); *im = as_num(l->items[1]);
}
LumenVal lumen_math_c_add(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar+br), lumen_from_double(ai+bi)); }
LumenVal lumen_math_c_sub(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar-br), lumen_from_double(ai-bi)); }
LumenVal lumen_math_c_mul(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); return lumen_math_complex(lumen_from_double(ar*br - ai*bi), lumen_from_double(ar*bi + ai*br)); }
LumenVal lumen_math_c_div(LumenVal a, LumenVal b) { double ar,ai,br,bi; l2_c_pair(a,&ar,&ai); l2_c_pair(b,&br,&bi); double d = br*br + bi*bi; return lumen_math_complex(lumen_from_double((ar*br+ai*bi)/d), lumen_from_double((ai*br-ar*bi)/d)); }
LumenVal lumen_math_c_abs(LumenVal a) { double ar,ai; l2_c_pair(a,&ar,&ai); return lumen_from_double(hypot(ar, ai)); }
static int l2_cmp_dbl(const void *pa, const void *pb) {
    double a = *(const double *)pa, b = *(const double *)pb;
    return (a < b) ? -1 : ((a > b) ? 1 : 0);
}
static LumenVal l2_stats(LumenVal lv, int op) {
    if (!lumen_is_ptr(lv) || obj_kind(lv) != OBJ_LIST) lumen_die("math: expected list of numbers");
    LumenList *l = (LumenList *)unbox_ptr(lv);
    if (l->len == 0) return lumen_from_double(0.0);
    double *xs = (double *)rt_alloc(l->len * sizeof(double));
    double sum = 0.0;
    for (size_t i = 0; i < l->len; i++) { xs[i] = as_num(l->items[i]); sum += xs[i]; }
    double res = 0.0;
    if (op == 1) {
        qsort(xs, l->len, sizeof(double), l2_cmp_dbl);
        size_t m = l->len / 2;
        res = (l->len % 2 == 1) ? xs[m] : 0.5 * (xs[m - 1] + xs[m]);
    } else {
        double mean = sum / (double)l->len;
        if (op == 0) res = mean;
        else {
            double var = 0.0;
            for (size_t i = 0; i < l->len; i++) { double d = xs[i] - mean; var += d * d; }
            var /= (double)l->len;
            res = (op == 2) ? var : sqrt(var);
        }
    }
    free(xs);
    return lumen_from_double(res);
}
LumenVal lumen_math_mean(LumenVal lv) { return l2_stats(lv, 0); }
LumenVal lumen_math_median(LumenVal lv) { return l2_stats(lv, 1); }
LumenVal lumen_math_variance(LumenVal lv) { return l2_stats(lv, 2); }
LumenVal lumen_math_stdev(LumenVal lv) { return l2_stats(lv, 3); }

static volatile int64_t l2_log_level = 1;
LumenVal lumen_log_set_level(LumenVal lv) { l2_log_level = lumen_to_int(lv); return lumen_nil(); }
static LumenVal l2_log_emit(int64_t lvl, const char *tag, LumenVal mv) {
    if (lvl >= l2_log_level) {
        size_t n = 0; const char *s = rt_str_ptr(mv, &n);
        fprintf(stderr, "[%s] %.*s\n", tag, (int)n, s);
    }
    return lumen_nil();
}
LumenVal lumen_log_debug(LumenVal mv) { return l2_log_emit(0, "DEBUG", mv); }
LumenVal lumen_log_info(LumenVal mv) { return l2_log_emit(1, "INFO", mv); }
LumenVal lumen_log_warn(LumenVal mv) { return l2_log_emit(2, "WARN", mv); }
LumenVal lumen_log_error(LumenVal mv) { return l2_log_emit(3, "ERROR", mv); }

LumenVal lumen_cli_parse(LumenVal av, LumenVal sv) {
    if (!lumen_is_ptr(av) || obj_kind(av) != OBJ_LIST) lumen_die("cli.parse: arg 1 must be list<str>");
    LumenList *al = (LumenList *)unbox_ptr(av);
    LumenVal flag_names = lumen_list_new(0);
    LumenVal opts = lumen_map_new();
    if (lumen_is_ptr(sv) && obj_kind(sv) == OBJ_MAP) {
        LumenVal fv = lumen_map_get(sv, lumen_str_new("flags"));
        if (lumen_is_ptr(fv) && obj_kind(fv) == OBJ_LIST) {
            LumenList *fl = (LumenList *)unbox_ptr(fv);
            for (size_t i = 0; i < fl->len; i++) lumen_list_push(flag_names, lumen_to_str(fl->items[i]));
        }
        LumenVal dv = lumen_map_get(sv, lumen_str_new("defaults"));
        if (lumen_is_ptr(dv) && obj_kind(dv) == OBJ_MAP) {
            LumenMap *dm = (LumenMap *)unbox_ptr(dv);
            size_t cursor = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(dm, &cursor))) lumen_map_set(opts, e->key, e->val);
        }
    } else if (lumen_is_ptr(sv) && obj_kind(sv) == OBJ_LIST) {
        LumenList *fl = (LumenList *)unbox_ptr(sv);
        for (size_t i = 0; i < fl->len; i++) lumen_list_push(flag_names, lumen_to_str(fl->items[i]));
    }
    LumenVal flags = lumen_map_new();
    LumenList *fnl = (LumenList *)unbox_ptr(flag_names);
    for (size_t i = 0; i < fnl->len; i++) lumen_map_set(flags, fnl->items[i], lumen_false());
    LumenVal pos = lumen_list_new(0);
    int stop = 0;
    for (size_t i = 0; i < al->len; i++) {
        LumenVal csv = lumen_to_str(al->items[i]);
        size_t cl = 0; const char *cur = rt_str_ptr(csv, &cl);
        if (!stop && cl == 2 && cur[0] == '-' && cur[1] == '-') { stop = 1; continue; }
        if (!stop && cl > 2 && cur[0] == '-' && cur[1] == '-') {
            const char *body = cur + 2; size_t bl = cl - 2;
            const char *eq = (const char *)memchr(body, '=', bl);
            if (eq) {
                lumen_map_set(opts, lumen_str_new_len(body, (size_t)(eq - body)), lumen_str_new_len(eq + 1, bl - (size_t)(eq + 1 - body)));
            } else {
                int is_flag = 0;
                for (size_t k = 0; k < fnl->len; k++) {
                    size_t fkl = 0; const char *fk = rt_str_ptr(fnl->items[k], &fkl);
                    if (fkl == bl && memcmp(fk, body, bl) == 0) { is_flag = 1; break; }
                }
                if (is_flag) lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
                else if (i + 1 < al->len) lumen_map_set(opts, lumen_str_new_len(body, bl), lumen_to_str(al->items[++i]));
                else lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
            }
        } else if (!stop && cl > 1 && cur[0] == '-') {
            const char *body = cur + 1; size_t bl = cl - 1;
            int is_flag = 0;
            for (size_t k = 0; k < fnl->len; k++) {
                size_t fkl = 0; const char *fk = rt_str_ptr(fnl->items[k], &fkl);
                if (fkl == bl && memcmp(fk, body, bl) == 0) { is_flag = 1; break; }
            }
            int nxt_dash = (i + 1 >= al->len);
            if (!nxt_dash) {
                LumenVal nsv = lumen_to_str(al->items[i + 1]); size_t nl = 0; const char *np = rt_str_ptr(nsv, &nl);
                nxt_dash = (nl > 0 && np[0] == '-');
            }
            if (is_flag || nxt_dash) lumen_map_set(flags, lumen_str_new_len(body, bl), lumen_true());
            else lumen_map_set(opts, lumen_str_new_len(body, bl), lumen_to_str(al->items[++i]));
        } else {
            lumen_list_push(pos, csv);
        }
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("flags"), flags);
    lumen_map_set(m, lumen_str_new("options"), opts);
    lumen_map_set(m, lumen_str_new("positionals"), pos);
    return m;
}
LumenVal lumen_cli_args(void) { return lumen_os_args(); }

static LumenVal l2_format_uuid(const uint8_t b[16]) {
    static const char HEX[] = "0123456789abcdef";
    char s[37]; int j = 0;
    for (int i = 0; i < 16; i++) {
        if (i == 4 || i == 6 || i == 8 || i == 10) s[j++] = '-';
        s[j++] = HEX[b[i] >> 4]; s[j++] = HEX[b[i] & 0xf];
    }
    s[36] = 0;
    return lumen_str_new_len(s, 36);
}
LumenVal lumen_uuid_v4(void) {
    uint8_t b[16]; if (!rt_csprng(b, 16)) lumen_die("uuid.v4: OS CSPRNG failed");
    b[6] = (b[6] & 0x0fU) | 0x40U; b[8] = (b[8] & 0x3fU) | 0x80U;
    return l2_format_uuid(b);
}
LumenVal lumen_uuid_v7(void) {
    uint8_t b[16]; if (!rt_csprng(b, 16)) lumen_die("uuid.v7: OS CSPRNG failed");
    uint64_t ms = (uint64_t)lumen_to_int(lumen_time_now());
    b[0]=(uint8_t)(ms>>40); b[1]=(uint8_t)(ms>>32); b[2]=(uint8_t)(ms>>24);
    b[3]=(uint8_t)(ms>>16); b[4]=(uint8_t)(ms>>8);  b[5]=(uint8_t)ms;
    b[6] = (b[6] & 0x0fU) | 0x70U; b[8] = (b[8] & 0x3fU) | 0x80U;
    return l2_format_uuid(b);
}
LumenVal lumen_uuid_is_valid(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    if (n != 36) return lumen_false();
    for (size_t i = 0; i < 36; i++) {
        if (i == 8 || i == 13 || i == 18 || i == 23) { if (s[i] != '-') return lumen_false(); }
        else if (!l2_is_xdigit(s[i])) return lumen_false();
    }
    return lumen_true();
}
