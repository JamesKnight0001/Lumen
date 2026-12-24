
/* ---- url.* -------------------------------------------------------------- */

LumenVal lumen_url_encode(LumenVal sv) { return lumen_http_url_encode(sv); }
LumenVal lumen_url_decode(LumenVal sv) { return lumen_http_url_decode(sv); }

/* A port is written in digits only: nil for anything else. */
static LumenVal l2_port(const char *s, size_t n) {
    int64_t port = 0;
    if (n < 1 || n > 18) return lumen_nil();
    for (size_t i = 0; i < n; i++) {
        if (!l2_is_digit(s[i])) return lumen_nil();
        port = port * 10 + (s[i] - '0');
    }
    return lumen_from_int(port);
}
LumenVal lumen_url_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    l2_trim(&s, &n);
    const char *hash = (const char *)memchr(s, '#', n);
    LumenVal frag = lumen_str_new("");
    if (hash) { frag = lumen_str_new_len(hash + 1, n - (size_t)(hash + 1 - s)); n = (size_t)(hash - s); }
    const char *qm = (const char *)memchr(s, '?', n);
    LumenVal query = lumen_str_new("");
    if (qm) { query = lumen_str_new_len(qm + 1, n - (size_t)(qm + 1 - s)); n = (size_t)(qm - s); }
    const char *sc = NULL;
    for (size_t i = 0; i + 2 < n; i++) {
        if (s[i] == ':' && s[i+1] == '/' && s[i+2] == '/') { sc = s + i; break; }
    }
    LumenVal scheme = lumen_str_new(""), userinfo = lumen_str_new(""), host = lumen_str_new(""), port = lumen_nil(), path;
    if (sc) {
        size_t sn = (size_t)(sc - s);
        char *ls = (char *)rt_alloc(sn + 1);
        for (size_t i = 0; i < sn; i++) ls[i] = (s[i] >= 'A' && s[i] <= 'Z') ? (char)(s[i] + 32) : s[i];
        ls[sn] = 0; scheme = lumen_str_new_len(ls, sn); free(ls);
        const char *rest = sc + 3; size_t rn = n - (size_t)(rest - s);
        const char *slash = (const char *)memchr(rest, '/', rn);
        size_t auth_n = slash ? (size_t)(slash - rest) : rn;
        path = slash ? lumen_str_new_len(slash, rn - auth_n) : lumen_str_new("");
        const char *at = NULL;
        for (size_t i = auth_n; i > 0; i--) if (rest[i - 1] == '@') { at = rest + i - 1; break; }
        const char *hp = at ? (at + 1) : rest;
        size_t hpn = at ? (auth_n - (size_t)(hp - rest)) : auth_n;
        if (at) userinfo = lumen_str_new_len(rest, (size_t)(at - rest));
        if (hpn > 0 && hp[0] == '[') {
            const char *rb = (const char *)memchr(hp + 1, ']', hpn - 1);
            if (rb) {
                host = lumen_str_new_len(hp + 1, (size_t)(rb - (hp + 1)));
                size_t tn = hpn - (size_t)(rb + 1 - hp);
                if (tn >= 2 && rb[1] == ':') port = l2_port(rb + 2, tn - 1);
            } else { host = lumen_str_new_len(hp, hpn); }
        } else {
            const char *col = NULL;
            for (size_t i = hpn; i > 0; i--) if (hp[i - 1] == ':') { col = hp + i - 1; break; }
            if (col) {
                size_t pn = hpn - (size_t)(col + 1 - hp); int alld = (pn > 0);
                for (size_t i = 0; i < pn; i++) if (!l2_is_digit(col[1 + i])) { alld = 0; break; }
                if (alld) {
                    host = lumen_str_new_len(hp, (size_t)(col - hp));
                    port = l2_port(col + 1, pn);
                } else host = lumen_str_new_len(hp, hpn);
            } else host = lumen_str_new_len(hp, hpn);
        }
    } else {
        path = lumen_str_new_len(s, n);
    }
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("scheme"), scheme);
    lumen_map_set(m, lumen_str_new("userinfo"), userinfo);
    lumen_map_set(m, lumen_str_new("host"), host);
    lumen_map_set(m, lumen_str_new("port"), port);
    lumen_map_set(m, lumen_str_new("path"), path);
    lumen_map_set(m, lumen_str_new("query"), query);
    lumen_map_set(m, lumen_str_new("fragment"), frag);
    return m;
}

LumenVal lumen_url_build(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("url.build: expected map");
    JBuf b; jb_init(&b);
    LumenVal sc = lumen_map_get(mv, lumen_str_new("scheme"));
    LumenVal ui = lumen_map_get(mv, lumen_str_new("userinfo"));
    LumenVal ho = lumen_map_get(mv, lumen_str_new("host"));
    LumenVal po = lumen_map_get(mv, lumen_str_new("port"));
    LumenVal pa = lumen_map_get(mv, lumen_str_new("path"));
    LumenVal qu = lumen_map_get(mv, lumen_str_new("query"));
    LumenVal fr = lumen_map_get(mv, lumen_str_new("fragment"));
    size_t scn = 0, uin = 0, hon = 0, pan = 0, qun = 0, frn = 0;
    const char *scs = lumen_is_nil(sc) ? "" : rt_str_ptr(sc, &scn);
    const char *uis = lumen_is_nil(ui) ? "" : rt_str_ptr(ui, &uin);
    const char *hos = lumen_is_nil(ho) ? "" : rt_str_ptr(ho, &hon);
    const char *pas = lumen_is_nil(pa) ? "" : rt_str_ptr(pa, &pan);
    const char *qus = lumen_is_nil(qu) ? "" : rt_str_ptr(qu, &qun);
    const char *frs = lumen_is_nil(fr) ? "" : rt_str_ptr(fr, &frn);
    if (scn > 0) { jb_put_mem(&b, scs, scn); jb_puts(&b, "://"); }
    if (uin > 0) { jb_put_mem(&b, uis, uin); jb_putc(&b, '@'); }
    if (hon > 0 && memchr(hos, ':', hon) && hos[0] != '[') { jb_putc(&b, '['); jb_put_mem(&b, hos, hon); jb_putc(&b, ']'); }
    else if (hon > 0) jb_put_mem(&b, hos, hon);
    if (is_int(po) && lumen_to_int(po) > 0) { char pb[32]; snprintf(pb, sizeof pb, ":%lld", (long long)lumen_to_int(po)); jb_puts(&b, pb); }
    if (pan > 0) { if (hon > 0 && pas[0] != '/') jb_putc(&b, '/'); jb_put_mem(&b, pas, pan); }
    if (qun > 0) { if (qus[0] == '?') { qus++; qun--; } if (qun > 0) { jb_putc(&b, '?'); jb_put_mem(&b, qus, qun); } }
    if (frn > 0) { if (frs[0] == '#') { frs++; frn--; } if (frn > 0) { jb_putc(&b, '#'); jb_put_mem(&b, frs, frn); } }
    LumenVal v = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p); return v;
}

LumenVal lumen_url_query_parse(LumenVal sv) {
    size_t n = 0; const char *s = rt_str_ptr(sv, &n);
    if (n > 0 && s[0] == '?') { s++; n--; }
    LumenVal m = lumen_map_new();
    size_t pos = 0;
    while (pos < n) {
        size_t amp = pos; while (amp < n && s[amp] != '&') amp++;
        if (amp > pos) {
            const char *eq = (const char *)memchr(s + pos, '=', amp - pos);
            LumenVal rk = eq ? lumen_str_new_len(s + pos, (size_t)(eq - (s + pos))) : lumen_str_new_len(s + pos, amp - pos);
            LumenVal rv = eq ? lumen_str_new_len(eq + 1, amp - (size_t)(eq + 1 - s)) : lumen_str_new("");
            LumenVal dk = lumen_http_url_decode(rk);
            LumenVal dv = lumen_http_url_decode(rv);
            LumenVal lst = lumen_map_get(m, dk);
            if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                lst = lumen_list_new(1); lumen_map_set(m, dk, lst);
            }
            lumen_list_push(lst, dv);
        }
        pos = (amp < n) ? (amp + 1) : amp;
    }
    return m;
}

LumenVal lumen_url_query_build(LumenVal mv) {
    if (!lumen_is_ptr(mv) || obj_kind(mv) != OBJ_MAP) lumen_die("url.query_build: expected map");
    LumenMap *m = map_steady(mv);
    JBuf b; jb_init(&b);
    size_t cursor = 0; const LumenMapEntry *e; int first = 1;
    while ((e = map_next_entry(m, &cursor))) {
        LumenVal ek = lumen_http_url_encode(lumen_to_str(e->key));
        size_t ekn = 0; const char *eks = rt_str_ptr(ek, &ekn);
        if (lumen_is_ptr(e->val) && obj_kind(e->val) == OBJ_LIST) {
            LumenList *xl = list_steady(e->val);
            for (size_t i = 0; i < xl->len; i++) {
                if (!first) jb_putc(&b, '&');
                first = 0;
                LumenVal ev = lumen_http_url_encode(lumen_to_str(xl->items[i]));
                size_t evn = 0; const char *evs = rt_str_ptr(ev, &evn);
                jb_put_mem(&b, eks, ekn); jb_putc(&b, '='); jb_put_mem(&b, evs, evn);
            }
        } else {
            if (!first) jb_putc(&b, '&');
            first = 0;
            LumenVal ev = lumen_http_url_encode(lumen_to_str(e->val));
            size_t evn = 0; const char *evs = rt_str_ptr(ev, &evn);
            jb_put_mem(&b, eks, ekn); jb_putc(&b, '='); jb_put_mem(&b, evs, evn);
        }
    }
    LumenVal v = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p); return v;
}

/* ---- http.* Wave L.2b extensions & ws.* -------------------------------- */

#ifndef _WIN32
static LumenVal rt_posix_http_err(const char *msg, int wrap_result) {
    if (!wrap_result) return lumen_nil();
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(msg ? msg : "http error"));
    return m;
}
static int rt_posix_http_io_send(int fd, void *ssl, const char *p, size_t n) {
    size_t off = 0;
    while (off < n) {
        int ch = (n - off) > 32768 ? 32768 : (int)(n - off);
        int w = ssl ? gc_ossl_write(ssl, p + off, ch)
                    : (int)send(fd, p + off, (size_t)ch, LUMEN_SEND_FLAGS);
        if (w <= 0) {
            if (!ssl && w < 0 && errno == EINTR) continue;
            return 0;
        }
        off += (size_t)w;
    }
    return 1;
}
static int rt_posix_http_io_recv(int fd, void *ssl, char *buf, int cap) {
    for (;;) {
        int r = ssl ? gc_ossl_read(ssl, buf, cap)
                    : (int)recv(fd, buf, (size_t)cap, 0);
        if (!ssl && r < 0 && errno == EINTR) continue;
        return r;
    }
}
static int rt_posix_decode_chunked(const char *in, size_t len, L2BBuf *out) {
    size_t pos = 0;
    while (pos < len) {
        size_t le = pos;
        while (le + 1 < len && !(in[le] == '\r' && in[le + 1] == '\n')) le++;
        if (le + 1 >= len) return 0;
        size_t clen = 0; int any = 0;
        for (size_t k = pos; k < le; k++) {
            char c = in[k];
            if (c == ';') break;
            int d = -1;
            if (c >= '0' && c <= '9') d = c - '0';
            else if (c >= 'a' && c <= 'f') d = 10 + (c - 'a');
            else if (c >= 'A' && c <= 'F') d = 10 + (c - 'A');
            else if (c == ' ' || c == '\t') continue;
            else return 0;
            any = 1; clen = (clen << 4) | (size_t)d;
            if (clen > len) return 0;   /* also keeps clen from wrapping */
        }
        if (!any) return 0;
        pos = le + 2;
        if (clen == 0) return 1;
        if (pos + clen + 2 > len) return 0;
        l2b_mem(out, in + pos, clen);
        pos += clen + 2;
    }
    return 1;
}
static LumenVal rt_posix_http_request_ex_impl(const char *method, const char *url, LumenVal headers_val,
                                              const char *body, size_t body_len, int64_t timeout_ms, int wrap_result) {
    char *cur_url = strdup(url ? url : "");
    char *cur_method = strdup(method ? method : "GET");
    const char *cur_body = body;
    size_t cur_blen = body_len;
    for (int hop = 0; hop <= 5; hop++) {
        LumenVal pm = lumen_url_parse(lumen_str_new(cur_url));
        const char *scheme = lumen_cstr(lumen_map_get(pm, lumen_str_new("scheme")));
        const char *host = lumen_cstr(lumen_map_get(pm, lumen_str_new("host")));
        LumenVal pv = lumen_map_get(pm, lumen_str_new("port"));
        const char *path = lumen_cstr(lumen_map_get(pm, lumen_str_new("path")));
        const char *query = lumen_cstr(lumen_map_get(pm, lumen_str_new("query")));
        int is_https = strcmp(scheme, "https") == 0;
        int is_http = strcmp(scheme, "http") == 0;
        if ((!is_https && !is_http) || !host[0]) {
            free(cur_url); free(cur_method);
            return rt_posix_http_err("unsupported or invalid URL scheme", wrap_result);
        }
        uint16_t port = (is_int(pv) && lumen_to_int(pv) > 0) ? (uint16_t)lumen_to_int(pv) : (is_https ? 443 : 80);
        int fd = LUMEN_BAD_SOCK; void *ctx = NULL, *ssl = NULL;
        if (is_https) {
            if (!l2b_posix_tls_open(host, port, timeout_ms, &fd, &ctx, &ssl)) {
                free(cur_url); free(cur_method);
                return rt_posix_http_err("TLS handshake or connect failed", wrap_result);
            }
        } else {
            fd = l2b_tcp_connect_any(host, port);
            if (fd == LUMEN_BAD_SOCK) {
                free(cur_url); free(cur_method);
                return rt_posix_http_err("TCP connect failed", wrap_result);
            }
            if (timeout_ms > 0) {
                struct timeval tv;
                tv.tv_sec = (long)(timeout_ms / 1000);
                tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
                setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
                setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
            }
        }
        JBuf req; jb_init(&req);
        jb_puts(&req, cur_method); jb_putc(&req, ' ');
        jb_puts(&req, path[0] ? path : "/");
        if (query[0]) { jb_putc(&req, '?'); jb_puts(&req, query); }
        jb_puts(&req, " HTTP/1.1\r\nHost: "); jb_puts(&req, host);
        if ((is_https && port != 443) || (!is_https && port != 80)) {
            char pb[16]; snprintf(pb, sizeof pb, ":%u", (unsigned)port); jb_puts(&req, pb);
        }
        jb_puts(&req, "\r\nUser-Agent: Lumen-HTTP/1.0\r\nConnection: close\r\n");
        int has_cl = 0;
        if (lumen_is_ptr(headers_val) && obj_kind(headers_val) == OBJ_MAP) {
            LumenMap *hm = map_steady(headers_val);
            size_t cur = 0; const LumenMapEntry *e;
            while ((e = map_next_entry(hm, &cur))) {
                LumenVal ks = lumen_to_str(e->key), vs = lumen_to_str(e->val);
                size_t kn = 0, vn = 0; const char *kp = rt_str_ptr(ks, &kn), *vp = rt_str_ptr(vs, &vn);
                if (l2b_ci_eq(kp, kn, "content-length")) has_cl = 1;
                if (l2b_ci_eq(kp, kn, "host") || l2b_ci_eq(kp, kn, "connection")) continue;
                jb_put_mem(&req, kp, kn); jb_puts(&req, ": "); jb_put_mem(&req, vp, vn); jb_puts(&req, "\r\n");
            }
        }
        if (cur_blen > 0 && !has_cl) {
            char cl[48]; snprintf(cl, sizeof cl, "Content-Length: %zu\r\n", cur_blen); jb_puts(&req, cl);
        }
        jb_puts(&req, "\r\n");
        int ok = rt_posix_http_io_send(fd, ssl, req.p, req.len) &&
                 (cur_blen == 0 || rt_posix_http_io_send(fd, ssl, cur_body, cur_blen));
        rt_scratch_xfree(req.p);
        L2BBuf raw; l2b_init(&raw);
        if (ok) {
            char tmp[8192];
            for (;;) {
                int r = rt_posix_http_io_recv(fd, ssl, tmp, sizeof tmp);
                if (r > 0) l2b_mem(&raw, tmp, (size_t)r);
                else { if (r < 0 && raw.len == 0) ok = 0; break; }
            }
        }
        if (ssl) {
            if (l2b_ossl.ssl_shutdown) l2b_ossl_call(ssl, WSS_GOODBYE, NULL, 0);
            l2b_ossl.ssl_free(ssl); l2b_ossl.ctx_free(ctx);
        }
        lumen_sock_close(fd);
        if (!ok || raw.len == 0) {
            rt_scratch_free(raw.p); free(cur_url); free(cur_method);
            return rt_posix_http_err("HTTP transport error", wrap_result);
        }
        size_t hdr_end = (size_t)-1;
        for (size_t i = 0; i + 4 <= raw.len; i++) {
            if (raw.p[i] == '\r' && raw.p[i+1] == '\n' && raw.p[i+2] == '\r' && raw.p[i+3] == '\n') { hdr_end = i; break; }
        }
        if (hdr_end == (size_t)-1) {
            rt_scratch_free(raw.p); free(cur_url); free(cur_method);
            return rt_posix_http_err("malformed HTTP response", wrap_result);
        }
        char *head = (char *)rt_alloc(hdr_end + 1);
        memcpy(head, raw.p, hdr_end); head[hdr_end] = 0;
        const char *sp = strchr(head, ' ');
        int status = sp ? atoi(sp + 1) : 0;
        LumenVal resp_hdrs = lumen_map_new();
        LumenVal resp_hdrs_all = lumen_map_new();
        int is_chunked = 0;
        char *location = NULL;
        char *crlf = strstr(head, "\r\n");
        char *cur_h = crlf ? crlf + 2 : NULL;
        while (cur_h && *cur_h) {
            char *nxt = strstr(cur_h, "\r\n");
            size_t ll = nxt ? (size_t)(nxt - cur_h) : strlen(cur_h);
            char *col = (char *)memchr(cur_h, ':', ll);
            if (col) {
                size_t kl = (size_t)(col - cur_h);
                while (kl > 0 && (cur_h[kl - 1] == ' ' || cur_h[kl - 1] == '\t')) kl--;
                const char *vp = col + 1; size_t vl = ll - (size_t)(col + 1 - cur_h);
                l2_trim(&vp, &vl);
                char *lk = (char *)rt_alloc(kl + 1);
                for (size_t i = 0; i < kl; i++) lk[i] = (cur_h[i] >= 'A' && cur_h[i] <= 'Z') ? (char)(cur_h[i] + 32) : cur_h[i];
                lk[kl] = 0;
                LumenVal ks = lumen_str_new_len(lk, kl);
                LumenVal vs = lumen_str_new_len(vp, vl);
                lumen_map_set(resp_hdrs, ks, vs);
                LumenVal lst = lumen_map_get(resp_hdrs_all, ks);
                if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                    lst = lumen_list_new(1); lumen_map_set(resp_hdrs_all, ks, lst);
                }
                lumen_list_push(lst, vs);
                if (strcmp(lk, "transfer-encoding") == 0 && strstr(lumen_cstr(vs), "chunked")) is_chunked = 1;
                if (strcmp(lk, "location") == 0 && !location) {
                    location = (char *)rt_alloc(vl + 1); memcpy(location, vp, vl); location[vl] = 0;
                }
                free(lk);
            }
            cur_h = nxt ? (nxt + 2) : NULL;
        }
        free(head);
        if ((status == 301 || status == 302 || status == 303 || status == 307 || status == 308) && location && hop < 5) {
            if (is_https && strncmp(location, "http://", 7) == 0) {
                free(location); rt_scratch_free(raw.p); free(cur_url); free(cur_method);
                return rt_posix_http_err("blocked https->http redirect downgrade", wrap_result);
            }
            free(cur_url); cur_url = location;
            if (status == 301 || status == 302 || status == 303) {
                free(cur_method); cur_method = strdup("GET"); cur_body = ""; cur_blen = 0;
            }
            rt_scratch_free(raw.p);
            continue;
        }
        free(location);
        const char *rb = (const char *)(raw.p + hdr_end + 4);
        size_t rblen = raw.len - (hdr_end + 4);
        L2BBuf dec; l2b_init(&dec);
        const char *out_p = rb; size_t out_n = rblen;
        if (is_chunked && rt_posix_decode_chunked(rb, rblen, &dec)) {
            out_p = (const char *)dec.p; out_n = dec.len;
        }
        LumenVal res = lumen_map_new();
        lumen_map_set(res, lumen_str_new("status"), lumen_from_int((int64_t)status));
        lumen_map_set(res, lumen_str_new("body"), lumen_str_new_len(out_p, out_n));
        lumen_map_set(res, lumen_str_new("headers"), resp_hdrs);
        if (wrap_result) {
            lumen_map_set(res, lumen_str_new("headers_all"), resp_hdrs_all);
            lumen_map_set(res, lumen_str_new("ok"), lumen_true());
        } else {
            lumen_map_set(res, lumen_str_new("ok"), lumen_bool(status >= 200 && status < 300));
        }
        rt_scratch_free(dec.p); rt_scratch_free(raw.p); free(cur_url); free(cur_method);
        return res;
    }
    free(cur_url); free(cur_method);
    return rt_posix_http_err("too many redirects", wrap_result);
}
#endif

LumenVal lumen_http_request_ex(LumenVal mv, LumenVal uv, LumenVal hv, LumenVal bv, LumenVal tv) {
    const char *method = rt_text_arg(mv);
    const char *url = rt_text_arg(uv);
    int64_t tmo = lumen_to_int(tv);
    const char *bp = NULL; size_t bn = 0; uint8_t *alloc_bp = NULL;
    if (lumen_is_ptr(bv) && obj_kind(bv) == OBJ_STR) {
        bp = rt_str_ptr(bv, &bn);
    } else {
        alloc_bp = rt_extract_bytes(bv, &bn, "http.request_ex");
        bp = (const char *)alloc_bp;
    }
#ifdef _WIN32
    LumenVal r = rt_winhttp_request_ex_impl(method, url, hv, bp, bn, tmo, 1);
#else
    LumenVal r = rt_posix_http_request_ex_impl(method, url, hv, bp, bn, tmo, 1);
#endif
    rt_scratch_free(alloc_bp);
    return r;
}

LumenVal lumen_http_server_listen(LumenVal hv, LumenVal pv) { return lumen_net_listen(hv, pv); }

#define L2B_HTTP_MAX_BODY ((size_t)64 << 20) /* 64 MiB request body cap */

/* Standard reason phrase for an HTTP status; empty (allowed by HTTP/1.1)
   for codes not listed. */
static const char *l2b_http_reason(int64_t st) {
    switch (st) {
        case 100: return "Continue"; case 101: return "Switching Protocols";
        case 200: return "OK"; case 201: return "Created"; case 202: return "Accepted";
        case 204: return "No Content"; case 206: return "Partial Content";
        case 301: return "Moved Permanently"; case 302: return "Found"; case 303: return "See Other";
        case 304: return "Not Modified"; case 307: return "Temporary Redirect"; case 308: return "Permanent Redirect";
        case 400: return "Bad Request"; case 401: return "Unauthorized"; case 403: return "Forbidden";
        case 404: return "Not Found"; case 405: return "Method Not Allowed"; case 408: return "Request Timeout";
        case 409: return "Conflict"; case 410: return "Gone"; case 413: return "Content Too Large";
        case 415: return "Unsupported Media Type"; case 422: return "Unprocessable Content";
        case 429: return "Too Many Requests";
        case 500: return "Internal Server Error"; case 501: return "Not Implemented"; case 502: return "Bad Gateway";
        case 503: return "Service Unavailable"; case 504: return "Gateway Timeout";
        default: return "";
    }
}

/* The receive timeout set with net.set_timeout, in ms; 0 if there is none. */
static double l2b_recv_timeout_ms(LumenSock s) {
#ifdef _WIN32
    DWORD ms = 0; int n = sizeof ms;
    return getsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&ms, &n) == 0 ? (double)ms : 0.0;
#else
    struct timeval tv = {0}; socklen_t n = sizeof tv;
    if (getsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, &n) != 0) return 0.0;
    return (double)tv.tv_sec * 1000.0 + (double)tv.tv_usec / 1000.0;
#endif
}

/* The value of a Content-Length header, or -1 if it is not a plain number. */
static int64_t l2b_content_length(const char *v, size_t n) {
    int64_t out = 0;
    if (n == 0 || n > 18) return -1;
    for (size_t i = 0; i < n; i++) {
        if (v[i] < '0' || v[i] > '9') return -1;
        out = out * 10 + (v[i] - '0');
    }
    return out;
}

/* Bodies sent with `Transfer-Encoding: chunked`, decoded while they arrive.
   chunked.rs in the compiler has the same steps for `lumen run`. */
enum { CH_SIZE, CH_EXTENSION, CH_SIZE_END, CH_DATA, CH_DATA_CR, CH_DATA_LF,
       CH_TRAILER, CH_TRAILER_TEXT, CH_TRAILER_END, CH_TRAILER_TEXT_END, CH_DONE };
typedef struct { int state, digits; size_t size, extra; } L2BChunks;

/* Take the next bytes. 1 at the end of the body, what follows is ignored; 0 if
   there is more to come; -1 if it is not well formed or too large. */
static int l2b_chunks_feed(L2BChunks *d, L2BBuf *body, const char *p, size_t n) {
    size_t i = 0;
    while (i < n && d->state != CH_DONE) {
        if (d->state == CH_DATA) {
            size_t part = d->size < n - i ? d->size : n - i;
            l2b_mem(body, p + i, part);
            i += part; d->size -= part;
            if (d->size == 0) d->state = CH_DATA_CR;
            continue;
        }
        char c = p[i++];
        int digit = -1;
        switch (d->state) {
        case CH_SIZE:
            if (c >= '0' && c <= '9') digit = c - '0';
            else if (c >= 'a' && c <= 'f') digit = c - 'a' + 10;
            else if (c >= 'A' && c <= 'F') digit = c - 'A' + 10;
            if (digit >= 0) {
                d->size = d->size * 16 + (size_t)digit;
                if (++d->digits > 16 || d->size > L2B_HTTP_MAX_BODY - body->len) return -1;
                break;
            }
            if (d->digits == 0 || (c != '\r' && c != ';' && c != ' ' && c != '\t')) return -1;
            d->state = c == '\r' ? CH_SIZE_END : CH_EXTENSION;
            break;
        case CH_EXTENSION:
            if (c == '\n') return -1;
            if (c == '\r') d->state = CH_SIZE_END;
            break;
        case CH_SIZE_END:
            if (c != '\n') return -1;
            d->digits = 0;
            d->state = d->size ? CH_DATA : CH_TRAILER;
            break;
        case CH_DATA_CR:
            if (c != '\r') return -1;
            d->state = CH_DATA_LF;
            break;
        case CH_DATA_LF:
            if (c != '\n') return -1;
            d->state = CH_SIZE;
            break;
        case CH_TRAILER:
        case CH_TRAILER_TEXT:
            if (c == '\n') return -1;
            if (c == '\r') d->state = d->state == CH_TRAILER ? CH_TRAILER_END : CH_TRAILER_TEXT_END;
            else d->state = CH_TRAILER_TEXT;
            break;
        default:
            if (c != '\n') return -1;
            d->state = d->state == CH_TRAILER_END ? CH_DONE : CH_TRAILER;
        }
        if ((d->state == CH_EXTENSION || d->state == CH_TRAILER || d->state == CH_TRAILER_TEXT)
            && ++d->extra > 262144) return -1;
    }
    return d->state == CH_DONE;
}

static int l2b_read_http_msg(LumenSock s, char **out_first, LumenVal *out_hdrs, char **out_sec_ws_key, char **out_body, size_t *out_blen) {
    L2BBuf raw; l2b_init(&raw);
    char tmp[4096]; size_t hdr_end = (size_t)-1, seen = 0;
    /* With a timeout, the whole message has to arrive in that time plus 1 ms
       for each 10 bytes of body, so that a client cannot hold a thread by
       sending a byte now and then. */
    double limit = l2b_recv_timeout_ms(s), start = gc_now_ms();
    for (;;) {
        for (size_t i = seen; i + 4 <= raw.len; i++) {
            if (raw.p[i] == '\r' && raw.p[i+1] == '\n' && raw.p[i+2] == '\r' && raw.p[i+3] == '\n') { hdr_end = i; break; }
        }
        if (hdr_end != (size_t)-1) break;
        seen = raw.len > 3 ? raw.len - 3 : 0;
        if (limit > 0 && gc_now_ms() - start > limit) { rt_scratch_free(raw.p); return 0; }
        int r = (int)recv(s, tmp, sizeof tmp, 0);
        if (r <= 0 || raw.len + (size_t)r > 262144) { rt_scratch_free(raw.p); return 0; }
        l2b_mem(&raw, tmp, (size_t)r);
    }
    char *head = (char *)rt_alloc(hdr_end + 1);
    memcpy(head, raw.p, hdr_end); head[hdr_end] = 0;
    size_t body_have = raw.len - (hdr_end + 4);
    L2BBuf body; l2b_init(&body);
    if (body_have > 0) l2b_mem(&body, raw.p + hdr_end + 4, body_have);
    rt_scratch_free(raw.p);

    LumenVal hdrs = lumen_map_new();
    int64_t clen = -1;
    int refused = 0, chunked = 0;
    char *wskey = NULL;
    char *crlf = strstr(head, "\r\n");
    size_t fl = crlf ? (size_t)(crlf - head) : strlen(head);
    char *first = (char *)rt_alloc(fl + 1); memcpy(first, head, fl); first[fl] = 0;
    char *cur = crlf ? (crlf + 2) : NULL;
    while (cur && *cur) {
        char *nxt = strstr(cur, "\r\n");
        size_t ll = nxt ? (size_t)(nxt - cur) : strlen(cur);
        char *col = (char *)memchr(cur, ':', ll);
        if (col) {
            size_t kl = (size_t)(col - cur);
            while (kl > 0 && (cur[kl - 1] == ' ' || cur[kl - 1] == '\t')) kl--;
            const char *vp = col + 1; size_t vl = ll - (size_t)(col + 1 - cur);
            l2_trim(&vp, &vl);
            char *lk = (char *)rt_alloc(kl + 1);
            for (size_t i = 0; i < kl; i++) lk[i] = (cur[i] >= 'A' && cur[i] <= 'Z') ? (char)(cur[i] + 32) : cur[i];
            lk[kl] = 0;
            lumen_map_set(hdrs, lumen_str_new_len(lk, kl), lumen_str_new_len(vp, vl));
            if (strcmp(lk, "content-length") == 0) {
                int64_t v = l2b_content_length(vp, vl);
                if (v < 0 || (clen >= 0 && v != clen)) refused = 1;
                clen = v;
            } else if (strcmp(lk, "transfer-encoding") == 0) {
                /* Another coding, or a second header. */
                if (chunked || !l2b_ci_eq(vp, vl, "chunked")) refused = 1;
                chunked = 1;
            } else if (strcmp(lk, "sec-websocket-key") == 0 && !wskey) {
                wskey = (char *)rt_alloc(vl + 1); memcpy(wskey, vp, vl); wskey[vl] = 0;
            }
            free(lk);
        }
        cur = nxt ? (nxt + 2) : NULL;
    }
    free(head);
    /* A declared body larger than the cap is refused before reading it, so a
       client cannot make the server buffer an unbounded body. */
    if (clen > (int64_t)L2B_HTTP_MAX_BODY) refused = 1;
    size_t need = clen > 0 ? (size_t)clen : 0;
    if (chunked && !refused) {
        L2BBuf raw_body = body; l2b_init(&body);
        L2BChunks d = {0};
        /* With a length too, a proxy may see another request than this one. */
        int got = clen >= 0 ? -1 : l2b_chunks_feed(&d, &body, (const char *)raw_body.p, raw_body.len);
        rt_scratch_free(raw_body.p);
        while (got == 0) {
            int r = (int)recv(s, tmp, sizeof tmp, 0);
            if (r <= 0 || (limit > 0 && gc_now_ms() - start > limit + (double)body.len / 10.0)) got = -1;
            else got = l2b_chunks_feed(&d, &body, tmp, (size_t)r);
        }
        refused = got < 0;
        need = body.len;
    }
    limit = limit > 0 ? limit + (double)need / 10.0 : 0;
    while (!refused && body.len < need) {
        size_t want = need - body.len; if (want > sizeof tmp) want = sizeof tmp;
        int r = (int)recv(s, tmp, (size_t)want, 0);
        /* A body that stops early is not a request. */
        if (r <= 0 || (limit > 0 && gc_now_ms() - start > limit)) { refused = 1; break; }
        l2b_mem(&body, tmp, (size_t)r);
    }
    if (refused) {
        free(first); free(wskey); rt_scratch_free(body.p);
        return 0;
    }
    if (body.len > need) body.len = need;
    *out_first = first; *out_hdrs = hdrs;
    if (out_sec_ws_key) *out_sec_ws_key = wskey; else free(wskey);
    if (out_body) { *out_body = (char *)rt_scratch_forget(body.p); *out_blen = body.len; }
    else rt_scratch_free(body.p);
    return 1;
}

/* Read one request from connection c and return it as a request map; on EOF
   or a malformed or oversized request, close c and return nil. */
static LumenVal l2b_http_request(LumenSock c) {
    char *first = NULL, *body = NULL; size_t blen = 0; LumenVal hdrs = lumen_nil();
    if (!l2b_read_http_msg(c, &first, &hdrs, NULL, &body, &blen)) { lumen_sock_close(c); return lumen_nil(); }
    char *sp1 = strchr(first, ' ');
    char *sp2 = sp1 ? strchr(sp1 + 1, ' ') : NULL;
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("conn"), lumen_from_int((int64_t)c));
    lumen_map_set(m, lumen_str_new("method"), sp1 ? lumen_str_new_len(first, (size_t)(sp1 - first)) : lumen_str_new(first));
    lumen_map_set(m, lumen_str_new("path"), (sp1 && sp2) ? lumen_str_new_len(sp1 + 1, (size_t)(sp2 - (sp1 + 1))) : lumen_str_new(sp1 ? sp1 + 1 : "/"));
    lumen_map_set(m, lumen_str_new("version"), lumen_str_new(sp2 ? sp2 + 1 : "HTTP/1.1"));
    lumen_map_set(m, lumen_str_new("headers"), hdrs);
    lumen_map_set(m, lumen_str_new("body"), lumen_str_new_len(body, blen));
    free(first); free(body); return m;
}
LumenVal lumen_http_server_accept(LumenVal lv) {
    LumenSock c = accept((LumenSock)lumen_to_int(lv), NULL, NULL);
    if (c == LUMEN_BAD_SOCK) return lumen_nil();
    return l2b_http_request(c);
}
/* Next request on a kept-alive connection (the response to the previous one
   sent `Connection: keep-alive`). Requests must not be pipelined: bytes past
   the current request are not kept. */
LumenVal lumen_http_server_next(LumenVal cv) {
    return l2b_http_request((LumenSock)lumen_to_int(cv));
}

LumenVal lumen_http_server_respond(LumenVal cv, LumenVal sv, LumenVal hv, LumenVal bv) {
    LumenSock conn = (LumenSock)lumen_to_int(cv);
    int64_t st = lumen_to_int(sv);
    uint8_t *bd = NULL; size_t bl = 0; int free_bd = 0;
    if (lumen_is_ptr(bv) && obj_kind(bv) == OBJ_STR) { bd = (uint8_t *)(uintptr_t)rt_str_ptr(bv, &bl); }
    else { bd = rt_extract_bytes(bv, &bl, "http.server_respond"); free_bd = 1; }
    int keep = 0, has_cl = 0;
    JBuf hl; jb_init(&hl);
    if (lumen_is_ptr(hv) && obj_kind(hv) == OBJ_MAP) {
        LumenMap *mp = map_steady(hv);
        size_t cur = 0; const LumenMapEntry *e;
        while ((e = map_next_entry(mp, &cur))) {
            LumenVal ks = lumen_to_str(e->key), vs = lumen_to_str(e->val);
            size_t kn = 0, vn = 0; const char *kp = rt_str_ptr(ks, &kn), *vp = rt_str_ptr(vs, &vn);
            /* A CR or LF in a header would end the header early and let the
               value inject headers or a body (response splitting). */
            if (memchr(kp, '\r', kn) || memchr(kp, '\n', kn) || memchr(vp, '\r', vn) || memchr(vp, '\n', vn)) {
                rt_scratch_xfree(hl.p);
                if (free_bd) rt_scratch_free(bd);
                lumen_die("http.server_respond: header name or value contains CR or LF");
            }
            if (l2b_ci_eq(kp, kn, "content-length")) has_cl = 1;
            if (l2b_ci_eq(kp, kn, "connection") && l2b_ci_eq(vp, vn, "keep-alive")) keep = 1;
            jb_put_mem(&hl, kp, kn); jb_puts(&hl, ": "); jb_put_mem(&hl, vp, vn); jb_puts(&hl, "\r\n");
        }
    }
    const char *rsn = l2b_http_reason(st);
    JBuf hdr; jb_init(&hdr);
    char sl[96]; snprintf(sl, sizeof sl, "HTTP/1.1 %lld %s\r\n", (long long)st, rsn); jb_puts(&hdr, sl);
    if (!has_cl) { char cl[64]; snprintf(cl, sizeof cl, "Content-Length: %zu\r\n", bl); jb_puts(&hdr, cl); }
    if (!keep) jb_puts(&hdr, "Connection: close\r\n");
    jb_put_mem(&hdr, hl.p, hl.len); jb_puts(&hdr, "\r\n");
    /* One send for a small response: separate header and body writes arrive
       as two segments, so a client's single recv could see only the headers,
       and each response costs an extra system call. */
    int ok;
    if (bl <= 65536) {
        jb_put_mem(&hdr, (const char *)bd, bl);
        ok = l2b_send_all(conn, (const uint8_t *)hdr.p, hdr.len);
    } else {
        ok = l2b_send_all(conn, (const uint8_t *)hdr.p, hdr.len) && l2b_send_all(conn, bd, bl);
    }
    if (!keep) lumen_sock_close(conn);
    rt_scratch_xfree(hl.p); rt_scratch_xfree(hdr.p); if (free_bd) rt_scratch_free(bd);
    return lumen_bool(ok);
}

LumenVal lumen_http_server_close(LumenVal lv) { lumen_sock_close((LumenSock)lumen_to_int(lv)); return lumen_nil(); }

typedef struct { int active, is_client; LumenSock sock; L2WsTls *tls; } L2WsSlot;
/* Handle table shared by every thread: ws.accept on a server thread and
   ws.connect on another once picked the same free slot, so both ends used
   one socket and ws.recv waited forever. Every access holds the lock, and
   readers copy the slot out, because growing the table moves it. */
static L2WsSlot *l2b_ws = NULL; static size_t l2b_ws_cap = 0;
static LumenLock l2b_ws_lock = LUMEN_LOCK_INIT;
/* Copies the slot out. Each 1 needs an l2b_ws_put: another thread may close
   the connection meanwhile. */
static int l2b_ws_get(int64_t h, L2WsSlot *out) {
    lumen_lock_acq(&l2b_ws_lock);
    int ok = h > 0 && (size_t)h < l2b_ws_cap && l2b_ws[h].active;
    if (ok) { *out = l2b_ws[h]; if (out->tls) out->tls->users++; }
    lumen_lock_rel(&l2b_ws_lock);
    return ok;
}
static void l2b_ws_put(const L2WsSlot *c) {
    if (!c->tls) return;
    lumen_lock_acq(&l2b_ws_lock);
    int last = --c->tls->users == 0;
    lumen_lock_rel(&l2b_ws_lock);
    if (last) l2b_wss_free(c->tls);
}
static int l2b_ws_write(const L2WsSlot *c, const uint8_t *d, size_t n) {
    return c->tls ? l2b_wss_send(c->tls, d, n) : l2b_send_all(c->sock, d, n);
}
static int l2b_ws_read(const L2WsSlot *c, uint8_t *out, size_t n) {
    if (!c->tls) return l2b_recv_exact(c->sock, out, n);
    while (n) {
        size_t got = l2b_wss_recv(c->tls, out, n);
        if (!got) return 0;
        out += got; n -= got;
    }
    return 1;
}
/* Reads the answer to the handshake of a WebSocket, and nothing after it: the
   server may have sent messages already. Returns whether it accepts. */
static int l2b_ws_accepted(const L2WsSlot *c, const char *key) {
    char head[16384];
    size_t n = 0;
    while (n < 4 || memcmp(head + n - 4, "\r\n\r\n", 4) != 0) {
        if (n == sizeof head - 1 || !l2b_ws_read(c, (uint8_t *)head + n, 1)) return 0;
        n++;
    }
    head[n] = 0;
    if (strncmp(head, "HTTP/1.1 101", 12) != 0) return 0;
    for (char *line = strstr(head, "\r\n"); line; line = strstr(line, "\r\n")) {
        line += 2;
        const char *colon = line + strcspn(line, ":\r");
        if (*colon != ':' || !l2b_ci_eq(line, (size_t)(colon - line), "sec-websocket-accept")) continue;
        const char *value = colon + 1;
        size_t len = strcspn(value, "\r");
        l2_trim(&value, &len);
        return len == strlen(key) && memcmp(value, key, len) == 0;
    }
    return 0;
}
static int64_t l2b_ws_alloc(LumenSock s, L2WsTls *tls, int is_client) {
    lumen_lock_acq(&l2b_ws_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_ws_cap; i++) if (!l2b_ws[i].active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_ws_cap ? l2b_ws_cap * 2 : 16;
        l2b_ws = (L2WsSlot *)rt_grow(l2b_ws, nc * sizeof(L2WsSlot));
        for (size_t i = l2b_ws_cap; i < nc; i++) memset(&l2b_ws[i], 0, sizeof(L2WsSlot));
        idx = l2b_ws_cap ? l2b_ws_cap : 1; l2b_ws_cap = nc;
    }
    l2b_ws[idx].active = 1; l2b_ws[idx].sock = s; l2b_ws[idx].tls = tls; l2b_ws[idx].is_client = is_client;
    lumen_lock_rel(&l2b_ws_lock);
    return (int64_t)idx;
}
static LumenVal l2b_ws_accept_str(const char *k) {
    size_t kl = strlen(k); while (kl > 0 && l2_is_ws(k[kl-1])) kl--;
    const char *guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    char *buf = (char *)rt_alloc(kl + 36);
    memcpy(buf, k, kl); memcpy(buf + kl, guid, 36);
    uint8_t dig[20]; l2b_sha1_raw((const uint8_t *)buf, kl + 36, dig);
    free(buf);
    return l2b_b64_encode_str(dig, 20);
}

LumenVal lumen_ws_connect(LumenVal uv) {
    LumenVal pm = lumen_url_parse(uv);
    LumenVal scheme = lumen_str_lower(lumen_map_get(pm, lumen_str_new("scheme")));
    const char *name = lumen_cstr(scheme);
    int secure = !strcmp(name, "wss") || !strcmp(name, "https");
    LumenVal hv = lumen_map_get(pm, lumen_str_new("host"));
    LumenVal pv = lumen_map_get(pm, lumen_str_new("port"));
    LumenVal pav = lumen_map_get(pm, lumen_str_new("path"));
    LumenVal qv = lumen_map_get(pm, lumen_str_new("query"));
    size_t hn = 0; const char *host = rt_str_ptr(hv, &hn);
    if (hn == 0) return lumen_from_int(-1);
    uint16_t port = (is_int(pv) && lumen_to_int(pv) > 0) ? (uint16_t)lumen_to_int(pv) : secure ? 443 : 80;
    LumenSock sock = l2b_tcp_connect_any(host, port);
    if (sock == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    uint8_t nonce[16];
    if (!rt_csprng(nonce, 16)) { lumen_sock_close(sock); return lumen_from_int(-1); }
    LumenVal kv = l2b_b64_encode_str(nonce, 16);
    size_t kn = 0; const char *ks = rt_str_ptr(kv, &kn);
    LumenVal exp_acc = l2b_ws_accept_str(ks);
    size_t pan = 0, qn = 0; const char *pa = rt_str_ptr(pav, &pan), *qs = rt_str_ptr(qv, &qn);
    JBuf req; jb_init(&req);
    jb_puts(&req, "GET "); jb_puts(&req, pan ? pa : "/");
    if (qn > 0) { jb_putc(&req, '?'); jb_put_mem(&req, qs, qn); }
    /* The port of an IPv6 address follows its brackets. */
    int v6 = strchr(host, ':') != NULL;
    jb_puts(&req, v6 ? " HTTP/1.1\r\nHost: [" : " HTTP/1.1\r\nHost: "); jb_put_mem(&req, host, hn);
    char pb[16]; snprintf(pb, sizeof pb, "%s:%u", v6 ? "]" : "", (unsigned)port); jb_puts(&req, pb);
    jb_puts(&req, "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ");
    jb_put_mem(&req, ks, kn); jb_puts(&req, "\r\nSec-WebSocket-Version: 13\r\n\r\n");
    L2WsSlot c = {1, 1, sock, secure ? l2b_wss_open(sock, host) : NULL};
    int agreed = l2b_ws_write(&c, (const uint8_t *)req.p, req.len) && l2b_ws_accepted(&c, lumen_cstr(exp_acc));
    rt_scratch_xfree(req.p);
    if (agreed) return lumen_from_int(l2b_ws_alloc(sock, c.tls, 1));
    if (c.tls) l2b_wss_free(c.tls); else lumen_sock_close(sock);
    return lumen_from_int(-1);
}

LumenVal lumen_ws_accept(LumenVal lv) {
    LumenSock sock = accept((LumenSock)lumen_to_int(lv), NULL, NULL);
    if (sock == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    char *first = NULL, *wskey = NULL; LumenVal hdrs = lumen_nil();
    if (!l2b_read_http_msg(sock, &first, &hdrs, &wskey, NULL, NULL) || !wskey) {
        free(first); free(wskey); lumen_sock_close(sock); return lumen_from_int(-1);
    }
    free(first);
    LumenVal acc = l2b_ws_accept_str(wskey); free(wskey);
    size_t an = 0; const char *as = rt_str_ptr(acc, &an);
    JBuf resp; jb_init(&resp);
    jb_puts(&resp, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ");
    jb_put_mem(&resp, as, an); jb_puts(&resp, "\r\n\r\n");
    int ok = l2b_send_all(sock, (const uint8_t *)resp.p, resp.len);
    rt_scratch_xfree(resp.p);
    if (!ok) { lumen_sock_close(sock); return lumen_from_int(-1); }
    return lumen_from_int(l2b_ws_alloc(sock, NULL, 0));
}

static int l2b_ws_send_frame(int64_t h, uint8_t opcode, const uint8_t *pay, size_t len) {
    uint8_t *f = (uint8_t *)rt_alloc(len + 14);   /* first, because it can raise */
    L2WsSlot c;
    if (!l2b_ws_get(h, &c)) { free(f); return 0; }
    size_t n = 0;
    uint8_t mb = c.is_client ? 0x80U : 0U;
    f[n++] = (uint8_t)(0x80U | (opcode & 0x0fU));
    if (len <= 125) f[n++] = (uint8_t)(mb | len);
    else if (len <= 65535) { f[n++] = mb | 126; f[n++] = (uint8_t)(len >> 8); f[n++] = (uint8_t)len; }
    else { f[n++] = mb | 127; l2_w64be(f + n, (uint64_t)len); n += 8; }
    uint8_t mk[4] = {0};
    if (c.is_client) { rt_csprng(mk, 4); memcpy(f + n, mk, 4); n += 4; }
    for (size_t i = 0; i < len; i++) f[n + i] = pay[i] ^ mk[i & 3];
    int ok = l2b_ws_write(&c, f, n + len);
    free(f);
    l2b_ws_put(&c);
    return ok;
}

LumenVal lumen_ws_send_text(LumenVal hv, LumenVal tv) {
    size_t n = 0; const char *s = rt_str_ptr(tv, &n);
    return lumen_bool(l2b_ws_send_frame(lumen_to_int(hv), 1, (const uint8_t *)s, n));
}
LumenVal lumen_ws_send_binary(LumenVal hv, LumenVal dv) {
    size_t n = 0; uint8_t *d = rt_extract_bytes(dv, &n, "ws.send_binary");
    int ok = l2b_ws_send_frame(lumen_to_int(hv), 2, d, n);
    rt_scratch_free(d); return lumen_bool(ok);
}
/* Reads the next message, whose `pay` the caller frees. A length that does not
   fit in memory ends the connection, not the program. */
static int l2b_ws_read_frame(const L2WsSlot *c, uint8_t *op, uint8_t **pay, size_t *len) {
    uint8_t h2[2], ext[8], mk[4] = {0};
    if (!l2b_ws_read(c, h2, 2)) return 0;
    *op = h2[0] & 0x0fU;
    size_t plen = h2[1] & 0x7fU;
    if (plen == 126) { if (!l2b_ws_read(c, ext, 2)) return 0; plen = ((size_t)ext[0] << 8) | ext[1]; }
    else if (plen == 127) { if (!l2b_ws_read(c, ext, 8)) return 0; plen = (size_t)l2_r64be(ext); }
    if ((h2[1] & 0x80U) && !l2b_ws_read(c, mk, 4)) return 0;
    *len = plen;
    *pay = (uint8_t *)malloc(plen ? plen : 1);
    if (!*pay || !l2b_ws_read(c, *pay, plen)) { free(*pay); return 0; }
    for (size_t i = 0; i < plen; i++) (*pay)[i] ^= mk[i & 3];
    return 1;
}
LumenVal lumen_ws_recv(LumenVal hv) {
    L2WsSlot c;
    if (!l2b_ws_get(lumen_to_int(hv), &c)) return lumen_nil();
    uint8_t op = 0, *pay = NULL; size_t plen = 0;
    int ok = l2b_ws_read_frame(&c, &op, &pay, &plen);
    l2b_ws_put(&c);
    if (!ok) return lumen_nil();
    const char *kind = (op==2)?"binary":(op==8)?"close":(op==9)?"ping":(op==10)?"pong":"text";
    LumenVal data = (op == 2) ? l2_bytes_to_list(pay, plen) : lumen_str_new_len((const char *)pay, plen);
    free(pay);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("type"), lumen_str_new(kind));
    lumen_map_set(m, lumen_str_new("data"), data);
    return m;
}
LumenVal lumen_ws_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    L2WsSlot c;
    l2b_ws_send_frame(h, 8, (const uint8_t *)"", 0);
    lumen_lock_acq(&l2b_ws_lock);
    int open = h > 0 && (size_t)h < l2b_ws_cap && l2b_ws[h].active;
    if (open) {
        c = l2b_ws[h];
        l2b_ws[h].active = 0;
        /* A thread that still waits in ws.recv gives up its share then. */
        if (c.tls && c.tls->users > 1) shutdown(c.sock, 2 /* both ways */);
    }
    lumen_lock_rel(&l2b_ws_lock);
    if (open && c.tls) l2b_ws_put(&c);
    else if (open) lumen_sock_close(c.sock);
    return lumen_nil();
}
