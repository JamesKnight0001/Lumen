
/* ---- regex.* (Linear-time Pike VM matching regex_engine.rs) ------------- */

static uint8_t rx_tolower(uint8_t c) { return (c >= 'A' && c <= 'Z') ? (uint8_t)(c + 32) : c; }
static void jb_put_mem(JBuf *b, const char *s, size_t n) {
    for (size_t i = 0; i < n; i++) jb_putc(b, s[i]);
}

#define RX_MAX_CAPS 16
/* The largest number in {m,n}, and the most instructions a pattern may become:
   repeats inside repeats multiply. regex_engine.rs has the same limits. */
#define RX_MAX_REPEAT 1000
#define RX_TEXT_OF(n) #n
#define RX_TEXT(n) RX_TEXT_OF(n)
#define RX_MAX_PROGRAM 50000

enum {
    RX_BYTE = 0,
    RX_ANY,
    RX_CLASS,
    RX_UCLASS,
    RX_BOL,
    RX_EOL,
    RX_WB,
    RX_SAVE,
    RX_SPLIT,
    RX_JMP,
    RX_MATCH
};

typedef struct {
    int op;
    uint8_t ch;
    int negate;
    int flags;
    uint64_t bm[4];
    /* RX_UCLASS: one bit for each general category in the class, beside the
       single bytes in `bm`. */
    uint32_t mask;
    size_t a;
    size_t b;
} RxInst;

typedef struct {
    RxInst *prog;
    size_t len;
    size_t cap;
    size_t start;
    size_t num_caps;
    /* The bytes a match can start with, when `has_first` is set. It is not
       when a match can be empty or start with a \p{..} class. */
    int has_first;
    uint64_t first[4];
} RxProg;

typedef struct {
    size_t start;
    size_t *outs;
    size_t nouts;
    size_t cap;
} RxFrag;

static void rx_bm_set(uint64_t bm[4], uint8_t b) { bm[b >> 6] |= (UINT64_C(1) << (b & 63)); }
static int rx_bm_has(const uint64_t bm[4], uint8_t b) { return (bm[b >> 6] & (UINT64_C(1) << (b & 63))) != 0; }

static int rx_is_alnum(uint8_t b) {
    return (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z') || (b >= '0' && b <= '9');
}
static int rx_is_word(uint8_t b) { return rx_is_alnum(b) || b == '_'; }
static void rx_bm_set_case(uint64_t bm[4], uint8_t b, int icase) {
    rx_bm_set(bm, b);
    if (icase) {
        if (b >= 'a' && b <= 'z') rx_bm_set(bm, (uint8_t)(b - 32));
        else if (b >= 'A' && b <= 'Z') rx_bm_set(bm, (uint8_t)(b + 32));
    }
}

static int rx_fill_esc_class(uint64_t bm[4], uint8_t esc) {
    if (esc == 'd') { for (int c = '0'; c <= '9'; c++) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'D') { for (int c = 0; c < 256; c++) if (c < '0' || c > '9') rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'w') { for (int c = 0; c < 256; c++) if (rx_is_word((uint8_t)c)) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 'W') { for (int c = 0; c < 256; c++) if (!rx_is_word((uint8_t)c)) rx_bm_set(bm, (uint8_t)c); return 1; }
    if (esc == 's') {
        const uint8_t ws[6] = {' ', '\t', '\r', '\n', 0x0B, 0x0C};
        for (int i = 0; i < 6; i++) rx_bm_set(bm, ws[i]);
        return 1;
    }
    if (esc == 'S') {
        for (int c = 0; c < 256; c++) {
            if (!(c == ' ' || c == '\t' || c == '\r' || c == '\n' || c == 0x0B || c == 0x0C)) rx_bm_set(bm, (uint8_t)c);
        }
        return 1;
    }
    return 0;
}

static size_t rx_emit(RxProg *p, RxInst inst) {
    if (p->len == p->cap) {
        p->cap = p->cap ? p->cap * 2 : 32;
        p->prog = (RxInst *)rt_grow(p->prog, p->cap * sizeof(RxInst));
    }
    p->prog[p->len] = inst;
    return p->len++;
}

static RxFrag rx_frag_one(size_t start, size_t out_idx) {
    RxFrag f;
    f.start = start;
    f.cap = 4;
    f.outs = (size_t *)rt_alloc(f.cap * sizeof(size_t));
    f.outs[0] = out_idx;
    f.nouts = 1;
    return f;
}

static void rx_frag_push(RxFrag *f, size_t idx) {
    if (f->nouts == f->cap) {
        f->cap = f->cap ? f->cap * 2 : 4;
        f->outs = (size_t *)rt_grow(f->outs, f->cap * sizeof(size_t));
    }
    f->outs[f->nouts++] = idx;
}

static void rx_patch(RxProg *p, const RxFrag *f, size_t target) {
    for (size_t i = 0; i < f->nouts; i++) {
        RxInst *ins = &p->prog[f->outs[i]];
        if (ins->op == RX_JMP) ins->a = target;
        else if (ins->op == RX_SPLIT) {
            if (ins->a == SIZE_MAX) ins->a = target;
            if (ins->b == SIZE_MAX) ins->b = target;
        }
    }
}

typedef struct {
    const uint8_t *pat;
    size_t len;
    size_t pos;
    RxProg prog;
    size_t next_cap;
    int flags;
    const char *why; /* the first thing wrong with the pattern, or NULL */
} RxParse;

/* The texts are those of src/regex_engine.rs. */
static int rx_wrong(RxParse *st, const char *why) {
    if (!st->why) st->why = why;
    return 0;
}

/* The order of the general categories in rt_unicode_runs. */
#define RX_CATEGORIES "LuLlLtLmLoMnMcMeNdNlNoPcPdPsPePiPfPoSmScSkSoZsZlZpCcCfCsCoCn"

/* The categories that a name such as `L` or `Lu` stands for, one bit each, or
   0 for a name that is none. Capitals and small letters are the same. */
static uint32_t rx_category_mask(const uint8_t *name, size_t n) {
    uint32_t mask = 0;
    if (n != 1 && n != 2) return 0;
    for (int i = 0; RX_CATEGORIES[i * 2]; i++)
        if (rx_tolower((uint8_t)RX_CATEGORIES[i * 2]) == rx_tolower(name[0]) &&
            (n == 1 || (uint8_t)RX_CATEGORIES[i * 2 + 1] == rx_tolower(name[1]))) mask |= 1u << i;
    return mask;
}

static int rx_parse_alt(RxParse *st, RxFrag *out);
static int rx_parse_atom(RxParse *st, int *has_atom, RxFrag *out, size_t *atom_pos);

static int rx_class_char(RxParse *st, uint8_t *out) {
    if (st->pos >= st->len) return rx_wrong(st, "unclosed character class `[`");
    if (st->pat[st->pos] == '\\') {
        st->pos++;
        if (st->pos >= st->len) return rx_wrong(st, "trailing backslash");
        uint8_t esc = st->pat[st->pos++];
        *out = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
        return 1;
    }
    *out = st->pat[st->pos++];
    return 1;
}

/* Reads `{..}` behind \p or \P: 1 with the categories, 0 when `esc` is not one
   of the two, -1 for a name that is no category. */
static int rx_category_escape(RxParse *st, uint8_t esc, uint32_t *mask) {
    if ((esc != 'p' && esc != 'P') || st->pos >= st->len || st->pat[st->pos] != '{') return 0;
    size_t from = ++st->pos;
    while (st->pos < st->len && st->pat[st->pos] != '}') st->pos++;
    if (st->pos >= st->len) return rx_wrong(st, "unclosed \\p{...}") - 1;
    uint32_t m = rx_category_mask(st->pat + from, st->pos - from);
    st->pos++;
    if (!m) return rx_wrong(st, "\\p{..} takes a general category such as L, Lu or Nd") - 1;
    if ((st->flags & 1) && (m & 7)) m |= 7; /* no case: Lu, Ll and Lt */
    *mask = esc == 'P' ? ~m : m;
    return 1;
}

static int rx_parse_class(RxParse *st, RxInst *out) {
    memset(out, 0, sizeof(*out));
    out->op = RX_CLASS;
    if (st->pos < st->len && st->pat[st->pos] == '^') { out->negate = 1; st->pos++; }
    int first = 1, ic = st->flags & 1;
    while (st->pos < st->len) {
        if (st->pat[st->pos] == ']' && !first) { st->pos++; return 1; }
        first = 0;
        if (st->pat[st->pos] == '\\') {
            st->pos++;
            if (st->pos >= st->len) return rx_wrong(st, "trailing backslash in class");
            uint8_t esc = st->pat[st->pos++];
            if (rx_fill_esc_class(out->bm, esc)) continue;
            uint32_t mask = 0;
            int category = rx_category_escape(st, esc, &mask);
            if (category < 0) return 0;
            if (category) { out->op = RX_UCLASS; out->mask |= mask; continue; }
            uint8_t c = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
            if (st->pos + 1 < st->len && st->pat[st->pos] == '-' && st->pat[st->pos + 1] != ']') {
                st->pos++;
                uint8_t end = 0;
                if (!rx_class_char(st, &end) || end < c) return rx_wrong(st, "reversed character range");
                for (int k = c; k <= end; k++) rx_bm_set_case(out->bm, (uint8_t)k, ic);
            } else rx_bm_set_case(out->bm, c, ic);
            continue;
        }
        uint8_t c = st->pat[st->pos++];
        if (st->pos + 1 < st->len && st->pat[st->pos] == '-' && st->pat[st->pos + 1] != ']') {
            st->pos++;
            uint8_t end = 0;
            if (!rx_class_char(st, &end) || end < c) return rx_wrong(st, "reversed character range");
            for (int k = c; k <= end; k++) rx_bm_set_case(out->bm, (uint8_t)k, ic);
        } else rx_bm_set_case(out->bm, c, ic);
    }
    return rx_wrong(st, "unclosed character class `[`");
}

static RxFrag rx_empty_frag(RxParse *st) {
    RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
    size_t ji = rx_emit(&st->prog, j);
    return rx_frag_one(ji, ji);
}

static int rx_parse_atom(RxParse *st, int *has_atom, RxFrag *out, size_t *atom_pos) {
    *has_atom = 0;
    if (st->prog.len > RX_MAX_PROGRAM) return rx_wrong(st, "the pattern is too large");
    if (st->pos >= st->len) return 1;
    uint8_t c = st->pat[st->pos];
    if (c == '|' || c == ')') return 1;
    if (c == '*' || c == '+' || c == '?' || c == '{') return rx_wrong(st, "quantifier has nothing to repeat");
    *atom_pos = st->pos;
    if (c == '(') {
        st->pos++;
        int cap_slot = -1;
        if (st->pos < st->len && st->pat[st->pos] == '?') {
            st->pos++;
            if (st->pos < st->len && st->pat[st->pos] == ':') {
                st->pos++;
            } else {
                int nf = st->flags, any = 0;
                while (st->pos < st->len && (st->pat[st->pos] == 'i' || st->pat[st->pos] == 'm' || st->pat[st->pos] == 's')) {
                    if (st->pat[st->pos] == 'i') nf |= 1;
                    else if (st->pat[st->pos] == 'm') nf |= 2;
                    else if (st->pat[st->pos] == 's') nf |= 4;
                    st->pos++; any = 1;
                }
                if (!any) return rx_wrong(st, "unsupported group syntax `(?...)`");
                if (st->pos < st->len && st->pat[st->pos] == ')') {
                    st->pos++; st->flags = nf; *out = rx_empty_frag(st); *has_atom = 1; return 1;
                }
                if (st->pos < st->len && st->pat[st->pos] == ':') {
                    st->pos++;
                    int saved = st->flags; st->flags = nf;
                    int ok = rx_parse_alt(st, out);
                    st->flags = saved;
                    if (!ok || st->pos >= st->len || st->pat[st->pos] != ')') { if (ok) free(out->outs); return rx_wrong(st, "unclosed `(`"); }
                    st->pos++; *has_atom = 1; return 1;
                }
                return rx_wrong(st, "unsupported inline flag group");
            }
        } else if (st->next_cap < RX_MAX_CAPS) {
            cap_slot = (int)(st->next_cap++);
        }
        RxFrag inner = {0, NULL, 0, 0};
        if (!rx_parse_alt(st, &inner)) return 0;
        if (st->pos >= st->len || st->pat[st->pos] != ')') { free(inner.outs); return rx_wrong(st, "unclosed `(`"); }
        st->pos++;
        if (cap_slot >= 0) {
            RxInst so; memset(&so, 0, sizeof(so)); so.op = RX_SAVE; so.flags = cap_slot * 2;
            size_t soi = rx_emit(&st->prog, so);
            RxInst ji; memset(&ji, 0, sizeof(ji)); ji.op = RX_JMP; ji.a = inner.start;
            rx_emit(&st->prog, ji);
            RxInst sc; memset(&sc, 0, sizeof(sc)); sc.op = RX_SAVE; sc.flags = cap_slot * 2 + 1;
            size_t sci = rx_emit(&st->prog, sc);
            rx_patch(&st->prog, &inner, sci);
            free(inner.outs);
            RxInst jo; memset(&jo, 0, sizeof(jo)); jo.op = RX_JMP; jo.a = SIZE_MAX;
            size_t joi = rx_emit(&st->prog, jo);
            *out = rx_frag_one(soi, joi);
        } else {
            *out = inner;
        }
        *has_atom = 1;
        return 1;
    }
    RxInst ins;
    memset(&ins, 0, sizeof(ins));
    if (c == '[') {
        st->pos++;
        if (!rx_parse_class(st, &ins)) return 0;
    } else if (c == '.') {
        st->pos++; ins.op = RX_ANY; ins.flags = (st->flags & 4) ? 1 : 0;
    } else if (c == '^') {
        st->pos++; ins.op = RX_BOL; ins.flags = (st->flags & 2) ? 1 : 0;
    } else if (c == '$') {
        st->pos++; ins.op = RX_EOL; ins.flags = (st->flags & 2) ? 1 : 0;
    } else if (c == '\\') {
        st->pos++;
        if (st->pos >= st->len) return rx_wrong(st, "trailing backslash");
        uint8_t esc = st->pat[st->pos++];
        int category = 0;
        if (esc == 'b' || esc == 'B') {
            ins.op = RX_WB; ins.negate = (esc == 'B');
        } else if ((category = rx_category_escape(st, esc, &ins.mask)) != 0) {
            if (category < 0) return 0;
            ins.op = RX_UCLASS;
        } else if (rx_fill_esc_class(ins.bm, esc)) {
            ins.op = RX_CLASS;
        } else {
            ins.op = RX_BYTE;
            ins.ch = (esc == 'n') ? '\n' : (esc == 't') ? '\t' : (esc == 'r') ? '\r' : esc;
            ins.flags = st->flags & 1;
        }
    } else {
        st->pos++; ins.op = RX_BYTE; ins.ch = c; ins.flags = st->flags & 1;
    }
    size_t idx = rx_emit(&st->prog, ins);
    RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
    size_t jidx = rx_emit(&st->prog, j);
    *out = rx_frag_one(idx, jidx);
    *has_atom = 1;
    return 1;
}

/* Compile the atom at `ap` once more, for a repeat. Its groups keep their
   numbers, counted from `first_cap`. */
static int rx_clone_atom(RxParse *st, size_t ap, size_t first_cap, RxFrag *out) {
    size_t cur = st->pos, next_cap = st->next_cap; int ha = 0; size_t dummy = 0;
    st->pos = ap;
    st->next_cap = first_cap;
    int ok = rx_parse_atom(st, &ha, out, &dummy);
    st->pos = cur;
    st->next_cap = next_cap;
    return ok && ha;
}

/* The digits at `*pos`, as a number that stays at RX_MAX_REPEAT + 1. */
static int rx_repeat_number(const RxParse *st, size_t *pos) {
    int n = 0;
    while (*pos < st->len && st->pat[*pos] >= '0' && st->pat[*pos] <= '9') {
        if (n <= RX_MAX_REPEAT) n = n * 10 + (st->pat[*pos] - '0');
        (*pos)++;
    }
    return n > RX_MAX_REPEAT ? RX_MAX_REPEAT + 1 : n;
}

/* {m}, {m,} or {m,n}: 1, 0 when the brace starts no repeat, -1 for a wrong range. */
static int rx_parse_brace(RxParse *st, int *min_out, int *has_max, int *max_out) {
    size_t pos = st->pos + 1, from = pos;
    int mn = rx_repeat_number(st, &pos), mx = mn;
    if (pos == from || pos >= st->len) return 0;
    *has_max = 1;
    if (st->pat[pos] == ',') {
        from = ++pos;
        mx = rx_repeat_number(st, &pos);
        if (pos == from) { *has_max = 0; mx = mn; }
    }
    if (pos >= st->len || st->pat[pos] != '}') return 0;
    if (mx < mn || mx > RX_MAX_REPEAT)
        return rx_wrong(st, "a repeat goes from the smaller to the larger number, up to " RX_TEXT(RX_MAX_REPEAT)) - 1;
    st->pos = pos + 1;
    *min_out = mn; *max_out = mx;
    return 1;
}

static int rx_parse_term(RxParse *st, int *has_term, RxFrag *out) {
    int ha = 0; size_t apos = 0, first_cap = st->next_cap;
    RxFrag f = {0, NULL, 0, 0};
    if (!rx_parse_atom(st, &ha, &f, &apos)) return 0;
    if (!ha) { *has_term = 0; return 1; }
    while (st->pos < st->len) {
        uint8_t q = st->pat[st->pos];
        if (q == '*') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(sidx, sidx);
        } else if (q == '+') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_patch(&st->prog, &f, sidx);
            free(f.outs);
            f = rx_frag_one(f.start, sidx);
        } else if (q == '?') {
            st->pos++;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
            sp.a = lazy ? SIZE_MAX : f.start; sp.b = lazy ? f.start : SIZE_MAX;
            size_t sidx = rx_emit(&st->prog, sp);
            rx_frag_push(&f, sidx);
            f.start = sidx;
        } else if (q == '{') {
            int mn = 0, has_mx = 0, mx = 0;
            int brace = rx_parse_brace(st, &mn, &has_mx, &mx);
            if (brace < 0) { free(f.outs); return 0; }
            if (!brace) break;
            int lazy = (st->pos < st->len && st->pat[st->pos] == '?') ? (st->pos++, 1) : 0;
            int have_seq = 0; RxFrag seq = {0, NULL, 0, 0};
            for (int i = 0; i < mn; i++) {
                RxFrag cp = {0, NULL, 0, 0};
                if (i == 0) { cp = f; f.outs = NULL; }
                else if (!rx_clone_atom(st, apos, first_cap, &cp)) { if (have_seq) free(seq.outs); return 0; }
                if (!have_seq) { seq = cp; have_seq = 1; }
                else { rx_patch(&st->prog, &seq, cp.start); free(seq.outs); seq.outs = cp.outs; seq.nouts = cp.nouts; seq.cap = cp.cap; }
            }
            if (!has_mx) {
                RxFrag ta = {0, NULL, 0, 0};
                if (mn == 0) { ta = f; f.outs = NULL; }
                else if (!rx_clone_atom(st, apos, first_cap, &ta)) { if (have_seq) free(seq.outs); return 0; }
                RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
                sp.a = lazy ? SIZE_MAX : ta.start; sp.b = lazy ? ta.start : SIZE_MAX;
                size_t si = rx_emit(&st->prog, sp);
                rx_patch(&st->prog, &ta, si); free(ta.outs);
                RxFrag tl = rx_frag_one(si, si);
                if (!have_seq) { seq = tl; have_seq = 1; }
                else { rx_patch(&st->prog, &seq, tl.start); free(seq.outs); seq.outs = tl.outs; seq.nouts = tl.nouts; seq.cap = tl.cap; }
            } else {
                int extra = mx - mn;
                for (int j = 0; j < extra; j++) {
                    RxFrag oa = {0, NULL, 0, 0};
                    if (mn == 0 && j == 0) { oa = f; f.outs = NULL; }
                    else if (!rx_clone_atom(st, apos, first_cap, &oa)) { if (have_seq) free(seq.outs); return 0; }
                    RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT;
                    sp.a = lazy ? SIZE_MAX : oa.start; sp.b = lazy ? oa.start : SIZE_MAX;
                    size_t si = rx_emit(&st->prog, sp);
                    rx_frag_push(&oa, si); oa.start = si;
                    if (!have_seq) { seq = oa; have_seq = 1; }
                    else { rx_patch(&st->prog, &seq, oa.start); free(seq.outs); seq.outs = oa.outs; seq.nouts = oa.nouts; seq.cap = oa.cap; }
                }
            }
            if (!have_seq) seq = rx_empty_frag(st);
            free(f.outs); f = seq;
        } else break;
    }
    *out = f; *has_term = 1;
    return 1;
}

static int rx_parse_concat(RxParse *st, RxFrag *out) {
    int has_acc = 0;
    RxFrag acc = {0, NULL, 0, 0};
    for (;;) {
        int ht = 0;
        RxFrag nx = {0, NULL, 0, 0};
        if (!rx_parse_term(st, &ht, &nx)) { if (has_acc) free(acc.outs); return 0; }
        if (!ht) break;
        if (!has_acc) { acc = nx; has_acc = 1; }
        else {
            rx_patch(&st->prog, &acc, nx.start);
            free(acc.outs);
            acc.outs = nx.outs;
            acc.nouts = nx.nouts;
            acc.cap = nx.cap;
        }
    }
    if (!has_acc) {
        RxInst j; memset(&j, 0, sizeof(j)); j.op = RX_JMP; j.a = SIZE_MAX;
        size_t jidx = rx_emit(&st->prog, j);
        *out = rx_frag_one(jidx, jidx);
    } else *out = acc;
    return 1;
}

static int rx_parse_alt(RxParse *st, RxFrag *out) {
    RxFrag cur = {0, NULL, 0, 0};
    if (!rx_parse_concat(st, &cur)) return 0;
    while (st->pos < st->len && st->pat[st->pos] == '|') {
        st->pos++;
        RxFrag rhs = {0, NULL, 0, 0};
        if (!rx_parse_concat(st, &rhs)) { free(cur.outs); return 0; }
        RxInst sp; memset(&sp, 0, sizeof(sp)); sp.op = RX_SPLIT; sp.a = cur.start; sp.b = rhs.start;
        size_t sidx = rx_emit(&st->prog, sp);
        for (size_t i = 0; i < rhs.nouts; i++) rx_frag_push(&cur, rhs.outs[i]);
        free(rhs.outs);
        cur.start = sidx;
    }
    *out = cur;
    return 1;
}

/* Find the bytes that a match can start with. */
static void rx_first_bytes(RxProg *p) {
    uint8_t *seen = (uint8_t *)rt_alloc_zero(p->len, 1);
    size_t *todo = (size_t *)rt_alloc((p->len * 2 + 1) * sizeof(size_t));
    size_t len = 0;
    p->has_first = seen && todo;
    if (p->has_first) todo[len++] = p->start;
    while (len > 0 && p->has_first) {
        size_t pc = todo[--len];
        if (seen[pc]) continue;
        seen[pc] = 1;
        const RxInst *ins = &p->prog[pc];
        if (ins->op == RX_JMP) todo[len++] = ins->a;
        else if (ins->op == RX_SPLIT) { todo[len++] = ins->a; todo[len++] = ins->b; }
        else if (ins->op == RX_SAVE || ins->op == RX_BOL || ins->op == RX_EOL || ins->op == RX_WB) todo[len++] = pc + 1;
        else if (ins->op == RX_BYTE) rx_bm_set_case(p->first, ins->ch, ins->flags);
        else if (ins->op == RX_CLASS) for (int i = 0; i < 4; i++) p->first[i] |= ins->negate ? ~ins->bm[i] : ins->bm[i];
        else p->has_first = 0;
    }
    free(seen); free(todo);
}

/* NULL, or what is wrong with the pattern. */
static const char *rx_try_compile(const char *pat, size_t plen, const char *fl, RxProg *out) {
    RxParse st;
    st.pat = (const uint8_t *)pat; st.len = plen; st.pos = 0; st.next_cap = 1; st.flags = 0; st.why = NULL;
    if (fl) for (const char *q = fl; *q; q++) {
        if (*q == 'i') st.flags |= 1; else if (*q == 'm') st.flags |= 2; else if (*q == 's') st.flags |= 4;
    }
    memset(&st.prog, 0, sizeof(st.prog));
    RxInst so; memset(&so, 0, sizeof(so)); so.op = RX_SAVE; so.flags = 0;
    size_t start_pc = rx_emit(&st.prog, so);
    RxInst js; memset(&js, 0, sizeof(js)); js.op = RX_JMP; js.a = SIZE_MAX;
    size_t js_idx = rx_emit(&st.prog, js);
    RxFrag root = {0, NULL, 0, 0};
    if (!rx_parse_alt(&st, &root)) { free(st.prog.prog); return st.why; }
    if (st.pos != st.len) { free(root.outs); free(st.prog.prog); return "unexpected trailing `)`"; }
    st.prog.prog[js_idx].a = root.start;
    RxInst sc; memset(&sc, 0, sizeof(sc)); sc.op = RX_SAVE; sc.flags = 1;
    size_t sci = rx_emit(&st.prog, sc);
    rx_patch(&st.prog, &root, sci);
    free(root.outs);
    RxInst m; memset(&m, 0, sizeof(m)); m.op = RX_MATCH;
    rx_emit(&st.prog, m);
    st.prog.start = start_pc;
    st.prog.num_caps = st.next_cap < RX_MAX_CAPS ? st.next_cap : RX_MAX_CAPS;
    rx_first_bytes(&st.prog);
    *out = st.prog;
    return NULL;
}
static void rx_compile_flags(const char *pat, size_t plen, const char *fl, RxProg *out) {
    const char *why = rx_try_compile(pat, plen, fl, out);
    if (!why) return;
    char shown[RT_SHOWN_SIZE], message[RT_SHOWN_SIZE + 160];
    snprintf(message, sizeof message, "regex: %s is not a valid pattern: %s", rt_shown(shown, pat, plen), why);
    lumen_die(message);
}
static void rx_compile(const char *pat, size_t plen, RxProg *out) { rx_compile_flags(pat, plen, NULL, out); }

/* `wait`: bytes of the present character that are still to pass. */
typedef struct { size_t pc; int wait; ptrdiff_t caps[RX_MAX_CAPS * 2]; } RxThread;
typedef struct { RxThread *at; size_t len, cap; } RxThreads;
/* What rx_follow still has to do: follow the program from `pc`, or, when
   `slot` is not -1, put back the value a RX_SAVE replaced. */
typedef struct { size_t pc; int slot; ptrdiff_t old; } RxTodo;
/* The state of one search. `now` and `next` hold the threads at the present
   byte and at the next one, best first. `seen` holds the round in which an
   instruction was last reached: one thread per instruction and byte is
   enough, which is what makes a search linear. */
typedef struct {
    RxThreads now, next;
    size_t *seen, round;
    RxTodo *todo; size_t todo_cap;
} RxSearch;

/* The length of the UTF-8 character at the start of the `n` bytes, or 0 when
   there is none. */
static size_t rx_character(const uint8_t *t, size_t n, uint32_t *code) {
    static const uint32_t least[] = {0, 0, 0x80, 0x800, 0x10000};
    if (t[0] < 0x80) { *code = t[0]; return 1; }
    size_t size = t[0] >= 0xf0 ? 4 : t[0] >= 0xe0 ? 3 : 2;
    if (t[0] < 0xc0 || t[0] >= 0xf8 || size > n) return 0;
    uint32_t c = t[0] & (0x7fu >> size);
    for (size_t i = 1; i < size; i++) {
        if ((t[i] & 0xc0) != 0x80) return 0;
        c = c << 6 | (t[i] & 0x3fu);
    }
    if (c < least[size] || c > 0x10ffff || (c >= 0xd800 && c < 0xe000)) return 0;
    *code = c;
    return size;
}

/* The general category of a code point, as its place in RX_CATEGORIES. */
static int rx_category(uint32_t code) {
    size_t lo = 0, hi = sizeof rt_unicode_runs / sizeof rt_unicode_runs[0];
    while (hi - lo > 1) {
        size_t mid = lo + (hi - lo) / 2;
        if (rt_unicode_runs[mid] >> 5 <= code) lo = mid; else hi = mid;
    }
    return (int)(rt_unicode_runs[lo] & 31);
}

static void rx_push_thread(RxThreads *list, size_t pc, int wait, const ptrdiff_t *caps, size_t ncaps) {
    if (list->len == list->cap) {
        list->cap = list->cap ? list->cap * 2 : 16;
        list->at = (RxThread *)realloc(list->at, list->cap * sizeof(RxThread));
        if (!list->at) lumen_die("regex: out of memory");
    }
    RxThread *th = &list->at[list->len++];
    th->pc = pc; th->wait = wait;
    memcpy(th->caps, caps, ncaps * 2 * sizeof(ptrdiff_t));
}

static void rx_push_todo(RxSearch *se, size_t *len, size_t pc, int slot, ptrdiff_t old) {
    if (*len == se->todo_cap) {
        se->todo_cap = se->todo_cap ? se->todo_cap * 2 : 16;
        se->todo = (RxTodo *)realloc(se->todo, se->todo_cap * sizeof(RxTodo));
        if (!se->todo) lumen_die("regex: out of memory");
    }
    RxTodo item = {pc, slot, old};
    se->todo[(*len)++] = item;
}

/* Follow the program from `pc` over everything that takes no byte, and add
   the threads that wait for the byte at `pos` to `list`. `caps` is the same
   afterwards. */
static void rx_follow(const RxProg *rx, RxSearch *se, RxThreads *list, size_t pc, size_t pos,
                      const uint8_t *txt, size_t tlen, ptrdiff_t *caps) {
    size_t todo = 0;
    for (;;) {
        while (se->seen[pc] != se->round) {
            se->seen[pc] = se->round;
            const RxInst *ins = &rx->prog[pc];
            int passes = 0;
            if (ins->op == RX_JMP) { pc = ins->a; continue; }
            if (ins->op == RX_SPLIT) { rx_push_todo(se, &todo, ins->b, -1, 0); pc = ins->a; continue; }
            if (ins->op == RX_SAVE) {
                rx_push_todo(se, &todo, 0, ins->flags, caps[ins->flags]);
                caps[ins->flags] = (ptrdiff_t)pos;
                passes = 1;
            } else if (ins->op == RX_BOL) {
                passes = pos == 0 || (ins->flags && txt[pos - 1] == '\n');
            } else if (ins->op == RX_EOL) {
                passes = pos == tlen || (ins->flags && txt[pos] == '\n');
            } else if (ins->op == RX_WB) {
                int before = pos > 0 && rx_is_word(txt[pos - 1]);
                int after = pos < tlen && rx_is_word(txt[pos]);
                passes = (before != after) ^ ins->negate;
            } else {
                rx_push_thread(list, pc, 0, caps, rx->num_caps);
            }
            if (!passes) break;
            pc++;
        }
        while (todo > 0 && se->todo[todo - 1].slot >= 0) { todo--; caps[se->todo[todo].slot] = se->todo[todo].old; }
        if (todo == 0) return;
        pc = se->todo[--todo].pc;
    }
}

/* How many bytes at `i` the instruction matches; 0 for none. */
static size_t rx_bytes_taken(const RxInst *ins, const uint8_t *txt, size_t tlen, size_t i) {
    uint8_t b = txt[i];
    if (ins->op == RX_BYTE) return ins->flags ? rx_tolower(b) == rx_tolower(ins->ch) : b == ins->ch;
    if (ins->op == RX_ANY) return ins->flags || b != '\n';
    if (ins->op == RX_CLASS) return (size_t)(rx_bm_has(ins->bm, b) ^ ins->negate);
    if (ins->op == RX_UCLASS) {
        uint32_t code = 0; size_t size = rx_character(txt + i, tlen - i, &code), taken = 0;
        if (rx_bm_has(ins->bm, b)) taken = 1;
        else if (size && (ins->mask >> rx_category(code) & 1)) taken = size;
        if (!ins->negate) return taken;
        /* Not half of a letter: a byte that is no character does not match
           here either. */
        return taken ? 0 : size;
    }
    return 0;
}

/* The first match at or after `from`. One pass over the text: a new thread
   starts at each byte behind the older ones, so an earlier start wins, and
   two threads at one instruction are never both followed. */
static int rx_find_caps_from(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t from, ptrdiff_t caps[RX_MAX_CAPS * 2]) {
    RxSearch se; memset(&se, 0, sizeof se);
    int matched = 0;
    ptrdiff_t none[RX_MAX_CAPS * 2];
    for (int i = 0; i < RX_MAX_CAPS * 2; i++) { none[i] = -1; caps[i] = -1; }
    for (size_t i = from; i <= tlen; i++) {
        if (!matched) {
            if (se.now.len == 0 && rx->has_first) {
                while (i < tlen && !rx_bm_has(rx->first, txt[i])) i++;
                if (i == tlen) break;
            }
            if (!se.seen) {
                se.seen = (size_t *)calloc(rx->len, sizeof(size_t));
                if (!se.seen) lumen_die("regex: out of memory");
                se.round = 1;
            }
            rx_follow(rx, &se, &se.now, rx->start, i, txt, tlen, none);
        } else if (se.now.len == 0) break;
        se.round++;
        for (size_t k = 0; k < se.now.len; k++) {
            RxThread *th = &se.now.at[k];
            const RxInst *ins = &rx->prog[th->pc];
            if (ins->op == RX_MATCH) {
                /* The threads behind this one are worse matches. */
                memcpy(caps, th->caps, rx->num_caps * 2 * sizeof(ptrdiff_t)); matched = 1;
                break;
            }
            if (i == tlen) continue;
            if (th->wait == 0) th->wait = (int)rx_bytes_taken(ins, txt, tlen, i);
            if (th->wait == 1) rx_follow(rx, &se, &se.next, th->pc + 1, i + 1, txt, tlen, th->caps);
            else if (th->wait > 1) rx_push_thread(&se.next, th->pc, th->wait - 1, th->caps, rx->num_caps);
        }
        RxThreads used = se.now;
        se.now = se.next; se.next = used; se.next.len = 0;
    }
    free(se.now.at); free(se.next.at); free(se.seen); free(se.todo);
    return matched;
}
static int rx_find_from(const RxProg *rx, const uint8_t *txt, size_t tlen, size_t from, size_t *ms, size_t *me) {
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    if (!rx_find_caps_from(rx, txt, tlen, from, caps)) return 0;
    *ms = (size_t)caps[0]; *me = (size_t)caps[1]; return 1;
}

LumenVal lumen_regex_is_valid(LumenVal pv) {
    size_t n = 0; const char *p = rt_str_ptr(pv, &n);
    RxProg rx;
    if (rx_try_compile(p, n, NULL, &rx)) return lumen_false();
    free(rx.prog);
    return lumen_true();
}

LumenVal lumen_regex_is_match(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    RxProg rx;
    rx_compile(p, pn, &rx);
    size_t s = 0, e = 0;
    int ok = rx_find_from(&rx, (const uint8_t *)t, tn, 0, &s, &e);
    free(rx.prog);
    return lumen_bool(ok);
}

LumenVal lumen_regex_find(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    RxProg rx;
    rx_compile(p, pn, &rx);
    size_t s = 0, e = 0;
    int ok = rx_find_from(&rx, (const uint8_t *)t, tn, 0, &s, &e);
    free(rx.prog);
    return ok ? lumen_str_new_len(t + s, e - s) : lumen_nil();
}

static size_t rx_utf8_step(const char *t, size_t tn, size_t s) {
    if (s >= tn) return 0;
    uint8_t b = (uint8_t)t[s];
    size_t adv = 1;
    if ((b & 0xE0) == 0xC0) adv = 2;
    else if ((b & 0xF0) == 0xE0) adv = 3;
    else if ((b & 0xF8) == 0xF0) adv = 4;
    if (s + adv > tn) adv = tn - s;
    return adv;
}

LumenVal lumen_regex_find_all(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    LumenVal lst = lumen_list_new(0);
    RxProg rx;
    rx_compile(p, pn, &rx);
    size_t pos = 0;
    while (pos <= tn) {
        size_t s = 0, e = 0;
        if (!rx_find_from(&rx, (const uint8_t *)t, tn, pos, &s, &e)) break;
        lumen_list_push(lst, lumen_str_new_len(t + s, e - s));
        if (e > s) pos = e;
        else if (s < tn) pos = s + rx_utf8_step(t, tn, s);
        else break;
    }
    free(rx.prog);
    return lst;
}

static void rx_expand_repl(const char *t, const ptrdiff_t caps[RX_MAX_CAPS * 2], const char *r, size_t rn, JBuf *out) {
    size_t i = 0;
    while (i < rn) {
        if (r[i] == '$' && i + 1 < rn) {
            uint8_t nx = (uint8_t)r[i + 1];
            if (nx == '$') { jb_putc(out, '$'); i += 2; continue; }
            if (nx >= '0' && nx <= '9') {
                size_t g = (size_t)(nx - '0');
                if (g < RX_MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2])
                    jb_put_mem(out, t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2]));
                i += 2; continue;
            }
            if (nx == '{') {
                size_t j = i + 2; size_t g = 0;
                while (j < rn && r[j] >= '0' && r[j] <= '9') { if (g < RX_MAX_CAPS) g = g * 10 + (size_t)(r[j] - '0'); j++; }
                if (j > i + 2 && j < rn && r[j] == '}') {
                    if (g < RX_MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2])
                        jb_put_mem(out, t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2]));
                    i = j + 1; continue;
                }
            }
        }
        jb_putc(out, r[i++]);
    }
}

typedef struct { int active; RxProg rx; } LumenRxSlot;
/* Handle tables (regex, process spawns, TLS) are shared by every thread. Slots
   are allocated one by one and the directory of pointers never moves, so a
   slot pointer stays valid while another thread opens a handle; allocation
   and release hold lumen_slot_tables_lock (spawns use lumen_l1_lock). */
#define LUMEN_HANDLE_SLOTS 65536
static LumenLock lumen_slot_tables_lock = LUMEN_LOCK_INIT;
static LumenRxSlot *lumen_rx_handles[LUMEN_HANDLE_SLOTS];
static size_t lumen_rx_cap = 0;

LumenVal lumen_regex_compile_flags(LumenVal pv, LumenVal fv) {
    size_t pn = 0, fn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *f = rt_str_ptr(fv, &fn);
    RxProg rx;
    rx_compile_flags(p, pn, f, &rx);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_rx_cap; i++) if (!lumen_rx_handles[i]->active) { id = i; break; }
    if (id == 0) {
        size_t old = lumen_rx_cap, ncap = old == 0 ? 16 : old * 2;
        if (ncap > LUMEN_HANDLE_SLOTS) ncap = LUMEN_HANDLE_SLOTS;
        if (old >= ncap) lumen_die_unlock(&lumen_slot_tables_lock, "too many open handles");
        for (size_t j = old; j < ncap; j++) { lumen_rx_handles[j] = (LumenRxSlot *)calloc(1, sizeof(LumenRxSlot)); if (!lumen_rx_handles[j]) lumen_die_unlock(&lumen_slot_tables_lock, "out of memory"); }
        lumen_rx_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_rx_handles[id]->active = 1; lumen_rx_handles[id]->rx = rx;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)id);
}
LumenVal lumen_regex_compile(LumenVal pv) { return lumen_regex_compile_flags(pv, lumen_str_new("")); }
LumenVal lumen_regex_free(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "regex.free: invalid handle");
    if (id > 0 && (size_t)id < lumen_rx_cap && lumen_rx_handles[id]->active) {
        free(lumen_rx_handles[id]->rx.prog); lumen_rx_handles[id]->rx.prog = NULL; lumen_rx_handles[id]->active = 0;
    }
    return lumen_nil();
}
static const RxProg *rx_get_handle(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "regex: invalid handle");
    if (id <= 0 || (size_t)id >= lumen_rx_cap || !lumen_rx_handles[id]->active) lumen_die("regex: invalid handle");
    return &lumen_rx_handles[id]->rx;
}

static LumenVal rx_caps_list(const RxProg *rx, const char *t, size_t tn) {
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    LumenVal lst = lumen_list_new(0);
    if (!rx_find_caps_from(rx, (const uint8_t *)t, tn, 0, caps)) return lst;
    for (size_t g = 0; g < rx->num_caps; g++) {
        if (caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2] && (size_t)caps[g * 2 + 1] <= tn)
            lumen_list_push(lst, lumen_str_new_len(t + caps[g * 2], (size_t)(caps[g * 2 + 1] - caps[g * 2])));
        else lumen_list_push(lst, lumen_nil());
    }
    return lst;
}
static LumenVal rx_replace_all_prog(const RxProg *rx, const char *t, size_t tn, const char *r, size_t rn) {
    JBuf out; jb_init(&out);
    size_t last_emit = 0, pos = 0;
    while (pos <= tn) {
        ptrdiff_t caps[RX_MAX_CAPS * 2];
        if (!rx_find_caps_from(rx, (const uint8_t *)t, tn, pos, caps)) break;
        size_t s = (size_t)caps[0], e = (size_t)caps[1];
        if (s > last_emit) jb_put_mem(&out, t + last_emit, s - last_emit);
        rx_expand_repl(t, caps, r, rn, &out);
        last_emit = e;
        if (e > s) pos = e;
        else if (s < tn) { size_t adv = rx_utf8_step(t, tn, s); jb_put_mem(&out, t + s, adv); last_emit = s + adv; pos = s + adv; }
        else break;
    }
    if (last_emit < tn) jb_put_mem(&out, t + last_emit, tn - last_emit);
    LumenVal v = lumen_str_new_len(out.p, out.len); rt_scratch_xfree(out.p); return v;
}

LumenVal lumen_regex_captures(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0; const char *p = rt_str_ptr(pv, &pn), *t = rt_str_ptr(tv, &tn);
    RxProg rx; rx_compile(p, pn, &rx);
    LumenVal res = rx_caps_list(&rx, t, tn); free(rx.prog); return res;
}
LumenVal lumen_regex_match_compiled(LumenVal hv, LumenVal tv) {
    size_t tn = 0; lumen_require_int(hv, "regex: invalid handle");
    const char *t = rt_str_ptr(tv, &tn); const RxProg *rx = rx_get_handle(hv);
    size_t s = 0, e = 0; return lumen_bool(rx_find_from(rx, (const uint8_t *)t, tn, 0, &s, &e));
}
LumenVal lumen_regex_find_compiled(LumenVal hv, LumenVal tv) {
    size_t tn = 0; lumen_require_int(hv, "regex: invalid handle");
    const char *t = rt_str_ptr(tv, &tn); const RxProg *rx = rx_get_handle(hv);
    size_t s = 0, e = 0; return rx_find_from(rx, (const uint8_t *)t, tn, 0, &s, &e) ? lumen_str_new_len(t + s, e - s) : lumen_nil();
}
LumenVal lumen_regex_captures_compiled(LumenVal hv, LumenVal tv) {
    size_t tn = 0; lumen_require_int(hv, "regex: invalid handle");
    const char *t = rt_str_ptr(tv, &tn); const RxProg *rx = rx_get_handle(hv);
    return rx_caps_list(rx, t, tn);
}
LumenVal lumen_regex_replace_compiled(LumenVal hv, LumenVal tv, LumenVal rv) {
    const RxProg *rx = rx_get_handle(hv); size_t tn = 0, rn = 0;
    const char *t = rt_str_ptr(tv, &tn), *r = rt_str_ptr(rv, &rn);
    return rx_replace_all_prog(rx, t, tn, r, rn);
}

LumenVal lumen_regex_replace(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    rx_compile(p, pn, &rx);
    ptrdiff_t caps[RX_MAX_CAPS * 2];
    if (!rx_find_caps_from(&rx, (const uint8_t *)t, tn, 0, caps)) {
        free(rx.prog);
        return lumen_str_new_len(t, tn);
    }
    free(rx.prog);
    JBuf out; jb_init(&out);
    size_t s = (size_t)caps[0], e = (size_t)caps[1];
    if (s) jb_put_mem(&out, t, s);
    rx_expand_repl(t, caps, r, rn, &out);
    if (tn > e) jb_put_mem(&out, t + e, tn - e);
    LumenVal v = lumen_str_new_len(out.p, out.len);
    rt_scratch_xfree(out.p);
    return v;
}

LumenVal lumen_regex_replace_all(LumenVal pv, LumenVal tv, LumenVal rv) {
    size_t pn = 0, tn = 0, rn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    const char *r = rt_str_ptr(rv, &rn);
    RxProg rx;
    rx_compile(p, pn, &rx);
    LumenVal v = rx_replace_all_prog(&rx, t, tn, r, rn);
    free(rx.prog);
    return v;
}

LumenVal lumen_regex_split(LumenVal pv, LumenVal tv) {
    size_t pn = 0, tn = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *t = rt_str_ptr(tv, &tn);
    LumenVal lst = lumen_list_new(0);
    RxProg rx;
    rx_compile(p, pn, &rx);
    size_t last = 0, pos = 0;
    while (pos <= tn) {
        size_t s = 0, e = 0;
        if (!rx_find_from(&rx, (const uint8_t *)t, tn, pos, &s, &e)) break;
        if (e == s && s == last && s < tn) { pos = s + rx_utf8_step(t, tn, s); continue; }
        lumen_list_push(lst, lumen_str_new_len(t + last, s - last));
        last = e;
        if (e > s) pos = e;
        else if (s < tn) pos = s + rx_utf8_step(t, tn, s);
        else break;
    }
    lumen_list_push(lst, lumen_str_new_len(t + last, tn - last));
    free(rx.prog);
    return lst;
}
