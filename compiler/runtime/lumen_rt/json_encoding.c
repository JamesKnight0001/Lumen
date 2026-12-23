
/* ========================================================================= */
/* Wave L.2a: json extras, encoding, compress, crypto, datetime, math, log   */
/* ========================================================================= */

static LumenVal l2_bytes_to_list(const uint8_t *d, size_t n) {
    LumenVal lst = lumen_list_new((int64_t)n);
    for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((int64_t)d[i]));
    return lst;
}

static uint32_t l2_crc32_raw(const uint8_t *d, size_t len) {
    uint32_t crc = 0xFFFFFFFFU;
    for (size_t i = 0; i < len; i++) {
        crc ^= d[i];
        for (int j = 0; j < 8; j++) {
            uint32_t mask = (uint32_t)(-(int32_t)(crc & 1U));
            crc = (crc >> 1) ^ (0xEDB88320U & mask);
        }
    }
    return ~crc;
}

static void l2_hmac_sha256_raw(const uint8_t *k, size_t kl, const uint8_t *m, size_t ml, uint8_t out[32]) {
    uint8_t kb[64];
    memset(kb, 0, sizeof kb);
    if (kl > 64) rt_sha256_raw(k, kl, kb);
    else if (kl > 0) memcpy(kb, k, kl);
    uint8_t *ipad = (uint8_t *)rt_alloc(64 + ml);
    uint8_t opad[96];
    for (int i = 0; i < 64; i++) { ipad[i] = kb[i] ^ 0x36U; opad[i] = kb[i] ^ 0x5cU; }
    if (ml) memcpy(ipad + 64, m, ml);
    rt_sha256_raw(ipad, 64 + ml, opad + 64);
    rt_sha256_raw(opad, 96, out);
    free(ipad);
}

static inline uint32_t l2_r32le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}
static inline uint16_t l2_r16le(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}
static inline uint32_t l2_r32be(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}
static inline uint64_t l2_r64le(const uint8_t *p) {
    return (uint64_t)l2_r32le(p) | ((uint64_t)l2_r32le(p + 4) << 32);
}
static inline uint64_t l2_r64be(const uint8_t *p) {
    return ((uint64_t)l2_r32be(p) << 32) | (uint64_t)l2_r32be(p + 4);
}
static inline void l2_w32le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); p[2] = (uint8_t)(v >> 16); p[3] = (uint8_t)(v >> 24);
}
static inline void l2_w16le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8);
}
static inline void l2_w32be(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v;
}
static inline void l2_w64le(uint8_t *p, uint64_t v) {
    l2_w32le(p, (uint32_t)v); l2_w32le(p + 4, (uint32_t)(v >> 32));
}
static inline void l2_w64be(uint8_t *p, uint64_t v) {
    l2_w32be(p, (uint32_t)(v >> 32)); l2_w32be(p + 4, (uint32_t)v);
}

static int l2_is_ws(char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n'; }
static int l2_is_digit(char c) { return c >= '0' && c <= '9'; }
static int l2_is_xdigit(char c) { return l2_is_digit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }

/* ---- json.pretty & json.parse_result ------------------------------------ */

static void l2_jb_pad(JBuf *b, int indent, int depth) {
    for (int i = 0; i < indent * depth; i++) jb_putc(b, ' ');
}

static void l2_json_write_pretty(JBuf *b, LumenVal v, int indent, int depth) {
    if (depth > 512) lumen_die("json: value nesting too deep");
    char num[512];
    if (is_int(v)) {
        snprintf(num, sizeof num, "%lld", (long long)lumen_to_int(v));
        jb_puts(b, num);
    } else if (is_double(v)) {
        double d = lumen_to_double(v);
        // JSON has no infinity and no NaN.
        if (isfinite(d)) fmt_double(d, num, sizeof num);
        jb_puts(b, isfinite(d) ? num : "null");
    } else if (lumen_is_bool(v)) {
        jb_puts(b, (v & 1) ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        jb_puts(b, "null");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            jb_putstr_len(b, s->data, s->len);
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = list_steady(box_ptr(o));
            if (l->len == 0) { jb_puts(b, "[]"); return; }
            jb_putc(b, '[');
            for (size_t i = 0; i < l->len; i++) {
                if (i) jb_putc(b, ',');
                if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth + 1); }
                l2_json_write_pretty(b, l->items[i], indent, depth + 1);
            }
            if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth); }
            jb_putc(b, ']');
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = map_steady(box_ptr(o));
            if (m->len == 0) { jb_puts(b, "{}"); return; }
            jb_putc(b, '{');
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth + 1); }
                LumenVal ks = lumen_to_str(entry->key);
                LumenStr *kstr = unbox_ptr(ks);
                jb_putstr_len(b, kstr->data, kstr->len);
                jb_puts(b, indent > 0 ? ": " : ":");
                l2_json_write_pretty(b, entry->val, indent, depth + 1);
                if (--remaining) jb_putc(b, ',');
            }
            if (indent > 0) { jb_putc(b, '\n'); l2_jb_pad(b, indent, depth); }
            jb_putc(b, '}');
        } else {
            jb_puts(b, "null");
        }
    } else {
        jb_puts(b, "null");
    }
}

LumenVal lumen_json_pretty(LumenVal v, LumenVal iv) {
    int64_t indent = lumen_to_int(iv);
    if (indent < 0) indent = 0;
    if (indent > 16) indent = 16;
    JBuf b; jb_init(&b);
    l2_json_write_pretty(&b, v, (int)indent, 0);
    LumenVal s = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p);
    return s;
}

/* ---- encoding.* --------------------------------------------------------- */

LumenVal lumen_encoding_from_codepoint(LumenVal cv) {
    int64_t c = lumen_require_int(cv, "encoding.from_codepoint takes an int");
    if (c < 0 || c > 0x10ffff || (c >= 0xd800 && c <= 0xdfff))
        lumen_die("encoding.from_codepoint: not a code point; give 0 to 0x10FFFF, outside 0xD800 to 0xDFFF");
    char b[4];
    size_t n;
    if (c < 0x80) { b[0] = (char)c; n = 1; }
    else if (c < 0x800) {
        b[0] = (char)(0xc0 | (c >> 6)); b[1] = (char)(0x80 | (c & 63)); n = 2;
    } else if (c < 0x10000) {
        b[0] = (char)(0xe0 | (c >> 12)); b[1] = (char)(0x80 | ((c >> 6) & 63));
        b[2] = (char)(0x80 | (c & 63)); n = 3;
    } else {
        b[0] = (char)(0xf0 | (c >> 18)); b[1] = (char)(0x80 | ((c >> 12) & 63));
        b[2] = (char)(0x80 | ((c >> 6) & 63)); b[3] = (char)(0x80 | (c & 63)); n = 4;
    }
    return lumen_str_new_len(b, n);
}

LumenVal lumen_encoding_codepoint(LumenVal sv) {
    if (obj_kind(sv) != OBJ_STR) lumen_die("encoding.codepoint takes a string");
    LumenStr *s = (LumenStr *)unbox_ptr(sv);
    const unsigned char *p = (const unsigned char *)s->data;
    size_t n = s->len ? utf8_char_len(p, s->len) : 0;
    if (!n) lumen_die("encoding.codepoint: the text does not start with a UTF-8 character");
    uint32_t c = n == 1 ? p[0] : p[0] & (0x7f >> n);
    for (size_t i = 1; i < n; i++) c = (c << 6) | (p[i] & 63);
    return lumen_from_int((int64_t)c);
}

LumenVal lumen_encoding_b64url_encode(LumenVal xv) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "encoding.b64url_encode");
    size_t cap = ((n + 2) / 3) * 4 + 1;
    char *out = (char *)rt_alloc(cap);
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        uint32_t a = d[i];
        uint32_t b = (i + 1 < n) ? d[i + 1] : 0;
        uint32_t c = (i + 2 < n) ? d[i + 2] : 0;
        uint32_t v = (a << 16) | (b << 8) | c;
        out[j++] = TBL[(v >> 18) & 63];
        out[j++] = TBL[(v >> 12) & 63];
        if (i + 1 < n) out[j++] = TBL[(v >> 6) & 63];
        if (i + 2 < n) out[j++] = TBL[v & 63];
    }
    out[j] = 0;
    LumenVal res = lumen_str_new_len(out, j);
    free(out);
    rt_scratch_free(d);
    return res;
}

LumenVal lumen_encoding_b64url_decode(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    size_t pad = (4 - (n % 4)) % 4;
    char *std_s = (char *)rt_alloc(n + pad + 1);
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        std_s[i] = (c == '-') ? '+' : ((c == '_') ? '/' : c);
    }
    for (size_t i = 0; i < pad; i++) std_s[n + i] = '=';
    std_s[n + pad] = 0;
    size_t on = 0;
    int ok = 0;
    uint8_t *dec = rt_b64_decode_raw(std_s, n + pad, &on, &ok);
    free(std_s);
    if (!ok) lumen_die("encoding.b64url_decode: invalid base64url");
    LumenVal lst = l2_bytes_to_list(dec, on);
    free(dec);
    return lst;
}

LumenVal lumen_encoding_csv_parse(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    LumenVal rows = lumen_list_new(0);
    LumenVal row = lumen_list_new(0);
    JBuf fld; jb_init(&fld);
    int in_q = 0, has_row_items = 0;
    size_t i = 0;
    while (i < n) {
        char c = s[i];
        if (in_q) {
            if (c == '"') {
                if (i + 1 < n && s[i + 1] == '"') { jb_putc(&fld, '"'); i += 2; continue; }
                in_q = 0; i++; continue;
            }
            jb_putc(&fld, c); i++;
        } else {
            if (c == '"' && fld.len == 0) { in_q = 1; has_row_items = 1; i++; }
            else if (c == ',') {
                lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
                fld.len = 0; fld.p[0] = 0; has_row_items = 1; i++;
            } else if (c == '\r' || c == '\n') {
                if (c == '\r' && i + 1 < n && s[i + 1] == '\n') i++;
                lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
                fld.len = 0; fld.p[0] = 0;
                lumen_list_push(rows, row);
                row = lumen_list_new(0);
                has_row_items = 0; i++;
            } else {
                jb_putc(&fld, c); has_row_items = 1; i++;
            }
        }
    }
    if (fld.len > 0 || has_row_items) {
        lumen_list_push(row, lumen_str_new_len(fld.p, fld.len));
        lumen_list_push(rows, row);
    }
    rt_scratch_xfree(fld.p);
    return rows;
}

LumenVal lumen_encoding_csv_stringify(LumenVal rv) {
    if (!lumen_is_ptr(rv) || obj_kind(rv) != OBJ_LIST) lumen_die("encoding.csv_stringify: expected list of lists");
    LumenList *rs = list_steady(rv);
    JBuf out; jb_init(&out);
    for (size_t ri = 0; ri < rs->len; ri++) {
        if (ri > 0) jb_putc(&out, '\n');
        LumenVal r = rs->items[ri];
        if (!lumen_is_ptr(r) || obj_kind(r) != OBJ_LIST) { rt_scratch_xfree(out.p); lumen_die("encoding.csv_stringify: row must be a list"); }
        LumenList *cols = list_steady(r);
        for (size_t ci = 0; ci < cols->len; ci++) {
            if (ci > 0) jb_putc(&out, ',');
            LumenVal cs = lumen_to_str(cols->items[ci]);
            size_t cn = 0;
            const char *txt = rt_str_ptr(cs, &cn);
            int need_q = 0;
            for (size_t k = 0; k < cn; k++) {
                if (txt[k] == ',' || txt[k] == '"' || txt[k] == '\n' || txt[k] == '\r') { need_q = 1; break; }
            }
            if (need_q) {
                jb_putc(&out, '"');
                for (size_t k = 0; k < cn; k++) {
                    if (txt[k] == '"') jb_puts(&out, "\"\""); else jb_putc(&out, txt[k]);
                }
                jb_putc(&out, '"');
            } else {
                jb_put_mem(&out, txt, cn);
            }
        }
    }
    LumenVal res = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p);
    return res;
}

static size_t l2_strip_hash_comment(const char *s, size_t n) {
    int in_sq = 0, in_dq = 0, esc = 0;
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (esc) { esc = 0; continue; }
        if (in_dq && c == '\\') { esc = 1; continue; }
        if (c == '"' && !in_sq) in_dq = !in_dq;
        else if (c == '\'' && !in_dq) in_sq = !in_sq;
        else if (c == '#' && !in_sq && !in_dq) return i;
    }
    return n;
}

static void l2_trim(const char **p, size_t *n) {
    while (*n > 0 && l2_is_ws((*p)[0])) { (*p)++; (*n)--; }
    while (*n > 0 && l2_is_ws((*p)[*n - 1])) (*n)--;
}

static void l2_trim_quotes(const char **p, size_t *n) {
    l2_trim(p, n);
    while (*n >= 2 && (((*p)[0] == '"' && (*p)[*n - 1] == '"') || ((*p)[0] == '\'' && (*p)[*n - 1] == '\''))) {
        (*p)++; (*n) -= 2;
    }
}

static LumenVal l2_parse_scalar(const char *s, size_t n) {
    l2_trim(&s, &n);
    if (n == 0 || (n == 4 && strncmp(s, "null", 4) == 0) || (n == 1 && s[0] == '~')) return lumen_nil();
    if (n == 4 && strncmp(s, "true", 4) == 0) return lumen_true();
    if (n == 5 && strncmp(s, "false", 5) == 0) return lumen_false();
    if (n >= 2 && s[0] == '"' && s[n - 1] == '"') {
        JBuf b; jb_init(&b);
        for (size_t i = 1; i + 1 < n; i++) {
            if (s[i] == '\\' && i + 2 < n) {
                char e = s[++i];
                if (e == 'n') jb_putc(&b, '\n');
                else if (e == 't') jb_putc(&b, '\t');
                else if (e == 'r') jb_putc(&b, '\r');
                else jb_putc(&b, e);
            } else {
                jb_putc(&b, s[i]);
            }
        }
        LumenVal v = lumen_str_new_len(b.p, b.len);
        rt_scratch_xfree(b.p);
        return v;
    }
    if (n >= 2 && s[0] == '\'' && s[n - 1] == '\'') return lumen_str_new_len(s + 1, n - 2);
    if (n >= 2 && s[0] == '[' && s[n - 1] == ']') {
        LumenVal lst = lumen_list_new(0);
        const char *inner = s + 1; size_t ilen = n - 2;
        size_t start = 0; int depth = 0, in_q = 0; char qc = 0;
        for (size_t i = 0; i < ilen; i++) {
            char c = inner[i];
            if (in_q) { if (c == qc) in_q = 0; continue; }
            if (c == '"' || c == '\'') { in_q = 1; qc = c; continue; }
            if (c == '[' || c == '{') depth++;
            else if (c == ']' || c == '}') depth--;
            else if (c == ',' && depth == 0) {
                const char *seg = inner + start; size_t sl = i - start;
                l2_trim(&seg, &sl);
                if (sl > 0) lumen_list_push(lst, l2_parse_scalar(seg, sl));
                start = i + 1;
            }
        }
        if (start <= ilen) {
            const char *seg = inner + start; size_t sl = ilen - start;
            l2_trim(&seg, &sl);
            if (sl > 0) lumen_list_push(lst, l2_parse_scalar(seg, sl));
        }
        return lst;
    }
    char clean[128]; size_t ci = 0;
    for (size_t i = 0; i < n && ci + 1 < sizeof clean; i++) {
        if (s[i] != '_') clean[ci++] = s[i];
    }
    clean[ci] = 0;
    if (ci > 0) {
        char *ep = NULL;
        long long iv = strtoll(clean, &ep, 10);
        if (ep && *ep == 0) return lumen_from_int((int64_t)iv);
        ep = NULL;
        double dv = strtod(clean, &ep);
        if (ep && *ep == 0) return lumen_from_double(dv);
    }
    return lumen_str_new_len(s, n);
}

/* Raise with a line of the text between `head` and `tail`. */
static void l2_toml_die(const char *head, const char *line, size_t n, const char *tail) {
    char msg[300];
    snprintf(msg, sizeof msg, "%s%.*s%s", head, (int)(n > 150 ? 150 : n), line, tail);
    lumen_die(msg);
}
LumenVal lumen_encoding_toml_parse(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    LumenVal root = lumen_map_new();
    char **sec = NULL; size_t sec_n = 0;
    /* The names of the `[[list]]` headers seen so far. */
    LumenVal lists = lumen_map_new();
    size_t pos = 0;
    while (pos < n) {
        size_t eol = pos;
        while (eol < n && src[eol] != '\n') eol++;
        size_t ln = eol - pos;
        if (ln > 0 && src[pos + ln - 1] == '\r') ln--;
        size_t cn = l2_strip_hash_comment(src + pos, ln);
        const char *line = src + pos;
        l2_trim(&line, &cn);
        pos = (eol < n) ? (eol + 1) : eol;
        if (cn == 0) continue;
        if (line[0] == '[' && line[cn - 1] == ']') {
            for (size_t k = 0; k < sec_n; k++) free(sec[k]);
            free(sec); sec = NULL; sec_n = 0;
            const char *in = line + 1; size_t il = cn - 2;
            while (il > 0 && (*in == '[' || *in == ' ')) { in++; il--; }
            while (il > 0 && (in[il - 1] == ']' || in[il - 1] == ' ')) il--;
            size_t st = 0;
            for (size_t i = 0; i <= il; i++) {
                if (i == il || in[i] == '.') {
                    const char *sg = in + st; size_t sl = i - st;
                    l2_trim(&sg, &sl);
                    sec = (char **)rt_grow(sec, (sec_n + 1) * sizeof(char *));
                    char *dup = (char *)rt_alloc(sl + 1);
                    if (sl) memcpy(dup, sg, sl);
                    dup[sl] = 0;
                    sec[sec_n++] = dup;
                    st = i + 1;
                }
            }
            if (cn >= 2 && line[1] == '[') {
                /* The parts of the name, each ended by a newline, which no
                   part can hold. */
                JBuf name; jb_init(&name);
                for (size_t k = 0; k < sec_n; k++) { jb_put_mem(&name, sec[k], strlen(sec[k])); jb_putc(&name, '\n'); }
                LumenVal key = lumen_str_new_len(name.p, name.len);
                rt_scratch_xfree(name.p);
                if (lumen_is_ptr(lumen_map_get(lists, key))) {
                    for (size_t k = 0; k < sec_n; k++) free(sec[k]);
                    free(sec);
                    l2_toml_die("encoding.toml_parse: a second '", line, cn, "' would replace the first; use toml.parse");
                }
                lumen_map_set(lists, key, lumen_str_new("x"));
            }
            continue;
        }
        const char *eq = (const char *)memchr(line, '=', cn);
        const char *value = eq ? eq + 1 : line;
        size_t value_len = eq ? cn - (size_t)(value - line) : 0;
        l2_trim(&value, &value_len);
        if (value_len == 0) {
            for (size_t k = 0; k < sec_n; k++) free(sec[k]);
            free(sec);
            l2_toml_die("encoding.toml_parse: invalid line '", line, cn, "'");
        }
        const char *kp = line; size_t kl = (size_t)(eq - line);
        l2_trim_quotes(&kp, &kl);
        const char *vp = eq + 1; size_t vl = cn - (size_t)(eq + 1 - line);
        LumenVal cur = root;
        for (size_t k = 0; k < sec_n; k++) {
            LumenVal sk = lumen_str_new(sec[k]);
            LumenVal nxt = lumen_map_get(cur, sk);
            if (!lumen_is_ptr(nxt) || obj_kind(nxt) != OBJ_MAP) {
                nxt = lumen_map_new();
                lumen_map_set(cur, sk, nxt);
            }
            cur = nxt;
        }
        lumen_map_set(cur, lumen_str_new_len(kp, kl), l2_parse_scalar(vp, vl));
    }
    for (size_t k = 0; k < sec_n; k++) free(sec[k]);
    free(sec);
    return root;
}

typedef struct { const char *p; size_t n; } L2Line;
static size_t l2_yaml_indent(L2Line l) {
    size_t i = 0;
    while (i < l.n && l.p[i] == ' ') i++;
    return i;
}
static int l2_line_blank(L2Line l) {
    for (size_t i = 0; i < l.n; i++) if (!l2_is_ws(l.p[i])) return 0;
    return 1;
}

static LumenVal l2_yaml_block(const L2Line *lines, size_t count, size_t *idx, size_t min_ind) {
    while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
    if (*idx >= count) return lumen_nil();
    size_t ind = l2_yaml_indent(lines[*idx]);
    if (ind < min_ind) return lumen_nil();
    const char *tp = lines[*idx].p + ind; size_t tn = lines[*idx].n - ind;
    if ((tn >= 2 && tp[0] == '-' && tp[1] == ' ') || (tn == 1 && tp[0] == '-')) {
        LumenVal arr = lumen_list_new(0);
        while (*idx < count) {
            while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
            if (*idx >= count) break;
            size_t ci = l2_yaml_indent(lines[*idx]);
            if (ci != ind) break;
            const char *cp = lines[*idx].p + ci; size_t cn = lines[*idx].n - ci;
            if (!((cn >= 2 && cp[0] == '-' && cp[1] == ' ') || (cn == 1 && cp[0] == '-'))) break;
            const char *rp = (cn == 1) ? "" : (cp + 2); size_t rn = (cn == 1) ? 0 : (cn - 2);
            l2_trim(&rp, &rn);
            (*idx)++;
            if (rn == 0) {
                lumen_list_push(arr, l2_yaml_block(lines, count, idx, ind + 1));
            } else {
                const char *colon = (const char *)memchr(rp, ':', rn);
                if (colon && !(rp[0] == '"' || rp[0] == '\'')) {
                    LumenVal m = lumen_map_new();
                    const char *kp = rp; size_t kl = (size_t)(colon - rp);
                    l2_trim_quotes(&kp, &kl);
                    const char *vp = colon + 1; size_t vl = rn - (size_t)(colon + 1 - rp);
                    l2_trim(&vp, &vl);
                    lumen_map_set(m, lumen_str_new_len(kp, kl), vl == 0 ? l2_yaml_block(lines, count, idx, ind + 2) : l2_parse_scalar(vp, vl));
                    while (*idx < count) {
                        while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
                        if (*idx >= count) break;
                        size_t si = l2_yaml_indent(lines[*idx]);
                        if (si <= ind) break;
                        const char *sp = lines[*idx].p + si; size_t sn = lines[*idx].n - si;
                        l2_trim(&sp, &sn);
                        const char *sc = (const char *)memchr(sp, ':', sn);
                        if (!sc) break;
                        (*idx)++;
                        const char *sk = sp; size_t skl = (size_t)(sc - sp);
                        l2_trim_quotes(&sk, &skl);
                        const char *sv = sc + 1; size_t svl = sn - (size_t)(sc + 1 - sp);
                        l2_trim(&sv, &svl);
                        lumen_map_set(m, lumen_str_new_len(sk, skl), svl == 0 ? l2_yaml_block(lines, count, idx, si + 1) : l2_parse_scalar(sv, svl));
                    }
                    lumen_list_push(arr, m);
                } else {
                    lumen_list_push(arr, l2_parse_scalar(rp, rn));
                }
            }
        }
        return arr;
    }
    LumenVal map = lumen_map_new();
    size_t mlen = 0;
    while (*idx < count) {
        while (*idx < count && l2_line_blank(lines[*idx])) (*idx)++;
        if (*idx >= count) break;
        size_t ci = l2_yaml_indent(lines[*idx]);
        if (ci < ind) break;
        const char *cp = lines[*idx].p + ci; size_t cn = lines[*idx].n - ci;
        l2_trim(&cp, &cn);
        const char *colon = (const char *)memchr(cp, ':', cn);
        if (!colon) {
            if (mlen == 0) { (*idx)++; return l2_parse_scalar(cp, cn); }
            break;
        }
        (*idx)++;
        const char *kp = cp; size_t kl = (size_t)(colon - cp);
        l2_trim_quotes(&kp, &kl);
        const char *vp = colon + 1; size_t vl = cn - (size_t)(colon + 1 - cp);
        l2_trim(&vp, &vl);
        LumenVal val = (vl == 0) ? l2_yaml_block(lines, count, idx, ci + 1) : l2_parse_scalar(vp, vl);
        lumen_map_set(map, lumen_str_new_len(kp, kl), val);
        mlen++;
    }
    return map;
}

LumenVal lumen_encoding_yaml_parse(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    size_t cap = 16, cnt = 0, pos = 0;
    L2Line *lines = (L2Line *)rt_alloc(cap * sizeof(L2Line));
    while (pos < n) {
        size_t eol = pos;
        while (eol < n && src[eol] != '\n') eol++;
        size_t ln = eol - pos;
        if (ln > 0 && src[pos + ln - 1] == '\r') ln--;
        size_t cn = l2_strip_hash_comment(src + pos, ln);
        const char *tp = src + pos; size_t tn = cn;
        l2_trim(&tp, &tn);
        if (tn > 0 && !(tn == 3 && strncmp(tp, "---", 3) == 0)) {
            if (cnt == cap) { cap *= 2; lines = (L2Line *)rt_grow(lines, cap * sizeof(L2Line)); }
            lines[cnt].p = src + pos;
            lines[cnt].n = cn;
            cnt++;
        }
        pos = (eol < n) ? (eol + 1) : eol;
    }
    size_t idx = 0;
    LumenVal res = l2_yaml_block(lines, cnt, &idx, 0);
    free(lines);
    return res;
}

static void l2_xml_skip_ws(const char *s, size_t n, size_t *pos) {
    while (*pos < n) {
        while (*pos < n && l2_is_ws(s[*pos])) (*pos)++;
        if (*pos + 4 <= n && memcmp(s + *pos, "<!--", 4) == 0) {
            size_t j = *pos + 4;
            while (j + 3 <= n && memcmp(s + j, "-->", 3) != 0) j++;
            if (j + 3 <= n) { *pos = j + 3; continue; }
        }
        if (*pos + 2 <= n && memcmp(s + *pos, "<?", 2) == 0) {
            size_t j = *pos + 2;
            while (j + 2 <= n && memcmp(s + j, "?>", 2) != 0) j++;
            if (j + 2 <= n) { *pos = j + 2; continue; }
        }
        break;
    }
}

static LumenVal l2_parse_xml_elem(const char *s, size_t n, size_t *pos, int depth) {
    if (depth > 256) lumen_die("encoding.xml_parse: nested more than 256 deep");
    l2_xml_skip_ws(s, n, pos);
    if (*pos >= n || s[*pos] != '<') lumen_die("encoding.xml_parse: expected '<'");
    (*pos)++;
    size_t ts = *pos;
    while (*pos < n && !l2_is_ws(s[*pos]) && s[*pos] != '>' && s[*pos] != '/') (*pos)++;
    LumenVal tag = lumen_str_new_len(s + ts, *pos - ts);
    LumenVal attrs = lumen_map_new();
    for (;;) {
        while (*pos < n && l2_is_ws(s[*pos])) (*pos)++;
        if (*pos >= n) lumen_die("encoding.xml_parse: unexpected EOF");
        if (*pos + 2 <= n && s[*pos] == '/' && s[*pos + 1] == '>') {
            *pos += 2;
            LumenVal m = lumen_map_new();
            lumen_map_set(m, lumen_str_new("tag"), tag);
            lumen_map_set(m, lumen_str_new("attrs"), attrs);
            lumen_map_set(m, lumen_str_new("text"), lumen_str_new(""));
            lumen_map_set(m, lumen_str_new("children"), lumen_list_new(0));
            return m;
        }
        if (s[*pos] == '>') { (*pos)++; break; }
        size_t ks = *pos;
        while (*pos < n && s[*pos] != '=' && !l2_is_ws(s[*pos]) && s[*pos] != '>') (*pos)++;
        LumenVal k = lumen_str_new_len(s + ks, *pos - ks);
        while (*pos < n && (l2_is_ws(s[*pos]) || s[*pos] == '=')) (*pos)++;
        LumenVal v = lumen_str_new("");
        if (*pos < n && (s[*pos] == '"' || s[*pos] == '\'')) {
            char q = s[*pos]; (*pos)++;
            size_t vs = *pos;
            while (*pos < n && s[*pos] != q) (*pos)++;
            v = lumen_str_new_len(s + vs, *pos - vs);
            if (*pos < n) (*pos)++;
        }
        lumen_map_set(attrs, k, v);
    }
    JBuf txt; jb_init(&txt);
    LumenVal children = lumen_list_new(0);
    for (;;) {
        l2_xml_skip_ws(s, n, pos);
        if (*pos >= n) { rt_scratch_xfree(txt.p); lumen_die("encoding.xml_parse: unclosed element"); }
        if (*pos + 2 <= n && s[*pos] == '<' && s[*pos + 1] == '/') {
            *pos += 2;
            while (*pos < n && s[*pos] != '>') (*pos)++;
            if (*pos < n) (*pos)++;
            break;
        }
        if (s[*pos] == '<') {
            lumen_list_push(children, l2_parse_xml_elem(s, n, pos, depth + 1));
        } else {
            size_t cs = *pos;
            while (*pos < n && s[*pos] != '<') (*pos)++;
            const char *cp = s + cs; size_t cn = *pos - cs;
            l2_trim(&cp, &cn);
            if (cn > 0) {
                if (txt.len > 0) jb_putc(&txt, ' ');
                jb_put_mem(&txt, cp, cn);
            }
        }
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("tag"), tag);
    lumen_map_set(m, lumen_str_new("attrs"), attrs);
    lumen_map_set(m, lumen_str_new("text"), lumen_str_new_len(txt.p, txt.len));
    lumen_map_set(m, lumen_str_new("children"), children);
    rt_scratch_xfree(txt.p);
    return m;
}

LumenVal lumen_encoding_xml_parse(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    size_t pos = 0;
    return l2_parse_xml_elem(s, n, &pos, 0);
}
