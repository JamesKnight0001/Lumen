/* ---- json.parse and json.parse_result ------------------------------------
 * The same rules as json_val in builtins.rs, down to the place of an error.
 * The input can hold any byte and is never read at or after `end`. */
typedef struct { const char *s, *end; int ok, deep; } JP; /* deep: only nested too deep */

/* The next byte, or -1 at the end. */
static int jp_peek(const JP *p) { return p->s < p->end ? (unsigned char)*p->s : -1; }
static LumenVal jp_fail(JP *p) { p->ok = 0; return lumen_nil(); }
static void jp_ws(JP *p) {
    int c;
    while ((c = jp_peek(p)) == ' ' || c == '\t' || c == '\n' || c == '\r') p->s++;
}

static void jp_put_utf8(JBuf *b, unsigned cp) {
    if (cp >= 0xD800 && cp <= 0xDFFF) cp = 0xFFFD; /* half a pair */
    if (cp < 0x80) {
        jb_putc(b, (char)cp);
    } else if (cp < 0x800) {
        jb_putc(b, (char)(0xC0 | (cp >> 6)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        jb_putc(b, (char)(0xE0 | (cp >> 12)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else {
        jb_putc(b, (char)(0xF0 | (cp >> 18)));
        jb_putc(b, (char)(0x80 | ((cp >> 12) & 0x3F)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    }
}

/* Four hex digits at `s`, or -1. */
static int jp_hex4(const JP *p, const char *s) {
    int v = 0;
    if (p->end - s < 4) return -1;
    for (int i = 0; i < 4; i++) {
        char c = s[i];
        int d = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
        if (d < 0) return -1;
        v = v * 16 + d;
    }
    return v;
}

static LumenVal jp_string(JP *p) {
    p->s++;
    const char *run = p->s;
    while (p->s < p->end && *p->s != '"' && *p->s != '\\') p->s++;
    if (jp_peek(p) == '"') return lumen_str_new_len(run, (size_t)(p->s++ - run));
    JBuf b; jb_init(&b);
    for (;;) {
        for (; run < p->s; run++) jb_putc(&b, *run);
        int c = jp_peek(p);
        if (c < 0) goto fail;
        p->s++;
        if (c == '"') break;
        int e = jp_peek(p);
        if (e < 0) goto fail;
        p->s++;
        switch (e) {
            case 'n': jb_putc(&b, '\n'); break;
            case 't': jb_putc(&b, '\t'); break;
            case 'r': jb_putc(&b, '\r'); break;
            case 'b': jb_putc(&b, '\b'); break;
            case 'f': jb_putc(&b, '\f'); break;
            case 'u': {
                int cp = jp_hex4(p, p->s);
                if (cp < 0) goto fail;
                p->s += 4;
                if (cp >= 0xD800 && cp <= 0xDBFF && p->end - p->s >= 6 && p->s[0] == '\\' && p->s[1] == 'u') {
                    int lo = jp_hex4(p, p->s + 2);
                    if (lo >= 0xDC00 && lo <= 0xDFFF) {
                        p->s += 6;
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                    }
                }
                jp_put_utf8(&b, (unsigned)cp);
                break;
            }
            default: jb_putc(&b, (char)e); break; /* also \" \\ and \/ */
        }
        run = p->s;
        while (p->s < p->end && *p->s != '"' && *p->s != '\\') p->s++;
    }
    LumenVal s = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p);
    return s;
fail:
    rt_scratch_xfree(b.p);
    return jp_fail(p);
}

static void jp_digits(JP *p) {
    int c;
    while ((c = jp_peek(p)) >= '0' && c <= '9') p->s++;
}

static LumenVal jp_number(JP *p) {
    const char *start = p->s;
    int is_float = 0, c;
    if (jp_peek(p) == '-') p->s++;
    jp_digits(p);
    if (jp_peek(p) == '.') { is_float = 1; p->s++; jp_digits(p); }
    if ((c = jp_peek(p)) == 'e' || c == 'E') {
        is_float = 1; p->s++;
        if ((c = jp_peek(p)) == '+' || c == '-') p->s++;
        jp_digits(p);
    }
    /* A copy that ends in a zero byte, for strtoll and strtod. */
    size_t n = (size_t)(p->s - start);
    char small[64], *text = n < sizeof small ? small : (char *)rt_scratch_add_counted(xalloc(n + 1)), *stop;
    memcpy(text, start, n); text[n] = 0;
    LumenVal v;
    errno = 0;
    long long whole = is_float ? 0 : strtoll(text, &stop, 10);
    if (!is_float && errno == 0) v = lumen_from_int((int64_t)whole);
    else v = lumen_from_double(strtod(text, &stop)); /* also an integer that is too large */
    int all = n > 0 && stop == text + n;
    if (text != small) rt_scratch_xfree(text);
    return all ? v : jp_fail(p);
}

static LumenVal jp_value(JP *p, int depth);

static LumenVal jp_array(JP *p, int depth) {
    p->s++;
    LumenVal list = lumen_list_new(4);
    jp_ws(p);
    if (jp_peek(p) == ']') { p->s++; return list; }
    for (;;) {
        LumenVal el = jp_value(p, depth);
        if (!p->ok) return el;
        lumen_list_push(list, el);
        jp_ws(p);
        int c = jp_peek(p);
        if (c != ',' && c != ']') return jp_fail(p);
        p->s++;
        if (c == ']') return list;
    }
}

static LumenVal jp_object(JP *p, int depth) {
    p->s++;
    LumenVal map = lumen_map_new();
    jp_ws(p);
    if (jp_peek(p) == '}') { p->s++; return map; }
    for (;;) {
        jp_ws(p);
        if (jp_peek(p) != '"') return jp_fail(p);
        LumenVal key = jp_string(p);
        if (!p->ok) return key;
        jp_ws(p);
        if (jp_peek(p) != ':') return jp_fail(p);
        p->s++;
        LumenVal val = jp_value(p, depth);
        if (!p->ok) return val;
        lumen_map_set(map, key, val);
        jp_ws(p);
        int c = jp_peek(p);
        if (c != ',' && c != '}') return jp_fail(p);
        p->s++;
        if (c == '}') return map;
    }
}

static int jp_word(JP *p, const char *word) {
    size_t n = strlen(word);
    if ((size_t)(p->end - p->s) < n || memcmp(p->s, word, n) != 0) return 0;
    p->s += n;
    return 1;
}

static LumenVal jp_value(JP *p, int depth) {
    jp_ws(p);
    int c = jp_peek(p);
    if (c == '"') return jp_string(p);
    if ((c == '{' || c == '[') && depth >= JSON_MAX_DEPTH) { p->deep = 1; return jp_fail(p); }
    if (c == '{') return jp_object(p, depth + 1);
    if (c == '[') return jp_array(p, depth + 1);
    if (c == '-' || (c >= '0' && c <= '9')) return jp_number(p);
    if (jp_word(p, "true")) return lumen_true();
    if (jp_word(p, "false")) return lumen_false();
    if (jp_word(p, "null")) return lumen_nil();
    return jp_fail(p);
}

/* One value and nothing after it. If p->ok is 0, p->s is where it went wrong. */
static LumenVal jp_document(JP *p) {
    LumenVal v = jp_value(p, 0);
    if (!p->ok) return v;
    jp_ws(p);
    return p->s == p->end ? v : jp_fail(p);
}

LumenVal lumen_json_parse(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    JP p = { src, src + n, 1, 0 };
    return jp_document(&p);
}

LumenVal lumen_json_parse_result(LumenVal sv) {
    size_t n = 0;
    const char *src = rt_str_ptr(sv, &n);
    JP p = { src, src + n, 1, 0 };
    LumenVal v = jp_document(&p);
    LumenVal m = lumen_map_new();
    if (p.ok) {
        lumen_map_set(m, lumen_str_new("ok"), lumen_true());
        lumen_map_set(m, lumen_str_new("value"), v);
        return m;
    }
    size_t line = 1, col = 1;
    for (const char *s = src; s < p.s; s++) {
        if (*s == '\n') { line++; col = 1; } else col++;
    }
    char msg[160];
    int c = jp_peek(&p);
    if (p.deep) snprintf(msg, sizeof msg, "line %zu, col %zu: nested more than %d deep", line, col, JSON_MAX_DEPTH);
    else if (c < 0) snprintf(msg, sizeof msg, "line %zu, col %zu: unexpected end of JSON", line, col);
    else if (c >= ' ' && c <= '~') snprintf(msg, sizeof msg, "line %zu, col %zu: unexpected byte '%c'", line, col, c);
    else snprintf(msg, sizeof msg, "line %zu, col %zu: unexpected byte 0x%02x", line, col, (unsigned)c);
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(msg));
    return m;
}
