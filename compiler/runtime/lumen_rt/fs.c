
/* ============================================================================
 * Wave C stdlib runtime support (path, fs, bits, bytes, crypto, regex, proc, http)
 * ========================================================================== */

/* A malloc'd copy of a string or byte list, recorded as scratch: release it
   with rt_scratch_free, never free(). Any other value is an error in `who`,
   as in val_bytes in builtins.rs: a missing key must not pass for an empty one. */
static uint8_t *rt_extract_bytes(LumenVal v, size_t *out_len, const char *who) {
    if (lumen_is_ptr(v)) {
        LumenObj *o = (LumenObj *)unbox_ptr(v);
        if (o && o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            uint8_t *buf = (uint8_t *)malloc(s->len ? s->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            if (s->len) memcpy(buf, s->data, s->len);
            *out_len = s->len;
            return rt_scratch_add(buf);
        }
        if (o && o->kind == OBJ_LIST) {
            LumenList *l = list_steady(box_ptr(o));
            uint8_t *buf = (uint8_t *)malloc(l->len ? l->len : 1);
            if (!buf) { *out_len = 0; return NULL; }
            for (size_t i = 0; i < l->len; i++) {
                buf[i] = (uint8_t)(lumen_to_int(l->items[i]) & 0xFF);
            }
            *out_len = l->len;
            return rt_scratch_add(buf);
        }
    }
    char msg[128];
    snprintf(msg, sizeof msg, "%s: expected string or list<int>", who);
    lumen_die(msg);
}

static const char *rt_str_ptr(LumenVal v, size_t *out_len) {
    LumenStr *s = as_str(v);
    if (out_len) *out_len = s->len;
    return s->data ? s->data : "";
}

/* The same for an argument that may be left out as nil. */
static const char *rt_opt_str_ptr(LumenVal v, size_t *out_len) {
    if (!lumen_is_nil(v)) return rt_str_ptr(v, out_len);
    *out_len = 0;
    return "";
}

/* ---- path.* ------------------------------------------------------------- */

static int rt_is_alpha(char c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
}

static size_t rt_path_root_len(const char *s, size_t len) {
    if (len >= 2 && rt_is_alpha(s[0]) && s[1] == ':') {
        return (len >= 3 && (s[2] == '/' || s[2] == '\\')) ? 3 : 2;
    }
    if (len >= 1 && (s[0] == '/' || s[0] == '\\')) return 1;
    return 0;
}

static char *rt_path_normalize_cstr(const char *p, size_t len, size_t *out_len) {
    char *fwd = (char *)rt_alloc(len + 1);
    for (size_t i = 0; i < len; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[len] = '\0';

    size_t rlen = rt_path_root_len(fwd, len);
    int abs_root = (rlen == 1) || (rlen == 3 && fwd[1] == ':' && fwd[2] == '/');

    /* The parts of the result, each with its length: a name can hold any byte. */
    typedef struct { const char *s; size_t len; } Part;
    size_t cap = 16, count = 0, total = rlen + 2;
    Part *parts = (Part *)rt_alloc(cap * sizeof(Part));
    for (size_t i = rlen; i < len;) {
        const char *slash = (const char *)memchr(fwd + i, '/', len - i);
        Part part = { fwd + i, slash ? (size_t)(slash - (fwd + i)) : len - i };
        i += part.len + 1;
        int up = part.len == 2 && part.s[0] == '.' && part.s[1] == '.';
        if (part.len == 0 || (part.len == 1 && part.s[0] == '.')) continue;
        if (up && count > 0 && !(parts[count - 1].len == 2 && memcmp(parts[count - 1].s, "..", 2) == 0)) { count--; continue; }
        if (up && abs_root) continue;
        if (count == cap) { cap *= 2; parts = (Part *)rt_grow(parts, cap * sizeof(Part)); }
        parts[count++] = part;
        total += part.len + 1;
    }

    char *res = (char *)rt_alloc(total);
    size_t pos = 0;
    for (size_t k = 0; k < rlen; k++) res[pos++] = fwd[k];
    for (size_t k = 0; k < count; k++) {
        if (k > 0) res[pos++] = '/';
        memcpy(res + pos, parts[k].s, parts[k].len);
        pos += parts[k].len;
    }
    if (pos == 0) { res[pos++] = '.'; }
    res[pos] = '\0';
    free(parts);
    free(fwd);
    if (out_len) *out_len = pos;
    return res;
}

static int rt_path_is_abs_c(const char *p, size_t len) {
    if (len >= 1 && (p[0] == '/' || p[0] == '\\')) return 1;
    if (len >= 3 && rt_is_alpha(p[0]) && p[1] == ':' && (p[2] == '/' || p[2] == '\\')) return 1;
    return 0;
}

LumenVal lumen_path_normalize(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    size_t on = 0;
    char *r = rt_path_normalize_cstr(p, n, &on);
    LumenVal v = lumen_str_new_len(r, on);
    free(r);
    return v;
}

LumenVal lumen_path_is_abs(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    return lumen_bool(rt_path_is_abs_c(p, n));
}

LumenVal lumen_path_join(LumenVal av, LumenVal bv) {
    size_t n1 = 0, n2 = 0;
    const char *p1 = rt_str_ptr(av, &n1);
    const char *p2 = rt_str_ptr(bv, &n2);
    if (n2 == 0) return lumen_path_normalize(av);
    if (rt_path_is_abs_c(p2, n2) || n1 == 0) return lumen_path_normalize(bv);
    char *tmp = (char *)rt_alloc(n1 + n2 + 2);
    memcpy(tmp, p1, n1);
    tmp[n1] = '/';
    memcpy(tmp + n1 + 1, p2, n2);
    tmp[n1 + 1 + n2] = '\0';
    size_t on = 0;
    char *norm = rt_path_normalize_cstr(tmp, n1 + 1 + n2, &on);
    LumenVal v = lumen_str_new_len(norm, on);
    free(norm);
    free(tmp);
    return v;
}

LumenVal lumen_path_dirname(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *fwd = (char *)rt_alloc(n + 1);
    for (size_t i = 0; i < n; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[n] = '\0';
    size_t rlen = rt_path_root_len(fwd, n);
    size_t end = n;
    while (end > rlen && fwd[end - 1] == '/') end--;
    LumenVal out;
    if (end == rlen) {
        out = lumen_str_new_len(fwd, rlen);
    } else {
        size_t slash = (size_t)-1;
        for (size_t i = end; i > 0; i--) {
            if (fwd[i - 1] == '/') { slash = i - 1; break; }
        }
        if (slash == (size_t)-1 || slash < rlen) {
            out = lumen_str_new_len(fwd, rlen);
        } else {
            out = lumen_str_new_len(fwd, slash);
        }
    }
    free(fwd);
    return out;
}

static char *rt_basename_alloc(const char *p, size_t n, size_t *out_len) {
    char *fwd = (char *)rt_alloc(n + 1);
    for (size_t i = 0; i < n; i++) fwd[i] = (p[i] == '\\') ? '/' : p[i];
    fwd[n] = '\0';
    size_t rlen = rt_path_root_len(fwd, n);
    size_t end = n;
    while (end > rlen && fwd[end - 1] == '/') end--;
    char *res;
    if (end == rlen) {
        res = (char *)rt_alloc(1);
        res[0] = '\0';
        *out_len = 0;
    } else {
        size_t start = rlen;
        for (size_t i = end; i > rlen; i--) {
            if (fwd[i - 1] == '/') { start = i; break; }
        }
        size_t bl = end - start;
        res = (char *)rt_alloc(bl + 1);
        memcpy(res, fwd + start, bl);
        res[bl] = '\0';
        *out_len = bl;
    }
    free(fwd);
    return res;
}

LumenVal lumen_path_basename(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    LumenVal v = lumen_str_new_len(b, bn);
    free(b);
    return v;
}

LumenVal lumen_path_stem(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    size_t dot = bn;
    for (size_t i = bn; i > 0; i--) {
        if (b[i - 1] == '.') {
            if (i - 1 > 0) dot = i - 1;
            break;
        }
    }
    LumenVal v = lumen_str_new_len(b, dot);
    free(b);
    return v;
}

LumenVal lumen_path_ext(LumenVal pv) {
    size_t n = 0, bn = 0;
    const char *p = rt_str_ptr(pv, &n);
    char *b = rt_basename_alloc(p, n, &bn);
    size_t dot = bn;
    for (size_t i = bn; i > 0; i--) {
        if (b[i - 1] == '.') {
            if (i - 1 > 0) dot = i - 1;
            break;
        }
    }
    LumenVal v = (dot < bn) ? lumen_str_new_len(b + dot, bn - dot) : lumen_str_new_len("", 0);
    free(b);
    return v;
}

LumenVal lumen_path_with_ext(LumenVal pv, LumenVal ev) {
    size_t pn = 0, en = 0;
    const char *p = rt_str_ptr(pv, &pn);
    const char *ext = rt_str_ptr(ev, &en);
    LumenVal dirv = lumen_path_dirname(pv);
    LumenVal stemv = lumen_path_stem(pv);
    size_t dn = 0, sn = 0;
    const char *dir = rt_str_ptr(dirv, &dn);
    const char *stem = rt_str_ptr(stemv, &sn);
    (void)p; (void)pn;
    size_t cap = dn + sn + en + 4;
    char *buf = (char *)rt_alloc(cap);
    size_t pos = 0;
    if (dn > 0) {
        memcpy(buf + pos, dir, dn);
        pos += dn;
        if (buf[pos - 1] != '/') buf[pos++] = '/';
    }
    memcpy(buf + pos, stem, sn);
    pos += sn;
    if (en > 0) {
        if (ext[0] != '.') buf[pos++] = '.';
        memcpy(buf + pos, ext, en);
        pos += en;
    }
    buf[pos] = '\0';
    LumenVal out = lumen_str_new_len(buf, pos);
    free(buf);
    return out;
}

LumenVal lumen_path_abs(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    if (rt_path_is_abs_c(p, n)) return lumen_path_normalize(pv);
    char cwd[4096];
    if (!getcwd(cwd, sizeof(cwd))) return lumen_path_normalize(pv);
    size_t cn = strlen(cwd);
    char *tmp = (char *)rt_alloc(cn + n + 2);
    memcpy(tmp, cwd, cn);
    tmp[cn] = '/';
    memcpy(tmp + cn + 1, p, n);
    tmp[cn + 1 + n] = '\0';
    size_t on = 0;
    char *norm = rt_path_normalize_cstr(tmp, cn + 1 + n, &on);
    LumenVal v = lumen_str_new_len(norm, on);
    free(norm);
    free(tmp);
    return v;
}

/* ---- fs.* --------------------------------------------------------------- */

LumenVal lumen_fs_read_text(LumenVal pv) { return lumen_os_read(pv); }
LumenVal lumen_fs_write_text(LumenVal pv, LumenVal tv) { return lumen_os_write(pv, tv); }
LumenVal lumen_fs_append_text(LumenVal pv, LumenVal tv) { return lumen_os_append(pv, tv); }
LumenVal lumen_fs_exists(LumenVal pv) { return lumen_os_exists(pv); }
LumenVal lumen_fs_is_file(LumenVal pv) { return lumen_os_is_file(pv); }
LumenVal lumen_fs_is_dir(LumenVal pv) { return lumen_os_is_dir(pv); }
/* Make a new, renamed or removed name in directory `pv` survive a power
 * failure. Windows has no call for it; there a rename is written through. */
LumenVal lumen_fs_sync_dir(LumenVal pv) {
    const char *p = rt_text_arg(pv);
#ifdef _WIN32
    wchar_t *wide = lumen_wide(p);
    DWORD attributes = wide ? GetFileAttributesW(wide) : INVALID_FILE_ATTRIBUTES;
    free(wide);
    return lumen_bool(attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY));
#else
    int fd = open(p, O_RDONLY | O_DIRECTORY);
    if (fd < 0) return lumen_bool(0);
    int ok = fsync(fd) == 0;
    close(fd);
    return lumen_bool(ok);
#endif
}
LumenVal lumen_fs_rename(LumenVal a, LumenVal b) { return lumen_os_rename(a, b); }
LumenVal lumen_fs_list(LumenVal pv) { return lumen_os_listdir(pv); }

LumenVal lumen_fs_read_bytes(LumenVal pv) {
    FILE *f = fopen(rt_text_arg(pv), "rb");
    if (!f) return lumen_nil();
    lumen_fseek(f, 0, SEEK_END);
    int64_t sz = lumen_ftell(f);
    lumen_fseek(f, 0, SEEK_SET);
    if (sz < 0) sz = 0;
    LumenVal lst = lumen_list_new((int64_t)sz);
    uint8_t buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        for (size_t i = 0; i < n; i++) lumen_list_push(lst, lumen_from_int((int64_t)buf[i]));
    }
    fclose(f);
    return lst;
}

LumenVal lumen_fs_write_bytes(LumenVal pv, LumenVal dv) {
    size_t len = 0;
    uint8_t *data = rt_extract_bytes(dv, &len, "fs.write_bytes");
    FILE *f = fopen(rt_text_arg(pv), "wb");
    if (!f) { rt_scratch_free(data); return lumen_false(); }
    size_t wrote = len ? fwrite(data, 1, len, f) : 0;
    int ok = (fclose(f) == 0) && (wrote == len);
    rt_scratch_free(data);
    return lumen_bool(ok);
}

LumenVal lumen_fs_size(LumenVal pv) {
    struct stat st;
    if (stat(rt_text_arg(pv), &st) != 0) return lumen_from_int(-1);
    if ((st.st_mode & S_IFMT) != S_IFREG) return lumen_from_int(-1);
    return lumen_from_int((int64_t)st.st_size);
}

static int rt_mkdir_one(const char *p) {
#ifdef _WIN32
    return mkdir(p) == 0;
#else
    return mkdir(p, 0777) == 0;
#endif
}

LumenVal lumen_fs_mkdir_all(LumenVal pv) {
    size_t n = 0;
    const char *p = rt_str_ptr(pv, &n);
    if (n == 0) return lumen_false();
    char *buf = (char *)rt_alloc(n + 1);
    for (size_t i = 0; i < n; i++) buf[i] = (p[i] == '\\') ? '/' : p[i];
    buf[n] = '\0';
    size_t rlen = rt_path_root_len(buf, n);
    for (size_t i = rlen ? rlen : 1; i <= n; i++) {
        if (buf[i] == '/' || buf[i] == '\0') {
            char saved = buf[i];
            buf[i] = '\0';
            if (buf[0] != '\0') {
                struct stat st;
                if (stat(buf, &st) != 0) {
                    if (!rt_mkdir_one(buf)) { free(buf); return lumen_false(); }
                } else if ((st.st_mode & S_IFMT) != S_IFDIR) {
                    free(buf);
                    return lumen_false();
                }
            }
            buf[i] = saved;
        }
    }
    free(buf);
    return lumen_true();
}

LumenVal lumen_fs_remove(LumenVal pv) {
    const char *p = rt_text_arg(pv);
    if (remove(p) == 0) return lumen_true();
    return lumen_bool(rmdir(p) == 0);
}

static int rt_remove_all_rec(const char *p) {
    struct stat st;
    if (stat(p, &st) != 0) return 0;
    if ((st.st_mode & S_IFMT) != S_IFDIR) return remove(p) == 0;
    DIR *d = opendir(p);
    if (!d) return 0;
    struct dirent *e;
    int ok = 1;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        size_t lp = strlen(p), ln = strlen(e->d_name);
        char *sub = (char *)rt_alloc(lp + ln + 2);
        snprintf(sub, lp + ln + 2, "%s/%s", p, e->d_name);
        if (!rt_remove_all_rec(sub)) ok = 0;
        free(sub);
    }
    closedir(d);
    if (rmdir(p) != 0) ok = 0;
    return ok;
}

LumenVal lumen_fs_remove_all(LumenVal pv) {
    return lumen_bool(rt_remove_all_rec(rt_text_arg(pv)));
}

LumenVal lumen_fs_copy(LumenVal sv, LumenVal dv) {
    const char *from = rt_text_arg(sv), *to = rt_text_arg(dv);
    FILE *in = fopen(from, "rb");
    if (!in) return lumen_false();
    FILE *out = fopen(to, "wb");
    if (!out) { fclose(in); return lumen_false(); }
    char buf[8192];
    size_t n;
    int ok = 1;
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) { ok = 0; break; }
    }
    if (ferror(in)) ok = 0;
    fclose(in);
    if (fclose(out) != 0) ok = 0;
    return lumen_bool(ok);
}

static int rt_walk_collect(const char *base, const char *rel, char ***arr, size_t *len, size_t *cap) {
    DIR *d = opendir(base);
    if (!d) return 0;
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        size_t lb = strlen(base), ln = strlen(e->d_name), lr = strlen(rel);
        char *full = (char *)rt_alloc(lb + ln + 2);
        snprintf(full, lb + ln + 2, "%s/%s", base, e->d_name);
        char *nrel = (char *)rt_alloc(lr + ln + 2);
        if (lr == 0) snprintf(nrel, lr + ln + 2, "%s", e->d_name);
        else snprintf(nrel, lr + ln + 2, "%s/%s", rel, e->d_name);
        struct stat st;
        if (stat(full, &st) == 0 && (st.st_mode & S_IFMT) == S_IFDIR) {
            rt_walk_collect(full, nrel, arr, len, cap);
            free(nrel);
        } else {
            if (*len == *cap) {
                *cap = (*cap == 0) ? 16 : (*cap * 2);
                *arr = (char **)realloc(*arr, *cap * sizeof(char *));
            }
            (*arr)[(*len)++] = nrel;
        }
        free(full);
    }
    closedir(d);
    return 1;
}

LumenVal lumen_fs_walk(LumenVal pv) {
    const char *root = rt_text_arg(pv);
    char **arr = NULL;
    size_t len = 0, cap = 0;
    if (!rt_walk_collect(root, "", &arr, &len, &cap)) {
        free(arr);
        return lumen_nil();
    }
    if (len > 1) qsort(arr, len, sizeof(char *), os_cmpstr);
    LumenVal lst = lumen_list_new((int64_t)len);
    for (size_t i = 0; i < len; i++) {
        lumen_list_push(lst, lumen_str_new(arr[i]));
        free(arr[i]);
    }
    free(arr);
    return lst;
}

LumenVal lumen_fs_temp_dir(void) {
#ifdef _WIN32
    wchar_t wide[MAX_PATH + 2];
    char buf[(MAX_PATH + 2) * 3];
    DWORD n = GetTempPathW(MAX_PATH + 1, wide);
    if (n > 0 && n <= MAX_PATH &&
        WideCharToMultiByte(CP_UTF8, 0, wide, -1, buf, (int)sizeof(buf), NULL, NULL)) {
        size_t on = 0;
        char *r = rt_path_normalize_cstr(buf, strlen(buf), &on);
        LumenVal v = lumen_str_new_len(r, on);
        free(r);
        return v;
    }
#endif
    const char *t = getenv("TMPDIR");
    if (!t || !*t) t = getenv("TEMP");
    if (!t || !*t) t = getenv("TMP");
    if (!t || !*t) t = "/tmp";
    size_t on = 0;
    char *r = rt_path_normalize_cstr(t, strlen(t), &on);
    LumenVal v = lumen_str_new_len(r, on);
    free(r);
    return v;
}

/* ---- bits.* ------------------------------------------------------------- */

LumenVal lumen_bits_popcount(LumenVal xv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.popcount");
    int c = 0;
    while (v) { v &= (v - 1); c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_clz32(LumenVal xv) {
    uint32_t v = (uint32_t)cut_arg(xv, "bits.clz32");
    if (v == 0) return lumen_from_int(32);
    int c = 0;
    while ((v & 0x80000000U) == 0) { v <<= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_ctz32(LumenVal xv) {
    uint32_t v = (uint32_t)cut_arg(xv, "bits.ctz32");
    if (v == 0) return lumen_from_int(32);
    int c = 0;
    while ((v & 1U) == 0) { v >>= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_rotl32(LumenVal xv, LumenVal nv) {
    uint32_t v = (uint32_t)cut_arg(xv, "bits.rotl32");
    uint32_t n = (uint32_t)(cut_arg(nv, "bits.rotl32") & 31);
    uint32_t r = n ? ((v << n) | (v >> (32 - n))) : v;
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_rotr32(LumenVal xv, LumenVal nv) {
    uint32_t v = (uint32_t)cut_arg(xv, "bits.rotr32");
    uint32_t n = (uint32_t)(cut_arg(nv, "bits.rotr32") & 31);
    uint32_t r = n ? ((v >> n) | (v << (32 - n))) : v;
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_bswap32(LumenVal xv) {
    uint32_t v = (uint32_t)cut_arg(xv, "bits.bswap32");
    uint32_t r = ((v & 0xFFU) << 24) | ((v & 0xFF00U) << 8) | ((v >> 8) & 0xFF00U) | ((v >> 24) & 0xFFU);
    return lumen_from_int((int64_t)(uint64_t)r);
}

LumenVal lumen_bits_bit_len(LumenVal xv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.bit_len");
    int c = 0;
    while (v) { v >>= 1; c++; }
    return lumen_from_int(c);
}

LumenVal lumen_bits_get(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.get");
    int64_t idx = cut_arg(iv, "bits.get");
    return lumen_bool(idx >= 0 && idx < 64 && ((v >> (unsigned)idx) & 1U) != 0);
}

LumenVal lumen_bits_set(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.set");
    int64_t idx = cut_arg(iv, "bits.set");
    if (idx >= 0 && idx < 64) v |= (UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

LumenVal lumen_bits_clear(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.clear");
    int64_t idx = cut_arg(iv, "bits.clear");
    if (idx >= 0 && idx < 64) v &= ~(UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

LumenVal lumen_bits_toggle(LumenVal xv, LumenVal iv) {
    uint64_t v = (uint64_t)cut_arg(xv, "bits.toggle");
    int64_t idx = cut_arg(iv, "bits.toggle");
    if (idx >= 0 && idx < 64) v ^= (UINT64_C(1) << (unsigned)idx);
    return lumen_from_int((int64_t)v);
}

uint16_t lumen_raw_f32_to_f16(float f) {
    uint32_t x;
    memcpy(&x, &f, 4);
    uint32_t sign = (x >> 16) & 0x8000u;
    uint32_t mant = x & 0x007FFFFFu;
    int32_t exp = (int32_t)((x >> 23) & 0xFFu);
    if (exp == 0xFF) {
        if (mant == 0) return (uint16_t)(sign | 0x7C00u);
        uint16_t nan_m = (uint16_t)(mant >> 13);
        return (uint16_t)(sign | 0x7C00u | (nan_m ? nan_m : 1u));
    }
    int32_t h_exp = exp - 127 + 15;
    if (h_exp >= 31) return (uint16_t)(sign | 0x7C00u);
    if (h_exp <= 0) {
        if (h_exp < -10) return (uint16_t)sign;
        uint32_t sig = mant | 0x00800000u;
        uint32_t shift = (uint32_t)(14 - h_exp);
        uint32_t half_m = sig >> shift;
        uint32_t rem = sig & ((1u << shift) - 1u);
        uint32_t mid = 1u << (shift - 1u);
        if (rem > mid || (rem == mid && (half_m & 1u))) half_m++;
        return (uint16_t)(sign | half_m);
    }
    uint32_t half_m = mant >> 13;
    uint32_t rem = mant & 0x1FFFu;
    if (rem > 0x1000u || (rem == 0x1000u && (half_m & 1u))) {
        half_m++;
        if (half_m == 0x0400u) {
            half_m = 0;
            h_exp++;
            if (h_exp >= 31) return (uint16_t)(sign | 0x7C00u);
        }
    }
    return (uint16_t)(sign | ((uint32_t)h_exp << 10) | half_m);
}

float lumen_raw_f16_to_f32(uint16_t h) {
    uint32_t sign = ((uint32_t)(h & 0x8000u)) << 16;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x03FFu;
    uint32_t f;
    if (exp == 0) {
        if (mant == 0) {
            f = sign;
        } else {
            exp = 1;
            while ((mant & 0x0400u) == 0) { mant <<= 1; exp--; }
            mant &= 0x03FFu;
            f = sign | ((exp + (127 - 15)) << 23) | (mant << 13);
        }
    } else if (exp == 31) {
        f = sign | 0x7F800000u | (mant << 13);
    } else {
        f = sign | ((exp + (127 - 15)) << 23) | (mant << 13);
    }
    float out;
    memcpy(&out, &f, 4);
    return out;
}

uint16_t lumen_raw_f32_to_bf16(float f) {
    uint32_t x;
    memcpy(&x, &f, 4);
    if ((x & 0x7FFFFFFFu) > 0x7F800000u) return (uint16_t)((x >> 16) | 0x0040u);
    uint32_t lsb = (x >> 16) & 1u;
    x += 0x7FFFu + lsb;
    return (uint16_t)(x >> 16);
}

float lumen_raw_bf16_to_f32(uint16_t b) {
    uint32_t x = ((uint32_t)b) << 16;
    float out;
    memcpy(&out, &x, 4);
    return out;
}

LumenVal lumen_bits_f64_to_u64(LumenVal xv) {
    double d = rt_number(xv, "bits.f64_to_u64");
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)u);
}

LumenVal lumen_bits_u64_to_f64(LumenVal uv) {
    uint64_t u = (uint64_t)cut_arg(uv, "bits.u64_to_f64");
    double d;
    memcpy(&d, &u, 8);
    return lumen_from_double(d);
}

LumenVal lumen_bits_f64_hi32(LumenVal xv) {
    double d = rt_number(xv, "bits.f64_hi32");
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)(uint32_t)(u >> 32));
}

LumenVal lumen_bits_f64_lo32(LumenVal xv) {
    double d = rt_number(xv, "bits.f64_lo32");
    uint64_t u;
    memcpy(&u, &d, 8);
    return lumen_from_int((int64_t)(uint32_t)(u & 0xFFFFFFFFu));
}

LumenVal lumen_bits_f64_from_parts(LumenVal hiv, LumenVal lov) {
    uint64_t hi = (uint64_t)(uint32_t)cut_arg(hiv, "bits.f64_from_parts");
    uint64_t lo = (uint64_t)(uint32_t)cut_arg(lov, "bits.f64_from_parts");
    uint64_t u = (hi << 32) | lo;
    double d;
    memcpy(&d, &u, 8);
    return lumen_from_double(d);
}

LumenVal lumen_bits_f32_to_u32(LumenVal xv) {
    float f = (float)rt_number(xv, "bits.f32_to_u32");
    uint32_t u;
    memcpy(&u, &f, 4);
    return lumen_from_int((int64_t)u);
}

LumenVal lumen_bits_u32_to_f32(LumenVal uv) {
    uint32_t u = (uint32_t)cut_arg(uv, "bits.u32_to_f32");
    float f;
    memcpy(&f, &u, 4);
    return lumen_from_double((double)f);
}

LumenVal lumen_bits_f32_to_f16(LumenVal xv) {
    return lumen_from_int((int64_t)lumen_raw_f32_to_f16((float)rt_number(xv, "bits.f32_to_f16")));
}

LumenVal lumen_bits_f16_to_f32(LumenVal hv) {
    return lumen_from_double((double)lumen_raw_f16_to_f32((uint16_t)cut_arg(hv, "bits.f16_to_f32")));
}

LumenVal lumen_bits_f32_to_bf16(LumenVal xv) {
    return lumen_from_int((int64_t)lumen_raw_f32_to_bf16((float)rt_number(xv, "bits.f32_to_bf16")));
}

LumenVal lumen_bits_bf16_to_f32(LumenVal hv) {
    return lumen_from_double((double)lumen_raw_bf16_to_f32((uint16_t)cut_arg(hv, "bits.bf16_to_f32")));
}
