/* tar and zip archives of `compress`. `lumen run` has the same functions in
   src/stdlib_l2/tar_zip.rs. */

#define TAR_BLOCK 512

/* The header of one entry. `name` is cut to the field; a longer one is in a
   record in front of it. */
static void tar_header(L2BBuf *out, const char *name, size_t name_len, size_t size, char kind) {
    uint8_t hdr[TAR_BLOCK];
    memset(hdr, 0, sizeof hdr);
    memcpy(hdr, name, name_len < 100 ? name_len : 100);
    memcpy(hdr + 100, "0000644\0", 8);
    memcpy(hdr + 108, "0000000\0", 8);
    memcpy(hdr + 116, "0000000\0", 8);
    snprintf((char *)(hdr + 124), 12, "%011llo", (unsigned long long)size);
    memcpy(hdr + 136, "00000000000\0", 12);
    memset(hdr + 148, ' ', 8);
    hdr[156] = (uint8_t)kind;
    memcpy(hdr + 257, "ustar\0", 6);
    memcpy(hdr + 263, "00", 2);
    unsigned sum = 0;
    for (int i = 0; i < TAR_BLOCK; i++) sum += hdr[i];
    snprintf((char *)(hdr + 148), 8, "%06o", sum);
    hdr[155] = ' ';
    l2b_mem(out, hdr, sizeof hdr);
}

static void tar_data(L2BBuf *out, const void *data, size_t n) {
    static const uint8_t zero[TAR_BLOCK];
    l2b_mem(out, data, n);
    if (n % TAR_BLOCK) l2b_mem(out, zero, TAR_BLOCK - n % TAR_BLOCK);
}

/* "<length> path=<name>\n", where the length counts its own digits too. */
static void pax_path(L2BBuf *record, const char *name, size_t name_len) {
    size_t rest = name_len + strlen(" path=\n"), len = rest;
    char start[32];
    for (;;) {
        int digits = snprintf(start, sizeof start, "%zu", len);
        if (len == rest + (size_t)digits) break;
        len = rest + (size_t)digits;
    }
    l2b_init(record);
    l2b_mem(record, start, strlen(start));
    l2b_mem(record, " path=", 6);
    l2b_mem(record, name, name_len);
    l2b_mem(record, "\n", 1);
}

LumenVal lumen_compress_tar_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.tar_pack: expected map<str, str|bytes>");
    L2BBuf out;
    l2b_init(&out);
    size_t cursor = 0;
    const LumenMapEntry *e;
    while ((e = map_next_entry((LumenMap *)unbox_ptr(mv), &cursor))) {
        size_t nl = 0, n = 0;
        LumenVal key = lumen_to_str(e->key);
        const char *name = rt_str_ptr(key, &nl);
        uint8_t *data = rt_extract_bytes(e->val, &n, "compress.tar_pack");
        if ((uint64_t)n >= (uint64_t)1 << 33) lumen_die("compress.tar_pack: a file has 8 GB or more");
        if (nl > 100) {
            L2BBuf record;
            pax_path(&record, name, nl);
            tar_header(&out, "PaxHeader", 9, record.len, 'x');
            tar_data(&out, record.p, record.len);
            rt_scratch_free(record.p);
        }
        tar_header(&out, name, nl, n, '0');
        tar_data(&out, data, n);
        rt_scratch_free(data);
    }
    static const uint8_t end[2 * TAR_BLOCK];
    l2b_mem(&out, end, sizeof end);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(out.p);
    return v;
}

/* Octal digits, with spaces or zero bytes around them. */
static int tar_number(const uint8_t *field, size_t n, size_t *out) {
    size_t i = 0, v = 0;
    while (i < n && field[i] == ' ') i++;
    while (i < n && field[i] >= '0' && field[i] <= '7') v = v * 8 + (size_t)(field[i++] - '0');
    while (i < n && (field[i] == ' ' || field[i] == 0)) i++;
    *out = v;
    return i == n;
}

/* A text inside the archive. */
typedef struct { const uint8_t *p; size_t len; } TarText;

static TarText tar_text(const uint8_t *p, size_t n) {
    TarText t = { p, 0 };
    while (t.len < n && p[t.len]) t.len++;
    return t;
}

/* What the records in front of an entry say about it. */
typedef struct {
    TarText name, link;   /* p is NULL if there is none */
    size_t size;
    int has_size;
} TarNext;

/* A decimal number, 0 if it is none or has more than 18 digits. */
static int pax_number(const uint8_t *p, size_t n, size_t *out) {
    size_t v = 0;
    if (!n || n > 18) return 0;
    for (size_t i = 0; i < n; i++) {
        if (p[i] < '0' || p[i] > '9') return 0;
        v = v * 10 + (size_t)(p[i] - '0');
    }
    *out = v;
    return 1;
}

/* Reads the records "<length> <key>=<value>\n" that describe the next entry. */
static int pax_records(const uint8_t *p, size_t n, TarNext *next) {
    while (n) {
        size_t digits = 0, len;
        while (digits < n && p[digits] >= '0' && p[digits] <= '9') digits++;
        if (!pax_number(p, digits, &len) || len > n || len < digits + 3 || p[digits] != ' ' || p[len - 1] != '\n') return 0;
        const uint8_t *key = p + digits + 1, *end = p + len - 1;
        const uint8_t *eq = memchr(key, '=', (size_t)(end - key));
        if (!eq) return 0;
        TarText value = { eq + 1, (size_t)(end - eq - 1) };
        size_t kl = (size_t)(eq - key);
        if (kl == 4 && !memcmp(key, "path", 4)) next->name = value;
        else if (kl == 8 && !memcmp(key, "linkpath", 8)) next->link = value;
        else if (kl == 4 && !memcmp(key, "size", 4)) {
            if (!pax_number(value.p, value.len, &next->size)) return 0;
            next->has_size = 1;
        }
        p += len;
        n -= len;
    }
    return 1;
}

static LumenVal tar_name(const uint8_t *hdr, TarText given, int folder) {
    L2BBuf name;
    l2b_init(&name);
    if (given.p) {
        l2b_mem(&name, given.p, given.len);
    } else {
        TarText prefix = tar_text(hdr + 345, memcmp(hdr + 257, "ustar\0", 6) ? 0 : 155), rest = tar_text(hdr, 100);
        l2b_mem(&name, prefix.p, prefix.len);
        if (prefix.len) l2b_push(&name, '/');
        l2b_mem(&name, rest.p, rest.len);
    }
    if (folder && (!name.len || name.p[name.len - 1] != '/')) l2b_push(&name, '/');
    LumenVal v = lumen_str_new_len((const char *)name.p, name.len);
    rt_scratch_free(name.p);
    return v;
}

LumenVal lumen_compress_tar_unpack(LumenVal xv) {
    const char *cut = "compress.tar_unpack: not a tar archive, or cut off";
    const char *damaged = "compress.tar_unpack: a header is damaged";
    size_t n = 0, pos = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, "compress.tar_unpack");
    LumenVal m = lumen_map_new();
    TarNext next = { { NULL, 0 }, { NULL, 0 }, 0, 0 };
    for (;;) {
        if (n - pos < TAR_BLOCK) lumen_die(cut);
        const uint8_t *hdr = d + pos;
        pos += TAR_BLOCK;
        size_t sum = 0, own, size;
        for (int i = 0; i < TAR_BLOCK; i++) sum += hdr[i];
        if (!sum) break;
        /* The sum is made with spaces in its own field. */
        for (int i = 148; i < 156; i++) sum = sum - hdr[i] + ' ';
        if (!tar_number(hdr + 148, 8, &own) || own != sum) lumen_die(pos == TAR_BLOCK ? cut : damaged);
        if (!tar_number(hdr + 124, 12, &size)) lumen_die("compress.tar_unpack: the size of an entry is not an octal number");
        int kind = hdr[156];
        if (next.has_size && kind != 'x' && kind != 'g' && kind != 'L' && kind != 'K') size = next.size;
        if (size > n - pos) lumen_die(cut);
        const uint8_t *body = d + pos;
        size_t blocks = (size + TAR_BLOCK - 1) / TAR_BLOCK * TAR_BLOCK;
        pos = blocks > n - pos ? n : pos + blocks;
        if (kind == 'x') {
            if (!pax_records(body, size, &next)) lumen_die(damaged);
        } else if (kind == 'L') {
            next.name = tar_text(body, size);
        } else if (kind == 'K') {
            next.link = tar_text(body, size);
        } else if (kind != 'g') {
            LumenVal name = tar_name(hdr, next.name, kind == '5');
            if (kind == '1') {
                TarText to = next.link.p ? next.link : tar_text(hdr + 157, 100);
                LumenVal target = lumen_str_new_len((const char *)to.p, to.len);
                if (!lumen_truthy(lumen_map_has(m, target))) lumen_die("compress.tar_unpack: a link to a file that is not in front of it");
                lumen_map_set(m, name, lumen_map_get(m, target));
            } else if (kind == 'S') {
                lumen_die("compress.tar_unpack: sparse files are not supported");
            } else if (kind != '2' && kind != '3' && kind != '4' && kind != '6') {   /* symbolic links, devices and pipes */
                lumen_map_set(m, name, l2_bytes_to_list(body, size));
            }
            memset(&next, 0, sizeof next);
        }
    }
    rt_scratch_free(d);
    return m;
}

#define ZIP_FILE 0x04034b50U
#define ZIP_ENTRY 0x02014b50U
#define ZIP_END 0x06054b50U

LumenVal lumen_compress_zip_pack(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("compress.zip_pack: expected map<str, str|bytes>");
    LumenMap *m = (LumenMap *)unbox_ptr(mv);
    if (m->len > 65535) lumen_die("compress.zip_pack: more than 65535 files");
    L2BBuf out, table;
    l2b_init(&out);
    l2b_init(&table);
    size_t cursor = 0;
    const LumenMapEntry *e;
    while ((e = map_next_entry(m, &cursor))) {
        size_t nl = 0, n = 0, packed_len = 0;
        LumenVal key = lumen_to_str(e->key);
        const char *name = rt_str_ptr(key, &nl);
        if (nl > 65535) lumen_die("compress.zip_pack: a name is longer than 65535 bytes");
        uint8_t *raw = rt_extract_bytes(e->val, &n, "compress.zip_pack");
        uint8_t *packed = l2_deflate_raw(raw, n, &packed_len);
        if ((uint64_t)out.len + (n > packed_len ? n : packed_len) + nl + 30 > 0xffff0000u) {
            free(packed);
            lumen_die("compress.zip_pack: the archive has 4 GB or more");
        }
        int utf8 = 0;
        for (size_t i = 0; i < nl; i++) utf8 |= (uint8_t)name[i] >= 0x80;
        /* What the file and its entry in the table have in common. */
        uint8_t common[26];
        memset(common, 0, sizeof common);
        l2_w16le(common, 20);                       /* needs version 2.0 */
        l2_w16le(common + 2, utf8 ? 0x800 : 0);     /* the name is UTF-8 */
        l2_w16le(common + 4, 8);                    /* deflate */
        l2_w16le(common + 8, 0x21);                 /* 1980-01-01, the first date that there is */
        l2_w32le(common + 10, l2_crc32_raw(raw, n));
        l2_w32le(common + 14, (uint32_t)packed_len);
        l2_w32le(common + 18, (uint32_t)n);
        l2_w16le(common + 22, (uint16_t)nl);

        uint8_t entry[6], rest[14];
        l2_w32le(entry, ZIP_ENTRY);
        l2_w16le(entry + 4, 20);
        memset(rest, 0, sizeof rest);
        l2_w32le(rest + 10, (uint32_t)out.len);
        l2b_mem(&table, entry, sizeof entry);
        l2b_mem(&table, common, sizeof common);
        l2b_mem(&table, rest, sizeof rest);
        l2b_mem(&table, name, nl);

        l2_w32le(entry, ZIP_FILE);
        l2b_mem(&out, entry, 4);
        l2b_mem(&out, common, sizeof common);
        l2b_mem(&out, name, nl);
        l2b_mem(&out, packed, packed_len);
        free(packed);
        rt_scratch_free(raw);
    }
    uint8_t end[22];
    memset(end, 0, sizeof end);
    l2_w32le(end, ZIP_END);
    l2_w16le(end + 8, (uint16_t)m->len);
    l2_w16le(end + 10, (uint16_t)m->len);
    l2_w32le(end + 12, (uint32_t)table.len);
    l2_w32le(end + 16, (uint32_t)out.len);
    l2b_mem(&out, table.p, table.len);
    l2b_mem(&out, end, sizeof end);
    LumenVal v = l2_bytes_to_list(out.p, out.len);
    rt_scratch_free(table.p);
    rt_scratch_free(out.p);
    return v;
}

/* The table at the end of the archive says what is in it. The headers in
   front of the files repeat it, but a program that writes to a stream leaves
   the sizes out there. */
static LumenVal zip_unpack(LumenVal xv, size_t max, const char *who) {
    const char *cut = "compress.zip_unpack: not a zip archive, or cut off";
    const char *damaged = "compress.zip_unpack: the table of files is damaged";
    size_t n = 0;
    uint8_t *d = rt_extract_bytes(xv, &n, who);
    /* The end record has 22 bytes and a comment of up to 65535. */
    if (n < 22) lumen_die(cut);
    size_t last = n - 22, end = last;
    while (l2_r32le(d + end) != ZIP_END || l2_r16le(d + end + 20) != last - end) {
        if (!end || last - end >= 65535) lumen_die(cut);
        end--;
    }
    size_t count = l2_r16le(d + end + 10), size = l2_r32le(d + end + 12), offset = l2_r32le(d + end + 16);
    if (count == 0xffff || size == 0xffffffffu || offset == 0xffffffffu) lumen_die("compress.zip_unpack: zip64 archives are not supported");
    if (size > end || offset > end - size) lumen_die(damaged);
    size_t table = end - size, front = table - offset;   /* other data can stand in front of the archive */
    LumenVal m = lumen_map_new();
    size_t pos = table;
    for (size_t i = 0; i < count; i++) {
        if (end - pos < 46 || l2_r32le(d + pos) != ZIP_ENTRY) lumen_die(damaged);
        const uint8_t *entry = d + pos, *name = entry + 46;
        size_t nl = l2_r16le(entry + 28), all = 46 + nl + l2_r16le(entry + 30) + l2_r16le(entry + 32);
        if (all > end - pos) lumen_die(damaged);
        pos += all;

        size_t file = l2_r32le(entry + 42), packed_len = l2_r32le(entry + 20);
        if (file > table - front || table - front - file < 30) lumen_die(damaged);
        file += front;
        size_t left = table - file - 30;
        if (l2_r32le(d + file) != ZIP_FILE || l2_r16le(d + file + 26) != nl) lumen_die(damaged);
        size_t before = nl + l2_r16le(d + file + 28);
        if (before > left || packed_len > left - before || memcmp(d + file + 30, name, nl)) lumen_die(damaged);
        if (l2_r16le(entry + 8) & 1) lumen_die("compress.zip_unpack: a file is encrypted");
        const uint8_t *packed = d + file + 30 + before;
        uint8_t *raw;
        size_t raw_len = 0;
        unsigned method = l2_r16le(entry + 10);
        if (method == 0) {
            l2_unpack_limit(packed_len, max);
            raw = (uint8_t *)rt_alloc(packed_len);
            memcpy(raw, packed, packed_len);
            raw_len = packed_len;
        } else if (method == 8) {
            raw = l2_inflate_raw(packed, packed_len, max, &raw_len);
        } else {
            char msg[64];
            snprintf(msg, sizeof msg, "compress.zip_unpack: unsupported method %u", method);
            lumen_die(msg);
        }
        max -= raw_len;   /* what the other files may take */
        if (raw_len != l2_r32le(entry + 24) || l2_crc32_raw(raw, raw_len) != l2_r32le(entry + 16)) {
            free(raw);
            lumen_die("compress.zip_unpack: the data of a file is damaged");
        }
        lumen_map_set(m, lumen_str_new_len((const char *)name, nl), l2_bytes_to_list(raw, raw_len));
        free(raw);
    }
    if (pos != end) lumen_die(damaged);
    rt_scratch_free(d);
    return m;
}
LumenVal lumen_compress_zip_unpack(LumenVal xv) { return zip_unpack(xv, SIZE_MAX, "compress.zip_unpack"); }
LumenVal lumen_compress_zip_unpack_max(LumenVal xv, LumenVal mv) {
    const char *who = "compress.zip_unpack_max";
    return zip_unpack(xv, l2_max_bytes(mv, who), who);
}
