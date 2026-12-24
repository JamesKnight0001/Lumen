/* Format specs, the part after `:` in f"{price:>10,.2f}":
   [[fill]align][sign][#][0][width][, or _][.precision][type], as in Python.
   compiler/src/builtins/format_spec.rs holds the same steps for `lumen run`.
   Width and precision count characters, and a string keeps its bytes. */

#define FMT_MAX_DIGITS 100
#define FMT_MAX_WIDTH ((size_t)1 << 20)

typedef struct {
    const char *fill;
    size_t fill_len;
    char align, sign, group, kind;
    int prefix, has_precision;
    size_t width, precision;
    const char *unknown; /* what is left behind a wrong or missing type, or NULL */
} FmtSpec;

static int fmt_is_align(const char *s, size_t len, size_t i) {
    return i < len && (s[i] == '<' || s[i] == '>' || s[i] == '^' || s[i] == '=');
}

static size_t fmt_number(const char *s, size_t len, size_t *i) {
    size_t n = 0;
    while (*i < len && s[*i] >= '0' && s[*i] <= '9') {
        n = n * 10 + (size_t)(s[(*i)++] - '0');
        if (n > FMT_MAX_WIDTH) n = FMT_MAX_WIDTH + 1;
    }
    return n;
}

static FmtSpec fmt_parse(const char *s, size_t len) {
    FmtSpec f = {" ", 1, 0, '-', 0, 0, 0, 0, 0, 0, NULL};
    size_t i = 0, first = len > 0;
    int own_fill = 0;
    while (first < len && ((unsigned char)s[first] & 0xC0) == 0x80) first++;
    if (first > 0 && fmt_is_align(s, len, first)) {
        f.fill = s;
        f.fill_len = first;
        f.align = s[first];
        own_fill = 1;
        i = first + 1;
    } else if (fmt_is_align(s, len, 0)) {
        f.align = s[0];
        i = 1;
    }
    if (i < len && (s[i] == '+' || s[i] == '-' || s[i] == ' ')) f.sign = s[i++];
    if (i < len && s[i] == '#') f.prefix = 1, i++;
    if (i < len && s[i] == '0') {
        if (!own_fill) f.fill = "0";
        if (!f.align) f.align = '=';
        i++;
    }
    f.width = fmt_number(s, len, &i);
    if (i < len && (s[i] == ',' || s[i] == '_')) f.group = s[i++];
    if (i + 1 < len && s[i] == '.' && s[i + 1] >= '0' && s[i + 1] <= '9') {
        i++;
        f.has_precision = 1;
        f.precision = fmt_number(s, len, &i);
    }
    if (i < len) f.kind = s[i];
    if (i < len && (i + 1 < len || !strchr("dboxXeEfFgG%s", s[i]))) f.unknown = s + i;
    return f;
}

/* What a type asks for. */
enum { FMT_ANY, FMT_DECIMAL, FMT_BITS, FMT_FIXED, FMT_EXPONENT, FMT_GENERAL };

static int fmt_class(char kind) {
    switch (kind) {
    case 'd': return FMT_DECIMAL;
    case 'x': case 'X': case 'o': case 'b': return FMT_BITS;
    case 'f': case 'F': case '%': return FMT_FIXED;
    case 'e': case 'E': return FMT_EXPONENT;
    case 'g': case 'G': return FMT_GENERAL;
    default: return FMT_ANY;
    }
}

/* The exponent of a "%e" text, which it cuts off. */
static int fmt_cut_exponent(char *text) {
    char *e = strchr(text, 'e');
    if (!e) return 0;
    *e = '\0';
    return atoi(e + 1);
}

/* Two digits of exponent or more: some C libraries always print three. */
static void fmt_add_exponent(char *text, size_t size, int exponent) {
    size_t n = strlen(text);
    snprintf(text + n, size - n, "e%c%02d", exponent < 0 ? '-' : '+', abs(exponent));
}

static void fmt_cut_zeros(char *text) {
    if (!strchr(text, '.')) return;
    size_t n = strlen(text);
    while (text[n - 1] == '0') n--;
    if (text[n - 1] == '.') n--;
    text[n] = '\0';
}

/* The text of a number with its sign, and what `#` puts in front of it. */
static const char *fmt_number_text(LumenVal val, const FmtSpec *f, char *out, size_t size) {
    char kind = f->kind;
    int class = fmt_class(kind);
    int whole = !is_double(val);
    int64_t n = whole ? (is_int(val) ? lumen_to_int(val) : val == lumen_true())
                      : lumen_double_to_i64_sat(lumen_to_double(val));
    double x = whole ? (double)n : lumen_to_double(val);
    int precision = f->has_precision ? (int)f->precision : 6;
    if (precision > FMT_MAX_DIGITS) precision = FMT_MAX_DIGITS;
    if (kind == 'd') {
        snprintf(out, size, "%lld", (long long)n);
    } else if (kind == 'x' || kind == 'X') {
        snprintf(out, size, kind == 'x' ? "%llx" : "%llX", (unsigned long long)n);
        return kind == 'x' ? "0x" : "0X";
    } else if (kind == 'o') {
        snprintf(out, size, "%llo", (unsigned long long)n);
        return "0o";
    } else if (kind == 'b') {
        uint64_t bits = (uint64_t)n;
        int count = 1;
        while (count < 64 && bits >> count) count++;
        for (int i = 0; i < count; i++) out[i] = (char)('0' + (bits >> (count - 1 - i) & 1));
        out[count] = '\0';
        return "0b";
    } else if (class == FMT_ANY && !f->has_precision) {
        LumenStr *shown = (LumenStr *)unbox_ptr(lumen_to_str(val));
        size_t len = shown->len < size ? shown->len : size - 1;
        memcpy(out, shown->data, len);
        out[len] = '\0';
    } else if (!isfinite(x)) {
        snprintf(out, size, "%s%s", x != x ? "NaN" : x < 0 ? "-inf" : "inf", kind == '%' ? "%" : "");
    } else if (class == FMT_EXPONENT || class == FMT_GENERAL) {
        int general = class == FMT_GENERAL;
        if (general) precision = precision > 0 ? precision - 1 : 0;
        snprintf(out, size, "%.*e", precision, x);
        int exponent = fmt_cut_exponent(out);
        if (general && exponent >= -4 && exponent <= precision) {
            snprintf(out, size, "%.*f", precision - exponent, x);
            fmt_cut_zeros(out);
        } else {
            if (general) fmt_cut_zeros(out);
            fmt_add_exponent(out, size, exponent);
        }
        if (kind == 'E' || kind == 'G')
            for (char *c = out; *c; c++) if (*c == 'e') *c = 'E';
    } else if (kind == '%') {
        double percent = x * 100.0;
        if (isfinite(percent)) snprintf(out, size, "%.*f%%", precision, percent);
        else snprintf(out, size, "%s", percent < 0 ? "-inf%" : "inf%");
    } else {
        snprintf(out, size, "%.*f", precision, x);
    }
    return "";
}

/* `digits` with a separator between groups of the digits before the point.
   Zeros in front, up to `width` characters in all, get separators too. */
static char *fmt_group(const char *digits, char separator, size_t group_size, size_t width) {
    size_t len = strlen(digits), whole = 0;
    if (group_size == 4) whole = len;
    else while (digits[whole] >= '0' && digits[whole] <= '9') whole++;
    size_t rest = len - whole;
    width = width > rest ? width - rest : 0;
    size_t size = 2 * ((whole > width ? whole : width) + group_size) + rest + 1;
    char *out = (char *)rt_alloc(size), *p = out + size - 1 - rest;
    memcpy(p, digits + whole, rest + 1);
    size_t left = whole;
    while (whole > 0) {
        size_t group = left > width ? left : width;
        if (group < 1) group = 1;
        if (group > group_size) group = group_size;
        for (size_t i = 0; i < group; i++) *--p = left > 0 ? digits[--left] : '0';
        width -= width < group ? width : group;
        if (left == 0 && width == 0) break;
        if (width > 0) width--;
        *--p = separator;
    }
    memmove(out, p, strlen(p) + 1);
    return out;
}

static size_t fmt_characters(const char *s, size_t len) {
    size_t n = 0;
    for (size_t i = 0; i < len; i++) n += ((unsigned char)s[i] & 0xC0) != 0x80;
    return n;
}

static char *fmt_fill(char *p, const FmtSpec *f, size_t count) {
    for (size_t i = 0; i < count; i++, p += f->fill_len) memcpy(p, f->fill, f->fill_len);
    return p;
}

LumenVal lumen_fmt_spec(LumenVal val, LumenVal spec_v) {
    LumenStr *text = (LumenStr *)unbox_ptr(spec_v);
    FmtSpec f = fmt_parse(text->data, text->len);
    char message[256];
    if (f.unknown) {
        snprintf(message, sizeof message, "format '%.60s': '%.60s' is not a type; use one of d b o x X e E f F g G %% s",
                 text->data, f.unknown);
        lumen_die(message);
    }
    if (f.width > FMT_MAX_WIDTH) {
        snprintf(message, sizeof message, "format '%.60s': the width can be at most %zu", text->data, FMT_MAX_WIDTH);
        lumen_die(message);
    }
    int needs_number = fmt_class(f.kind) != FMT_ANY;
    int is_number = is_int(val) || is_double(val);
    if (needs_number && !is_number && val != lumen_true() && val != lumen_false()) {
        snprintf(message, sizeof message, "format '%.60s' needs a number", text->data);
        lumen_die(message);
    }
    if (is_double(val) && (fmt_class(f.kind) == FMT_DECIMAL || fmt_class(f.kind) == FMT_BITS)) {
        snprintf(message, sizeof message, "format '%.60s' needs a whole number; use int(x), or .0f to round", text->data);
        lumen_die(message);
    }

    /* What stands in front of the padding of `=`, and what comes after it. */
    char front[4] = "", number[512];
    const char *body;
    size_t body_len;
    char *grouped = NULL;
    if (is_number || needs_number) {
        const char *prefix = fmt_number_text(val, &f, number, sizeof number);
        body = number;
        size_t n = 0;
        if (*body == '-') front[n++] = '-', body++;
        else if (f.sign != '-') front[n++] = f.sign;
        if (f.prefix) strcpy(front + n, prefix);
        if (f.group) {
            int zeros = f.align == '=' && f.fill_len == 1 && *f.fill == '0';
            size_t used = strlen(front), width = zeros && f.width > used ? f.width - used : 0;
            grouped = fmt_group(body, f.group, fmt_class(f.kind) == FMT_BITS ? 4 : 3, width);
            body = grouped;
        }
        body_len = strlen(body);
    } else {
        LumenStr *shown = (LumenStr *)unbox_ptr(lumen_to_str(val));
        body = shown->data;
        body_len = shown->len;
        if (f.has_precision) {
            size_t end = 0, seen = 0;
            for (; end < body_len; end++)
                if (((unsigned char)body[end] & 0xC0) != 0x80 && seen++ == f.precision) break;
            body_len = end;
        }
        if (f.align == '=' && body_len > 0 && (*body == '-' || *body == '+')) {
            front[0] = *body++;
            body_len--;
        }
    }

    size_t front_len = strlen(front), used = front_len;
    if (f.width > 0) used += fmt_characters(body, body_len);
    size_t padding = f.width > used ? f.width - used : 0;
    if (padding == 0 && front_len <= 1 && !grouped && body == number + front_len) {
        if (front_len) number[0] = front[0];
        return lumen_str_new_len(number, front_len + body_len);
    }
    char align = f.align ? f.align : is_number || needs_number ? '>' : '<';
    size_t before = align == '^' ? padding / 2 : align == '<' || align == '=' ? 0 : padding;
    size_t between = align == '=' ? padding : 0;
    size_t total = front_len + body_len + padding * f.fill_len;
    char *out = (char *)rt_alloc(total + 1), *p = fmt_fill(out, &f, before);
    memcpy(p, front, front_len);
    p = fmt_fill(p + front_len, &f, between);
    memcpy(p, body, body_len);
    fmt_fill(p + body_len, &f, padding - before - between);
    LumenVal result = lumen_str_new_len(out, total);
    free(out);
    free(grouped);
    return result;
}
