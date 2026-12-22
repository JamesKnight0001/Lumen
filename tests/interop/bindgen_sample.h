/* C declarations that real libraries use and that bindgen must turn into
 * bindings that compile and call the right function. See bindgen_headers.py. */
#ifndef BINDGEN_SAMPLE_H
#define BINDGEN_SAMPLE_H
#include <stdarg.h>
#include <stddef.h>
#include "bindgen_sample_types.h"

#define BS_VERSION "1.2.3"
#define BS_LIMIT 64

/* An opaque handle, returned through a pointer to a pointer. */
typedef struct bs_ctx bs_ctx;
BS_API int bs_open(const char *name, bs_ctx **out);
BS_API const char *bs_name(const bs_ctx *ctx);
BS_API void bs_close(bs_ctx *ctx);

/* Enum types by tag and by typedef, as parameters and results. */
BS_API bs_color bs_next_color(bs_color c);
BS_API enum bs_mode bs_mode_of(bs_ctx *ctx);

/* NULL is a valid argument and a valid result. */
BS_API int bs_text_len(const char *text);
BS_API const char *bs_find(const char *text, const char *needle);

/* Nested, unnamed and keyword-named members. */
BS_API int bs_event_sum(const bs_event *ev);
BS_API void bs_event_fill(bs_event *ev);

/* Names that are reserved in Lumen. */
BS_API int bs_copy(int from, int in, int type);

/* Declarations with no Lumen equivalent. They must be reported, not emitted. */
BS_API long double bs_long_double(long double x);
BS_API int import(int x);
static inline int bs_inline(int x) { return x + 1; }

/* A function pointer parameter, a result that is one, and varargs. */
typedef int (*bs_callback)(void *user, int value);
BS_API int bs_each(int n, bs_callback cb, void *user);
BS_API int (*bs_pick(int which))(int);
BS_API int bs_format(char *buf, size_t cap, const char *fmt, ...);
BS_API int bs_vformat(char *buf, size_t cap, const char *fmt, va_list ap);
#endif
