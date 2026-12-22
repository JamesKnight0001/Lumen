#include "bindgen_sample.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
struct bs_ctx { char name[32]; };
int bs_open(const char *name, bs_ctx **out) {
    if (!name) return -1;
    *out = calloc(1, sizeof **out);
    snprintf((*out)->name, sizeof (*out)->name, "%s", name);
    return 0;
}
const char *bs_name(const bs_ctx *ctx) { return ctx->name; }
void bs_close(bs_ctx *ctx) { free(ctx); }
bs_color bs_next_color(bs_color c) { return c == BS_RED ? BS_GREEN : BS_BLUE; }
enum bs_mode bs_mode_of(bs_ctx *ctx) { return ctx ? BS_MODE_READ : BS_MODE_WRITE; }
int bs_text_len(const char *text) { return text ? (int)strlen(text) : -1; }
const char *bs_find(const char *text, const char *needle) { return strstr(text, needle); }
int bs_event_sum(const bs_event *ev) { return ev->type + ev->at.y + ev->detail.code + ev->half[0] + ev->colors[2] + ev->kind; }
void bs_event_fill(bs_event *ev) {
    memset(ev, 0, sizeof *ev);
    ev->type = 1; ev->at.y = 20; ev->detail.code = 300; ev->whole = 4000; ev->colors[2] = BS_BLUE; ev->kind = 9;
}
int bs_copy(int from, int in, int type) { return from * 100 + in * 10 + type; }
long double bs_long_double(long double x) { return x; }
int import(int x) { return x; }
int bs_each(int n, bs_callback cb, void *user) { int t = 0; for (int i = 0; i < n; i++) t += cb(user, i); return t; }
static int twice(int x) { return 2 * x; }
int (*bs_pick(int which))(int) { return which ? twice : NULL; }
int bs_format(char *buf, size_t cap, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int n = vsnprintf(buf, cap, fmt, ap); va_end(ap); return n; }
int bs_vformat(char *buf, size_t cap, const char *fmt, va_list ap) { return vsnprintf(buf, cap, fmt, ap); }
int bs_wire_value(const bs_wire *w) { return w->value; }

/* Declared by hand in bindgen_headers.py, to check C type names in externs. */
BS_API int bs_neg(int x) { return -x; }
BS_API long bs_neg_long(long x) { return -x; }
BS_API unsigned char bs_top(unsigned char x) { return (unsigned char)(x | 0x80); }
BS_API signed char bs_neg_char(signed char x) { return (signed char)-x; }
BS_API double bs_half(double x) { return x / 2; }
BS_API float bs_halff(float x) { return x / 2; }
BS_API size_t bs_size(size_t x) { return x + 1; }
BS_API const char *bs_bad_utf8(void) { return "a\xE9z"; }
