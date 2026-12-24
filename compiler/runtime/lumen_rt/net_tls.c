/* ---- net.tls_* -------------------------------------------------------------
   The connections of a program, over the layer of ws_tls.c: one thread may wait
   in net.tls_recv while others send, and a thread may close it meanwhile. */
static L2WsTls **l2b_net_tls = NULL; static size_t l2b_net_tls_cap = 0;
static LumenLock l2b_net_tls_lock = LUMEN_LOCK_INIT;   /* the table and `users` */

/* The connection `h`, or NULL. Each needs an l2b_net_tls_put. */
static L2WsTls *l2b_net_tls_get(int64_t h) {
    lumen_lock_acq(&l2b_net_tls_lock);
    L2WsTls *t = h > 0 && (uint64_t)h < l2b_net_tls_cap ? l2b_net_tls[h] : NULL;
    if (t) t->users++;
    lumen_lock_rel(&l2b_net_tls_lock);
    return t;
}
static void l2b_net_tls_put(L2WsTls *t) {
    lumen_lock_acq(&l2b_net_tls_lock);
    int last = --t->users == 0;
    lumen_lock_rel(&l2b_net_tls_lock);
    if (last) l2b_wss_free(t);
}

LumenVal lumen_net_tls_connect(LumenVal hv, LumenVal pv) {
    const char *host = rt_text_arg(hv);
    LumenSock sock = l2b_tcp_connect_any(host, (uint16_t)lumen_to_int(pv));
    if (sock == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int why;
    /* On Windows it trusts the authorities of the system alone (decision 0035). */
    L2WsTls *t = l2b_wss_new(sock, host, 0, &why);
    if (!t) return lumen_from_int(-1);
    lumen_lock_acq(&l2b_net_tls_lock);
    size_t at = 1;
    while (at < l2b_net_tls_cap && l2b_net_tls[at]) at++;
    if (at >= l2b_net_tls_cap) {
        size_t cap = l2b_net_tls_cap ? l2b_net_tls_cap * 2 : 16;
        L2WsTls **grown = (L2WsTls **)realloc(l2b_net_tls, cap * sizeof *grown);
        if (!grown) lumen_die_unlock(&l2b_net_tls_lock, "out of memory");
        memset(grown + l2b_net_tls_cap, 0, (cap - l2b_net_tls_cap) * sizeof *grown);
        l2b_net_tls = grown;
        l2b_net_tls_cap = cap;
    }
    l2b_net_tls[at] = t;
    lumen_lock_rel(&l2b_net_tls_lock);
    return lumen_from_int((int64_t)at);
}

LumenVal lumen_net_tls_send(LumenVal hv, LumenVal dv) {
    size_t n = 0;
    const char *data = rt_str_ptr(dv, &n);
    L2WsTls *t = l2b_net_tls_get(lumen_to_int(hv));
    if (!t) return lumen_from_int(-1);
    /* The string may move or go while this thread waits. */
    uint8_t *copy = (uint8_t *)malloc(n ? n : 1);
    int sent = 0;
    if (copy) {
        memcpy(copy, data, n);
        sent = l2b_wss_send(t, copy, n);
        free(copy);
    }
    l2b_net_tls_put(t);
    return lumen_from_int(sent ? (int64_t)n : -1);
}

LumenVal lumen_net_tls_recv(LumenVal hv, LumenVal mv) {
    int64_t most = lumen_to_int(mv);
    if (most > 1048576) most = 1048576;
    L2WsTls *t = most > 0 ? l2b_net_tls_get(lumen_to_int(hv)) : NULL;
    if (!t) return lumen_str_new("");
    uint8_t *got = (uint8_t *)malloc((size_t)most);
    size_t n = got ? l2b_wss_recv(t, got, (size_t)most) : 0;
    l2b_net_tls_put(t);
    LumenVal text = lumen_str_new_len(got ? (const char *)got : "", n);
    free(got);
    return text;
}

LumenVal lumen_net_tls_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    L2WsTls *t = NULL;
    lumen_lock_acq(&l2b_net_tls_lock);
    if (h > 0 && (uint64_t)h < l2b_net_tls_cap && l2b_net_tls[h]) {
        t = l2b_net_tls[h];
        l2b_net_tls[h] = NULL;
        /* Wakes a thread that waits in net.tls_recv, which gives up its share then. */
        if (t->users > 1) shutdown(t->sock, 2 /* both ways */);
    }
    lumen_lock_rel(&l2b_net_tls_lock);
    if (t) l2b_net_tls_put(t);
    return lumen_nil();
}
