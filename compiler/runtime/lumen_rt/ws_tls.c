
/* ---- TLS under a WebSocket (wss://) ---------------------------------------
   One thread may wait for a message while others send, and a thread may close
   the connection meanwhile. So sending and receiving have a lock each, and
   web.c counts who uses a connection: the last one calls l2b_wss_free. */
typedef struct {
    int users;                 /* guarded by l2b_ws_lock */
    int ended;                 /* nothing more can be received */
    LumenLock sending, receiving;
    LumenSock sock;
#ifdef _WIN32
    L2SecHandle cred, ctx;
    L2StreamSizes sizes;
    uint8_t *out;              /* one record to send */
    uint8_t *in;               /* received: plain bytes to hand out, then records */
    size_t in_cap, plain_at, plain_len, rest_at, rest_len;
#else
    LumenLock using;           /* only one thread at a time may be in OpenSSL */
    void *ctx, *ssl;
#endif
} L2WsTls;

enum { WSS_OK, WSS_NO_LIBRARY, WSS_NO_TLS, WSS_UNTRUSTED, WSS_WRONG_NAME, WSS_WRONG_DATE, WSS_REFUSED };

/* `ws_tls.rs` has the same messages. */
static void l2b_wss_fail(int why, const char *host) {
    char text[480];
    const char *format =
        why == WSS_NO_LIBRARY ? "ws.connect: a wss:// address needs the OpenSSL library (libssl), which is not installed"
        : why == WSS_UNTRUSTED ? "ws.connect: the certificate of %.200s is not signed by an authority that this computer trusts; "
                                 "SSL_CERT_FILE can name a PEM file with a private authority"
        : why == WSS_WRONG_NAME ? "ws.connect: the certificate of the server is not for %.200s; use a name that is in the certificate"
        : why == WSS_WRONG_DATE ? "ws.connect: the certificate of %.200s has expired or is not valid yet; "
                                  "renew it, or set the clock of this computer"
        : why == WSS_REFUSED ? "ws.connect: the certificate of %.200s is not valid for a server"
        : "ws.connect: the TLS handshake with %.200s failed; does the server use TLS on this port?";
    snprintf(text, sizeof text, format, host);
    lumen_die(text);
}

#ifdef _WIN32
static int l2b_wss_why(int32_t error) {
    switch ((uint32_t)error) {
    case 0x80090325U: case 0x800B0109U: case 0x800B010AU: case 0x800B0112U: return WSS_UNTRUSTED;
    case 0x80090322U: case 0x800B010FU: return WSS_WRONG_NAME;
    case 0x80090328U: case 0x800B0101U: case 0x800B0102U: return WSS_WRONG_DATE;
    case 0x80090327U: case 0x80090349U: return WSS_REFUSED;
    }
    /* The other errors about certificates: CERT_E_* and CRYPT_E_REVOKED on. */
    uint32_t family = (uint32_t)error & 0xFFFFFF00U;
    return family == 0x800B0100U || family == 0x80092000U ? WSS_REFUSED : WSS_NO_TLS;
}
static int l2b_wss_start(L2WsTls *t, const char *host) {
    if (!l2b_load_sec()) return WSS_NO_TLS;
    L2BBuf rest; l2b_init(&rest);
    int32_t error = l2b_schannel_open(t->sock, host, 1, &t->cred, &t->ctx, &rest);
    if (error) { rt_scratch_free(rest.p); return l2b_wss_why(error); }
    int why = WSS_NO_TLS;
    if (l2b_sec.qry(&t->ctx, 4 /* sizes */, &t->sizes) == 0) {
        size_t record = (size_t)t->sizes.cbHeader + t->sizes.cbMaximumMessage + t->sizes.cbTrailer;
        t->in_cap = record > rest.len ? record : rest.len;
        t->in = (uint8_t *)malloc(t->in_cap);
        t->out = (uint8_t *)malloc(record);
        if (t->in && t->out) {
            if (rest.len) memcpy(t->in, rest.p, rest.len);
            t->rest_len = rest.len;
            why = WSS_OK;
        }
    }
    rt_scratch_free(rest.p);
    if (why) { l2b_sec.del_ctx(&t->ctx); l2b_sec.free_cred(&t->cred); free(t->in); free(t->out); }
    return why;
}

/* Sends all of `d`, which is not part of a Lumen object. Returns whether it worked. */
static GC_WAITS int l2b_wss_send(L2WsTls *t, const uint8_t *d, size_t n) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_lock_acq(&t->sending);
    int ok = 1;
    for (size_t off = 0; ok && off < n; ) {
        uint32_t head = t->sizes.cbHeader, tail = t->sizes.cbTrailer, most = t->sizes.cbMaximumMessage;
        uint32_t len = n - off < most ? (uint32_t)(n - off) : most;
        memcpy(t->out + head, d + off, len);
        L2SecBuffer parts[4] = { {head, 7, t->out}, {len, 1, t->out + head}, {tail, 6, t->out + head + len}, {0, 0, NULL} };
        L2SecBufferDesc desc = {0, 4, parts};
        ok = l2b_sec.enc(&t->ctx, 0, &desc, 0) == 0
            && l2b_send_all(t->sock, t->out, (size_t)parts[0].cbBuffer + parts[1].cbBuffer + parts[2].cbBuffer);
        off += len;
    }
    lumen_lock_rel(&t->sending);
    gc_wait_end();
    return ok;
}

/* Decrypts the first record in t->in. Returns 0 if it is not complete. */
static int l2b_wss_decrypt(L2WsTls *t) {
    size_t end = t->rest_at + t->rest_len;
    L2SecBuffer parts[4] = { {(uint32_t)t->rest_len, 1, t->in + t->rest_at}, {0, 0, NULL}, {0, 0, NULL}, {0, 0, NULL} };
    L2SecBufferDesc desc = {0, 4, parts};
    int32_t result = t->rest_len ? l2b_sec.dec(&t->ctx, &desc, 0, NULL) : (int32_t)0x80090318;
    if (result == (int32_t)0x80090318) return 0;
    t->rest_len = 0;
    if (result != 0) { t->ended = 1; return 1; }   /* the peer said goodbye, or the record is wrong */
    for (int i = 0; i < 4; i++) {
        if (parts[i].BufferType == 1) {
            t->plain_at = (size_t)((uint8_t *)parts[i].pvBuffer - t->in);
            t->plain_len = parts[i].cbBuffer;
        } else if (parts[i].BufferType == 5) t->rest_len = parts[i].cbBuffer;
    }
    t->rest_at = end - t->rest_len;
    return 1;
}

/* Waits for up to `n` bytes. Returns their number, or 0 at the end. */
static GC_WAITS size_t l2b_wss_recv(L2WsTls *t, uint8_t *out, size_t n) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_lock_acq(&t->receiving);
    while (!t->plain_len && !t->ended) {
        if (l2b_wss_decrypt(t)) continue;
        if (t->rest_len) memmove(t->in, t->in + t->rest_at, t->rest_len);
        t->rest_at = 0;
        int got = t->rest_len < t->in_cap
            ? (int)recv(t->sock, (char *)t->in + t->rest_len, t->in_cap - t->rest_len, 0) : 0;
        if (got > 0) t->rest_len += (size_t)got;
        else t->ended = 1;
    }
    if (n > t->plain_len) n = t->plain_len;
    if (n) memcpy(out, t->in + t->plain_at, n);
    t->plain_at += n;
    t->plain_len -= n;
    lumen_lock_rel(&t->receiving);
    gc_wait_end();
    return n;
}

/* Tells the peer that this is the end, and not a cut in the line. */
static void l2b_wss_goodbye(L2WsTls *t) {
    uint32_t shut_down = 1, attrs = 0;
    L2SecBuffer token = {sizeof shut_down, 2, &shut_down}, out = {0, 2, NULL};
    L2SecBufferDesc in_desc = {0, 1, &token}, out_desc = {0, 1, &out};
    L2TimeStamp until;
    if (l2b_sec.apply(&t->ctx, &in_desc) != 0) return;
    l2b_sec.init(&t->cred, &t->ctx, NULL, L2_TLS_REQUEST, 0, 0, NULL, 0, &t->ctx, &out_desc, &attrs, &until);
    if (!out.pvBuffer) return;
    l2b_send_all(t->sock, (const uint8_t *)out.pvBuffer, out.cbBuffer);
    l2b_sec.free_buf(out.pvBuffer);
}
static void l2b_wss_stop(L2WsTls *t) {
    l2b_wss_goodbye(t);
    l2b_sec.del_ctx(&t->ctx);
    l2b_sec.free_cred(&t->cred);
    free(t->in);
    free(t->out);
}
#else
enum { WSS_CONNECT, WSS_READ, WSS_WRITE, WSS_GOODBYE };

/* One call of OpenSSL, which does not wait because the socket does not. `next`
   is what to wait for before the same call again, or 0. A write to a closed
   connection raises SIGPIPE, which would end the program. */
static int l2b_wss_step(L2WsTls *t, int what, void *p, int n, short *next) {
    lumen_lock_acq(&t->using);
#ifndef SO_NOSIGPIPE
    sigset_t pipe, before, pending;
    sigemptyset(&pipe);
    sigaddset(&pipe, SIGPIPE);
    pthread_sigmask(SIG_BLOCK, &pipe, &before);
    sigemptyset(&pending);
    sigpending(&pending);
    int was_pending = sigismember(&pending, SIGPIPE) == 1;
#endif
    l2b_ossl.err_clear();
    int done = what == WSS_CONNECT ? l2b_ossl.ssl_connect(t->ssl)
        : what == WSS_READ ? l2b_ossl.ssl_read(t->ssl, p, n)
        : what == WSS_WRITE ? l2b_ossl.ssl_write(t->ssl, p, n)
        : l2b_ossl.ssl_shutdown(t->ssl);
    int error = done > 0 ? 0 : l2b_ossl.ssl_get_error(t->ssl, done);
    *next = error == 2 /* SSL_ERROR_WANT_READ */ ? POLLIN : error == 3 /* SSL_ERROR_WANT_WRITE */ ? POLLOUT : 0;
#ifndef SO_NOSIGPIPE
    if (!was_pending) {
        struct timespec now = {0, 0};
        while (sigtimedwait(&pipe, NULL, &now) < 0 && errno == EINTR) {}
    }
    pthread_sigmask(SIG_SETMASK, &before, NULL);
#endif
    lumen_lock_rel(&t->using);
    return done;
}
static int l2b_wss_do(L2WsTls *t, int what, void *p, int n) {
    for (;;) {
        short next = 0;
        int done = l2b_wss_step(t, what, p, n, &next);
        if (done > 0) return done;
        if (!next) return 0;
        struct pollfd wait = { t->sock, next, 0 };
        poll(&wait, 1, -1);
    }
}
static GC_WAITS int l2b_wss_connect(L2WsTls *t) {
    __builtin_unwind_init();
    gc_wait_begin();
    int ok = l2b_wss_do(t, WSS_CONNECT, NULL, 0);
    gc_wait_end();
    return ok;
}
static int l2b_wss_start(L2WsTls *t, const char *host) {
    if (!l2b_load_openssl()) return WSS_NO_LIBRARY;
    /* Without one of these the certificate would not be checked. */
    if (!l2b_ossl.ctx_default_paths || !l2b_ossl.ctx_set_verify || !l2b_ossl.ssl_set1_host || !l2b_ossl.ssl_ctrl
        || !l2b_ossl.ssl_get_error || !l2b_ossl.ssl_verify_result || !l2b_ossl.err_clear || !l2b_ossl.ssl_shutdown)
        return WSS_NO_LIBRARY;
    if (!l2b_ossl_prepare(t->sock, host, &t->ctx, &t->ssl)) return WSS_NO_TLS;
#ifdef SO_NOSIGPIPE
    int one = 1;
    setsockopt(t->sock, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    lumen_lock_init(&t->using);
    int flags = fcntl(t->sock, F_GETFL, 0);
    if (flags >= 0 && fcntl(t->sock, F_SETFL, flags | O_NONBLOCK) == 0 && l2b_wss_connect(t)) return WSS_OK;
    long problem = l2b_ossl.ssl_verify_result(t->ssl);
    l2b_ossl.ssl_free(t->ssl);
    l2b_ossl.ctx_free(t->ctx);
    switch (problem) {   /* X509_V_ERR_* */
    case 0: return WSS_NO_TLS;
    case 2: case 18: case 19: case 20: case 21: case 27: return WSS_UNTRUSTED;
    case 62: case 64: return WSS_WRONG_NAME;
    case 9: case 10: return WSS_WRONG_DATE;
    default: return WSS_REFUSED;
    }
}

/* Sends all of `d`, which is not part of a Lumen object. Returns whether it worked. */
static GC_WAITS int l2b_wss_send(L2WsTls *t, const uint8_t *d, size_t n) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_lock_acq(&t->sending);
    int sent = 1;
    for (size_t off = 0; sent > 0 && off < n; off += (size_t)sent)
        sent = l2b_wss_do(t, WSS_WRITE, (void *)(uintptr_t)(d + off), n - off < 16384 ? (int)(n - off) : 16384);
    lumen_lock_rel(&t->sending);
    gc_wait_end();
    return sent > 0;
}

/* Waits for up to `n` bytes. Returns their number, or 0 at the end. */
static GC_WAITS size_t l2b_wss_recv(L2WsTls *t, uint8_t *out, size_t n) {
    __builtin_unwind_init();
    gc_wait_begin();
    lumen_lock_acq(&t->receiving);
    int got = t->ended || !n ? 0 : l2b_wss_do(t, WSS_READ, out, n < 1048576 ? (int)n : 1048576);
    if (!got && n) t->ended = 1;
    lumen_lock_rel(&t->receiving);
    gc_wait_end();
    return (size_t)got;
}

/* Tells the peer that this is the end, and not a cut in the line. */
static void l2b_wss_stop(L2WsTls *t) {
    short next;
    if (!t->ended) l2b_wss_step(t, WSS_GOODBYE, NULL, 0, &next);
    l2b_ossl.ssl_free(t->ssl);
    l2b_ossl.ctx_free(t->ctx);
}
#endif

/* No thread uses the connection any more. */
static void l2b_wss_free(L2WsTls *t) {
    l2b_wss_stop(t);
    lumen_sock_close(t->sock);
    free(t);
}

/* TLS over the connected `sock` with the checked server `host`. It takes the
   socket: it closes it and raises an error if the server cannot be trusted. */
static L2WsTls *l2b_wss_open(LumenSock sock, const char *host) {
    L2WsTls *t = (L2WsTls *)calloc(1, sizeof *t);
    int why = WSS_NO_TLS;
    if (t) {
        t->users = 1;
        t->sock = sock;
        lumen_lock_init(&t->sending);
        lumen_lock_init(&t->receiving);
        why = l2b_wss_start(t, host);
    }
    if (why) {
        free(t);
        lumen_sock_close(sock);
        l2b_wss_fail(why, host);
    }
    return t;
}

/* Reads the answer to the handshake of a WebSocket, and nothing after it: the
   server may have sent messages already. Returns whether it accepts. */
static int l2b_wss_accepted(L2WsTls *t, const char *key) {
    char head[16384];
    size_t n = 0;
    while (n < 4 || memcmp(head + n - 4, "\r\n\r\n", 4) != 0) {
        if (n == sizeof head - 1 || !l2b_wss_recv(t, (uint8_t *)head + n, 1)) return 0;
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
