
/* Raw bytes of a Lumen string value (LB-09): exact-length path for runtime
   helpers. FFI callers keep using lumen_cstr(), which stays NUL-terminated. */
static const char *str_bytes(LumenVal v, size_t *len_out) {
    LumenStr *s = as_str(v);
    *len_out = s->len;
    return s->data;
}

/* Raised in front of a read that no assignment has reached (src/unset.rs). */
LumenVal lumen_vars_unset(LumenVal name) {
    char msg[256];
    snprintf(msg, sizeof msg, "undefined variable: %s", ((LumenStr *)unbox_ptr(name))->data);
    lumen_die(msg);
    return lumen_nil();
}

LumenVal lumen_str_upper(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) if (rs->data[i] >= 'a' && rs->data[i] <= 'z') rs->data[i] -= 32;
    return r;
}
LumenVal lumen_str_lower(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) if (rs->data[i] >= 'A' && rs->data[i] <= 'Z') rs->data[i] += 32;
    return r;
}

static int is_wsch(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r';
}
LumenVal lumen_str_trim(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (a < b && is_wsch(s->data[a])) a++;
    while (b > a && is_wsch(s->data[b-1])) b--;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

LumenVal lumen_str_starts_with(LumenVal v, LumenVal pre) {
    LumenStr *s = as_str(v); LumenStr *p = str_arg(pre, "starts_with");
    if (p->len > s->len) return lumen_false();
    return lumen_bool(memcmp(s->data, p->data, p->len) == 0);
}

LumenVal lumen_str_ends_with(LumenVal v, LumenVal suf) {
    LumenStr *s = as_str(v); LumenStr *p = str_arg(suf, "ends_with");
    if (p->len > s->len) return lumen_false();
    return lumen_bool(memcmp(s->data + (s->len - p->len), p->data, p->len) == 0);
}
/* The names that Python has for the two above. */
LumenVal lumen_str_startswith(LumenVal v, LumenVal pre) {
    str_arg(pre, "startswith");
    return lumen_str_starts_with(v, pre);
}
LumenVal lumen_str_endswith(LumenVal v, LumenVal suf) {
    str_arg(suf, "endswith");
    return lumen_str_ends_with(v, suf);
}

int lumen_str_contains_b(LumenVal hay, LumenVal needle) {
    LumenStr *h = as_str(hay), *n = str_arg(needle, "contains");
    if (n->len == 0) return 1;
    return sfind(h->data, h->len, 0, n->data, n->len) != (size_t)-1;
}
LumenVal lumen_str_contains(LumenVal hay, LumenVal needle) {
    return lumen_bool(lumen_str_contains_b(hay, needle));
}

LumenVal lumen_str_split(LumenVal v, LumenVal sepv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = str_arg(sepv, "split");
    LumenVal out = lumen_list_new(4);
    if (sep->len == 0) {
        lumen_list_push(out, lumen_str_new_len(s->data, s->len));
        return out;
    }
    size_t start = 0;
    for (;;) {
        size_t p = sfind(s->data, s->len, start, sep->data, sep->len);
        if (p == (size_t)-1) break;
        lumen_list_push(out, lumen_str_new_len(s->data + start, p - start));
        start = p + sep->len;
    }
    lumen_list_push(out, lumen_str_new_len(s->data + start, s->len - start));
    return out;
}

/* ---- Text by characters ----
   The length of the UTF-8 character at the start of s[0..n], 0 if there is
   none there: a broken or too long form, a surrogate, or above U+10FFFF. */
static size_t utf8_char_len(const unsigned char *s, size_t n) {
    unsigned char c = s[0], low = 0x80, high = 0xbf;
    size_t len;
    if (c < 0x80) return 1;
    if (c >= 0xc2 && c <= 0xdf) len = 2;
    else if (c >= 0xe0 && c <= 0xef) {
        len = 3;
        if (c == 0xe0) low = 0xa0;
        if (c == 0xed) high = 0x9f;
    } else if (c >= 0xf0 && c <= 0xf4) {
        len = 4;
        if (c == 0xf0) low = 0x90;
        if (c == 0xf4) high = 0x8f;
    } else return 0;
    if (len > n || s[1] < low || s[1] > high) return 0;
    for (size_t i = 2; i < len; i++)
        if ((s[i] & 0xc0) != 0x80) return 0;
    return len;
}

/* The characters of the string; a byte that belongs to none is one of its own. */
/* The code point of the character that `s` starts with, or -1. */
static int64_t first_codepoint(const LumenStr *s) {
    const unsigned char *p = (const unsigned char *)s->data;
    size_t n = s->len ? utf8_char_len(p, s->len) : 0;
    if (!n) return -1;
    uint32_t c = n == 1 ? p[0] : p[0] & (0x7f >> n);
    for (size_t i = 1; i < n; i++) c = (c << 6) | (p[i] & 63);
    return (int64_t)c;
}

static int is_codepoint(int64_t c) { return c >= 0 && c <= 0x10ffff && !(c >= 0xd800 && c <= 0xdfff); }

static LumenVal str_of_codepoint(uint32_t c) {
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

/* The code point of the first character. A string that starts with another byte,
   such as `s[i]` inside a character, gives that byte; "" gives 0. */
LumenVal lumen_ord(LumenVal v) {
    if (!is_str(v)) lumen_die("ord() takes a string");
    LumenStr *s = as_str(v);
    int64_t c = first_codepoint(s);
    if (c < 0) c = s->len ? (unsigned char)s->data[0] : 0;
    return lumen_from_int(c);
}
LumenVal lumen_chr(LumenVal v) {
    int64_t c = lumen_require_int(v, "chr() takes an int");
    if (!is_codepoint(c)) {
        char msg[128];
        snprintf(msg, sizeof msg, "chr(%lld): not a code point; give 0 to 0x10FFFF, outside 0xD800 to 0xDFFF", (long long)c);
        lumen_die(msg);
    }
    return str_of_codepoint((uint32_t)c);
}
LumenVal lumen_byte(LumenVal v) {
    int64_t n = lumen_require_int(v, "byte() takes an int");
    if (n < 0 || n > 255) {
        char msg[128];
        snprintf(msg, sizeof msg, "byte(%lld): give 0 to 255, or use chr(n) for a character", (long long)n);
        lumen_die(msg);
    }
    char b = (char)(unsigned char)n;
    return lumen_str_new_len(&b, 1);
}

LumenVal lumen_str_chars(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal out = lumen_list_new(4);
    for (size_t at = 0; at < s->len;) {
        size_t n = utf8_char_len((const unsigned char *)s->data + at, s->len - at);
        if (!n) n = 1;
        lumen_list_push(out, lumen_str_new_len(s->data + at, n));
        at += n;
    }
    return out;
}

LumenVal lumen_str_char_count(LumenVal v) {
    LumenStr *s = as_str(v);
    int64_t count = 0;
    for (size_t at = 0; at < s->len; count++) {
        size_t n = utf8_char_len((const unsigned char *)s->data + at, s->len - at);
        at += n ? n : 1;
    }
    return lumen_from_int(count);
}

/* ---- Python's line, split and partition methods ---- */
static void push_part(LumenVal out, const char *p, size_t n) {
    lumen_list_push(out, lumen_str_new_len(p, n));
}

/* The length of the line break at s[0], 0 if there is none. */
static size_t line_break(const unsigned char *s, size_t n) {
    unsigned char c = s[0];
    if (c == '\r') return n > 1 && s[1] == '\n' ? 2 : 1;
    if (c == '\n' || c == 0x0b || c == 0x0c || (c >= 0x1c && c <= 0x1e)) return 1;
    if (c == 0xc2 && n > 1 && s[1] == 0x85) return 2;
    if (c == 0xe2 && n > 2 && s[1] == 0x80 && (s[2] == 0xa8 || s[2] == 0xa9)) return 3;
    return 0;
}

LumenVal lumen_str_splitlines(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal out = lumen_list_new(4);
    size_t start = 0, at = 0;
    while (at < s->len) {
        size_t n = line_break((const unsigned char *)s->data + at, s->len - at);
        if (!n) { at++; continue; }
        push_part(out, s->data + start, at - start);
        at += n;
        start = at;
    }
    if (start < s->len) push_part(out, s->data + start, s->len - start);
    return out;
}

void lumen_list_reverse(LumenVal lst);

/* At most `max` cuts; a negative `max` is no limit. */
LumenVal lumen_str_split_max(LumenVal v, LumenVal sepv, LumenVal maxv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = str_arg(sepv, "split");
    (void)int_arg(maxv, "split");
    int64_t left = lumen_to_int(maxv);
    LumenVal out = lumen_list_new(4);
    size_t start = 0;
    while (sep->len && left != 0) {
        size_t p = sfind(s->data, s->len, start, sep->data, sep->len);
        if (p == (size_t)-1) break;
        push_part(out, s->data + start, p - start);
        start = p + sep->len;
        if (left > 0) left--;
    }
    push_part(out, s->data + start, s->len - start);
    return out;
}

/* Where `sep`, which is not empty, last starts before `end`; -1 if nowhere. */
static size_t sfind_last(const char *s, size_t end, const char *sep, size_t n) {
    for (size_t at = end; at >= n; at--)
        if (memcmp(s + at - n, sep, n) == 0) return at - n;
    return (size_t)-1;
}

LumenVal lumen_str_rsplit_max(LumenVal v, LumenVal sepv, LumenVal maxv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = str_arg(sepv, "rsplit");
    (void)int_arg(maxv, "rsplit");
    int64_t left = lumen_to_int(maxv);
    LumenVal out = lumen_list_new(4);
    size_t end = s->len;
    while (sep->len && left != 0) {
        size_t p = sfind_last(s->data, end, sep->data, sep->len);
        if (p == (size_t)-1) break;
        push_part(out, s->data + p + sep->len, end - p - sep->len);
        end = p;
        if (left > 0) left--;
    }
    push_part(out, s->data, end);
    lumen_list_reverse(out);
    return out;
}

LumenVal lumen_str_rsplit(LumenVal v, LumenVal sepv) {
    return lumen_str_rsplit_max(v, sepv, lumen_from_int(-1));
}

static LumenVal partition_at(LumenStr *s, LumenStr *sep, size_t p, int last) {
    LumenVal out = lumen_list_new(3);
    if (p == (size_t)-1) {
        push_part(out, s->data, last ? 0 : s->len);
        push_part(out, s->data, 0);
        push_part(out, s->data, last ? s->len : 0);
    } else {
        push_part(out, s->data, p);
        push_part(out, sep->data, sep->len);
        push_part(out, s->data + p + sep->len, s->len - p - sep->len);
    }
    return out;
}

LumenVal lumen_str_partition(LumenVal v, LumenVal sepv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = str_arg(sepv, "partition");
    if (!sep->len) lumen_die("partition: the separator is empty; give at least one character");
    return partition_at(s, sep, sfind(s->data, s->len, 0, sep->data, sep->len), 0);
}

LumenVal lumen_str_rpartition(LumenVal v, LumenVal sepv) {
    LumenStr *s = as_str(v);
    LumenStr *sep = str_arg(sepv, "rpartition");
    if (!sep->len) lumen_die("rpartition: the separator is empty; give at least one character");
    return partition_at(s, sep, sfind_last(s->data, s->len, sep->data, sep->len), 1);
}

/* s.split() without a separator: the parts between runs of blanks. */
LumenVal lumen_str_words(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal out = lumen_list_new(4);
    for (size_t i = 0; i < s->len;) {
        size_t start = i;
        while (i < s->len && !is_wsch(s->data[i])) i++;
        if (i > start) lumen_list_push(out, lumen_str_new_len(s->data + start, i - start));
        else i++;
    }
    return out;
}

LumenVal lumen_str_find(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = str_arg(subv, "find");
    if (sub->len == 0) return lumen_from_int(0);
    size_t p = sfind(s->data, s->len, 0, sub->data, sub->len);
    if (p == (size_t)-1) return lumen_from_int(-1);
    return lumen_from_int((int64_t)p);
}

/* s.find(sub, start): Python's rules on byte indexes (see str_find_from in
 * interp.rs). A negative start counts from the end; past the end finds
 * nothing; an empty sub is found at the clamped start. */
LumenVal lumen_str_find_from(LumenVal v, LumenVal subv, LumenVal startv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = str_arg(subv, "find");
    (void)int_arg(startv, "find");
    int64_t len = (int64_t)s->len, st = lumen_to_int(startv);
    if (st < 0) { st += len; if (st < 0) st = 0; }
    if (st > len) return lumen_from_int(-1);
    if (sub->len == 0) return lumen_from_int(st);
    size_t p = sfind(s->data, s->len, (size_t)st, sub->data, sub->len);
    if (p == (size_t)-1) return lumen_from_int(-1);
    return lumen_from_int((int64_t)p);
}

LumenVal lumen_str_lstrip(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (a < b && is_wsch(s->data[a])) a++;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

LumenVal lumen_str_rstrip(LumenVal v) {
    LumenStr *s = as_str(v);
    size_t a = 0, b = s->len;
    while (b > a && is_wsch(s->data[b-1])) b--;
    LumenVal r = lumen_str_new_len(s->data + a, b - a);
    return r;
}

/* The size of the character of `set` that `s` starts (or ends) with, or 0. */
static size_t str_edge_char(const char *s, size_t len, const LumenStr *set, int at_end) {
    for (size_t i = 0, n; i < set->len; i += n) {
        n = utf8_char_len((const unsigned char *)set->data + i, set->len - i);
        if (!n) n = 1;
        if (n <= len && !memcmp(at_end ? s + len - n : s, set->data + i, n)) return n;
    }
    return 0;
}
/* `s.strip(chars)`: `trim_of` in string_methods.rs does the same. */
static LumenVal str_trim_of(LumenVal v, LumenVal setv, int start, int end, const char *method) {
    LumenStr *s = as_str(v);
    LumenStr *set = str_arg(setv, method);
    size_t a = 0, b = s->len, n;
    while (start && (n = str_edge_char(s->data + a, b - a, set, 0))) a += n;
    while (end && (n = str_edge_char(s->data + a, b - a, set, 1))) b -= n;
    return lumen_str_new_len(s->data + a, b - a);
}
LumenVal lumen_str_trim_of(LumenVal v, LumenVal set) { return str_trim_of(v, set, 1, 1, "trim"); }
LumenVal lumen_str_strip_of(LumenVal v, LumenVal set) { return str_trim_of(v, set, 1, 1, "strip"); }
LumenVal lumen_str_lstrip_of(LumenVal v, LumenVal set) { return str_trim_of(v, set, 1, 0, "lstrip"); }
LumenVal lumen_str_rstrip_of(LumenVal v, LumenVal set) { return str_trim_of(v, set, 0, 1, "rstrip"); }

LumenVal lumen_str_replace(LumenVal v, LumenVal oldv, LumenVal newv) {
    LumenStr *s = as_str(v);
    LumenStr *o = str_arg(oldv, "replace");
    LumenStr *n = str_arg(newv, "replace");
    if (o->len == 0) return lumen_str_new_len(s->data, s->len);

    size_t count = 0;
    size_t pos = 0;
    for (;;) {
        size_t q = sfind(s->data, s->len, pos, o->data, o->len);
        if (q == (size_t)-1) break;
        count++;
        pos = q + o->len;
    }
    if (count == 0) return lumen_str_new_len(s->data, s->len);
    size_t total;
    if (n->len >= o->len) {
        size_t delta = n->len - o->len;
        size_t extra = lumen_size_mul(count, delta, "replacement too large");
        total = lumen_size_add(s->len, extra, "replacement too large");
    } else {
        size_t delta = o->len - n->len;
        size_t shrink = lumen_size_mul(count, delta, "replacement too large");
        if (shrink > s->len) lumen_die("replacement size underflow");
        total = s->len - shrink;
    }
    char *buf = xalloc(lumen_size_add(total, 1, "replacement too large"));
    size_t wpos = 0;
    size_t start = 0;
    for (;;) {
        size_t q = sfind(s->data, s->len, start, o->data, o->len);
        if (q == (size_t)-1) break;
        size_t seg = q - start;
        memcpy(buf + wpos, s->data + start, seg); wpos += seg;
        memcpy(buf + wpos, n->data, n->len); wpos += n->len;
        start = q + o->len;
    }

    size_t rest = s->len - start;
    memcpy(buf + wpos, s->data + start, rest); wpos += rest;
    LumenVal r = lumen_str_new_len(buf, wpos);
    xfree(buf);
    return r;
}

LumenVal lumen_str_repeat(LumenVal v, LumenVal nv) {
    LumenStr *s = as_str(v);
    int64_t n = int_arg(nv, "repeat");
    if (n < 0) n = 0;
    size_t count = (size_t)n;
    size_t total = lumen_size_mul(s->len, count, "repeated string too large");
    char *buf = xalloc_or_raise(lumen_size_add(total, 1, "repeated string too large"), "repeated string too large");
    if (s->len) for (size_t i = 0; i < count; i++) memcpy(buf + i * s->len, s->data, s->len);
    LumenVal r = lumen_str_new_len(buf, total);
    xfree(buf);
    return r;
}

LumenVal lumen_str_title(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    int at_word_start = 1;
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        int is_ws = is_wsch((char)b);
        if (at_word_start) {
            if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32);
        } else {
            if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32);
        }
        at_word_start = is_ws;
    }
    return r;
}

// Uppercase the first char, lowercase the rest (Python str.capitalize).
LumenVal lumen_str_capitalize(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        if (i == 0) { if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32); }
        else { if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32); }
    }
    return r;
}

// The ASCII classes of the characters of a string, one bit for each.
enum { CH_LOWER = 1, CH_UPPER = 2, CH_DIGIT = 4, CH_SPACE = 8, CH_OTHER = 16 };

static int str_classes(LumenVal v) {
    LumenStr *s = as_str(v);
    int seen = 0;
    for (size_t i = 0; i < s->len; i++) {
        unsigned char b = (unsigned char)s->data[i];
        seen |= b >= 'a' && b <= 'z' ? CH_LOWER : b >= 'A' && b <= 'Z' ? CH_UPPER : b >= '0' && b <= '9' ? CH_DIGIT
            : is_wsch(s->data[i]) ? CH_SPACE : CH_OTHER;
    }
    return seen;
}

// Some character, and none outside the classes `allowed` (Python str.isalpha).
static LumenVal only_classes(LumenVal v, int allowed) {
    int seen = str_classes(v);
    return lumen_bool(seen != 0 && (seen & ~allowed) == 0);
}

LumenVal lumen_str_isalnum(LumenVal v) { return only_classes(v, CH_LOWER | CH_UPPER | CH_DIGIT); }
LumenVal lumen_str_isalpha(LumenVal v) { return only_classes(v, CH_LOWER | CH_UPPER); }
LumenVal lumen_str_isdigit(LumenVal v) { return only_classes(v, CH_DIGIT); }
LumenVal lumen_str_isspace(LumenVal v) { return only_classes(v, CH_SPACE); }
LumenVal lumen_str_islower(LumenVal v) { return lumen_bool((str_classes(v) & (CH_LOWER | CH_UPPER)) == CH_LOWER); }
LumenVal lumen_str_isupper(LumenVal v) { return lumen_bool((str_classes(v) & (CH_LOWER | CH_UPPER)) == CH_UPPER); }

// Swap the case of every ASCII letter.
LumenVal lumen_str_swapcase(LumenVal v) {
    LumenStr *s = as_str(v);
    LumenVal r = lumen_str_new_len(s->data, s->len);
    LumenStr *rs = unbox_ptr(r);
    for (size_t i = 0; i < rs->len; i++) {
        unsigned char b = (unsigned char)rs->data[i];
        if (b >= 'a' && b <= 'z') rs->data[i] = (char)(b - 32);
        else if (b >= 'A' && b <= 'Z') rs->data[i] = (char)(b + 32);
    }
    return r;
}

// Count non-overlapping occurrences of sub (Python str.count). Empty sub -> 0.
LumenVal lumen_str_count(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = str_arg(subv, "count");
    if (sub->len == 0) return lumen_from_int(0);
    int64_t n = 0;
    size_t pos = 0;
    for (;;) {
        size_t p = sfind(s->data, s->len, pos, sub->data, sub->len);
        if (p == (size_t)-1) break;
        n++;
        pos = p + sub->len;
    }
    return lumen_from_int(n);
}

// Last index of sub, or -1 (Python str.rfind). Empty sub -> length.
LumenVal lumen_str_rfind(LumenVal v, LumenVal subv) {
    LumenStr *s = as_str(v);
    LumenStr *sub = str_arg(subv, "rfind");
    if (sub->len == 0) return lumen_from_int((int64_t)s->len);
    if (sub->len > s->len) return lumen_from_int(-1);
    for (size_t i = s->len - sub->len;; i--) {
        if (memcmp(s->data + i, sub->data, sub->len) == 0) return lumen_from_int((int64_t)i);
        if (i == 0) break;
    }
    return lumen_from_int(-1);
}

// Pad with c on the given side(s) to reach width. side: 0=left(rjust), 1=right
// (ljust), 2=center. Shared backend for ljust/rjust/center/zfill.
static LumenVal str_pad(LumenStr *s, int64_t width, char c, int side) {
    if (width < 0) width = 0;
    size_t w = (size_t)width;
    if (w <= s->len) return lumen_str_new_len(s->data, s->len);
    size_t pad = w - s->len;
    char *buf = xalloc_or_raise(w + 1, "padded string too large");
    size_t left = side == 2 ? pad / 2 : (side == 0 ? pad : 0);
    size_t right = pad - left;
    memset(buf, c, left);
    memcpy(buf + left, s->data, s->len);
    memset(buf + left + s->len, c, right);
    LumenVal r = lumen_str_new_len(buf, w);
    xfree(buf);
    return r;
}
LumenVal lumen_str_ljust(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), int_arg(wv, "ljust"), ' ', 1);
}
LumenVal lumen_str_rjust(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), int_arg(wv, "rjust"), ' ', 0);
}
LumenVal lumen_str_center(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), int_arg(wv, "center"), ' ', 2);
}
LumenVal lumen_str_zfill(LumenVal v, LumenVal wv) {
    return str_pad(as_str(v), int_arg(wv, "zfill"), '0', 0);
}

LumenVal lumen_str_join(LumenVal sepv, LumenVal lst) {
    LumenStr *sep = as_str(sepv);
    LumenList *l = list_steady(lst);
    /* Other values join as `str` shows them. `__str__` may collect garbage. */
    volatile LumenVal texts = 0, from = box_ptr(l);
    for (size_t i = 0; i < l->len; i++) {
        if (obj_kind(l->items[i]) == OBJ_STR) continue;
        texts = lumen_list_new((int64_t)l->len);
        for (i = 0; i < l->len; i++) lumen_list_push(texts, lumen_to_str(l->items[i]));
        l = unbox_ptr(texts);
        break;
    }
    (void)from;
    size_t total = 0;
    for (size_t i = 0; i < l->len; i++) {
        LumenVal item = l->items[i];
        if (!is_str(item)) {
            char msg[160];
            snprintf(msg, sizeof msg, "join() needs strings, not %.80s; convert the items, as in [str(x) for x in xs]",
                     lumen_kind_name(item));
            lumen_die(msg);
        }
        LumenStr *e = as_str(item);
        total = lumen_size_add(total, e->len, "joined string too large");
        /* sep goes between elements, not after the last; the old loop added
           sep->len on every element and over-allocated by one separator. */
        if (i + 1 < l->len) total = lumen_size_add(total, sep->len, "joined string too large");
    }
    char *buf = xalloc(lumen_size_add(total, 1, "joined string too large"));
    buf[0] = 0;
    size_t pos = 0;
    for (size_t i = 0; i < l->len; i++) {
        if (i) { memcpy(buf + pos, sep->data, sep->len); pos += sep->len; }
        LumenStr *e = as_str(l->items[i]);
        memcpy(buf + pos, e->data, e->len); pos += e->len;
    }
    buf[pos] = 0;
    LumenVal r = lumen_str_new_len(buf, pos);
    xfree(buf);
    return r;
}

LumenVal lumen_list_contains(LumenVal lst, LumenVal v) {
    LumenList *l = list_steady(lst);
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) return lumen_true();
    return lumen_false();
}

LumenVal lumen_list_index(LumenVal lst, LumenVal v) {
    LumenList *l = list_steady(lst);
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) return lumen_from_int((int64_t)i);
    return lumen_from_int(-1);
}

LumenVal lumen_list_count(LumenVal lst, LumenVal v) {
    // count() is overloaded: substring count on a string, element count on a list.
    // The compiled backends can't see the receiver type, so we dispatch here.
    if (lumen_is_ptr(lst) && ((LumenObj *)unbox_ptr(lst))->kind == OBJ_STR) {
        return lumen_str_count(lst, v);
    }
    LumenList *l = list_steady(lst);
    int64_t n = 0;
    for (size_t i = 0; i < l->len; i++) if (vals_eq(l->items[i], v)) n++;
    return lumen_from_int(n);
}

static int obj_kind(LumenVal v) {
    if (lumen_is_ptr(v)) return ((LumenObj *)unbox_ptr(v))->kind;
    return -1;
}

LumenVal lumen_map_has(LumenVal mv, LumenVal key);
static int loop_contains(LumenVal value, LumenVal target);
LumenVal lumen_contains(LumenVal recv, LumenVal needle) {
    if (obj_kind(recv) == OBJ_LIST) return lumen_list_contains(recv, needle);
    if (obj_kind(recv) == OBJ_MAP) return lumen_map_has(recv, needle);
    if (obj_kind(recv) == OBJ_STRUCT) {
        void *fn = lumen_find_op(recv, LUMEN_OP_CONTAINS);
        if (fn) return lumen_bool(lumen_truthy(run2(fn, recv, needle)));
        return lumen_bool(loop_contains(recv, needle));
    }
    if (obj_kind(recv) != OBJ_STR) lumen_die("'in' requires a list, map, or string on the right");
    return lumen_str_contains(recv, needle);
}
/* `x in container`, whose errors are not those of the method `contains`. */
static LumenVal is_in(LumenVal x, LumenVal container) {
    if (obj_kind(container) == OBJ_STR && obj_kind(x) != OBJ_STR)
        lumen_die("'in' on a string requires a string on the left");
    return lumen_contains(container, x);
}

LumenVal lumen_in(LumenVal x, LumenVal container) {
    return is_in(x, container);
}
LumenVal lumen_not_in(LumenVal x, LumenVal container) {
    return lumen_bool(!lumen_truthy(is_in(x, container)));
}

LumenVal lumen_join(LumenVal recv, LumenVal arg) {
    if (obj_kind(recv) == OBJ_STR && obj_kind(arg) == OBJ_LIST)
        return lumen_str_join(recv, arg);
    if (obj_kind(recv) == OBJ_LIST && obj_kind(arg) == OBJ_STR)
        return lumen_str_join(arg, recv);
    die_argument("join", obj_kind(recv) == OBJ_LIST ? "a string" : "a list", arg);
}

LumenVal lumen_map_new(void) {
    LumenMap *m = xalloc(sizeof(LumenMap));
    gc_register(m);
    m->kind = OBJ_MAP;
    m->rc = 1;
    m->state = 0;
    m->len = 0;
    m->used = 0;
    m->cap = 4;
    m->entries = xalloc(m->cap * sizeof(LumenMapEntry));
    m->idx_cap = 8;
    m->buckets = xalloc(m->idx_cap * sizeof(LumenMapBucket));
    return box_ptr(m);
}
// Arena variant: all buffers bump-allocated, not GC-tracked, freed by frame reset.
LumenVal lumen_map_new_arena(void) {
    if (!arena_enabled) return lumen_map_new();
    LumenMap *m = arena_alloc(sizeof(LumenMap));
    arena_track(m);
    m->kind = OBJ_MAP;
    m->rc = ARENA_RC;
    m->state = 0;
    m->len = 0;
    m->used = 0;
    m->cap = 4;
    m->entries = arena_alloc(m->cap * sizeof(LumenMapEntry));
    m->idx_cap = 8;
    m->buckets = arena_alloc(m->idx_cap * sizeof(LumenMapBucket));
    return box_ptr(m);
}

static LumenMap *as_map(LumenVal v) {
    if (obj_kind(v) == OBJ_MAP) return (LumenMap *)unbox_ptr(v);
    lumen_die("expected a map");
}
