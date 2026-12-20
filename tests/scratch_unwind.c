/* Scratch buffers are released when a raise is caught (MEM-05).

   Runtime functions copy their byte input (rt_extract_bytes) and build
   output in growable buffers (L2BBuf) with plain malloc. A raise longjmps
   past their free(), so each buffer is recorded, and the catch frees the
   ones recorded inside its try. This harness raises from inside decoders on
   corrupt input, catches each raise the way compiled code does
   (lumen_try_push, setjmp, lumen_try_unwind_arena) and checks that the
   scratch registry is back to its size before the try, and for counted
   (xalloc) buffers that the live count is too. It also checks that
   a successful call leaves nothing recorded, and that a buffer recorded
   before an inner try survives a raise caught by that try. */
#include "../compiler/runtime/lumen_rt.c"

#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, ...)                                              \
    do {                                                              \
        if (!(cond)) {                                                \
            failures++;                                               \
            printf("FAIL %s:%d: ", __FILE__, __LINE__);                \
            printf(__VA_ARGS__);                                      \
            printf("\n");                                             \
        }                                                             \
    } while (0)

typedef LumenVal (*Decoder)(LumenVal);

/* Call f(arg) inside a try. Returns 1 if it raised and the raise was
   caught, 0 if it returned. */
static int call_caught(Decoder f, LumenVal arg) {
    LumenJmp *buf = lumen_try_push();
    if (lumen_setjmp(buf) != 0) {
        lumen_try_unwind_arena();
        return 1;
    }
    f(arg);
    lumen_try_pop();
    return 0;
}

static LumenVal drop_tail(LumenVal list, int n) {
    LumenList *l = (LumenList *)unbox_ptr(list);
    LumenVal out = lumen_list_new((int64_t)l->len);
    for (size_t i = 0; i + (size_t)n < l->len; i++) lumen_list_push(out, l->items[i]);
    return out;
}

static void expect_raise_releases(const char *what, Decoder f, LumenVal bad) {
    int before = lumen_scratch_n;
    for (int i = 0; i < 100; i++) {
        int raised = call_caught(f, bad);
        CHECK(raised, "%s: corrupt input did not raise", what);
        if (!raised) return;
    }
    CHECK(lumen_scratch_n == before, "%s: %d scratch buffer(s) left after 100 caught raises",
          what, lumen_scratch_n - before);
}

static void expect_success_releases(const char *what, Decoder f, LumenVal good) {
    int before = lumen_scratch_n;
    int raised = call_caught(f, good);
    CHECK(!raised, "%s: valid input raised: %s", what, lumen_err_buf);
    CHECK(lumen_scratch_n == before, "%s: %d scratch buffer(s) left after a successful call",
          what, lumen_scratch_n - before);
}

int main(void) {
    LumenVal text = lumen_str_new("the quick brown fox jumps over the lazy dog, again and again and again");

    LumenVal doc = lumen_map_new();
    LumenVal items = lumen_list_new(0);
    lumen_list_push(items, lumen_from_int(1));
    lumen_list_push(items, lumen_str_new("a string long enough to need its own bytes"));
    lumen_map_set(doc, lumen_str_new("items"), items);
    LumenVal packed = lumen_encoding_msgpack_encode(doc);
    expect_success_releases("msgpack_decode", lumen_encoding_msgpack_decode, packed);
    expect_raise_releases("msgpack_decode truncated", lumen_encoding_msgpack_decode, drop_tail(packed, 3));

    LumenVal deflated = lumen_compress_deflate(text);
    expect_success_releases("inflate", lumen_compress_inflate, deflated);
    expect_raise_releases("inflate truncated", lumen_compress_inflate, drop_tail(deflated, 4));

    LumenVal gz = lumen_compress_gzip(text);
    expect_success_releases("gunzip", lumen_compress_gunzip, gz);
    expect_raise_releases("gunzip truncated", lumen_compress_gunzip, drop_tail(gz, 6));

    LumenVal z = lumen_compress_zlib_compress(text);
    expect_success_releases("zlib_decompress", lumen_compress_zlib_decompress, z);
    expect_raise_releases("zlib_decompress truncated", lumen_compress_zlib_decompress, drop_tail(z, 5));

    /* Counted buffers (xalloc): json.stringify raises past depth 512, and a
       caught raise must give back the JBuf it was filling, so the live
       count returns to where it was. */
    LumenVal deep = lumen_list_new(0), cur = deep;
    for (int i = 0; i < 600; i++) {
        LumenVal next = lumen_list_new(0);
        lumen_list_push(cur, next);
        cur = next;
    }
    LumenVal shallow = lumen_list_new(0);
    lumen_list_push(shallow, lumen_str_new("x"));
    expect_success_releases("json.stringify", lumen_json_stringify, shallow);
    int64_t live_before = lumen_live_count();
    expect_raise_releases("json.stringify too deep", lumen_json_stringify, deep);
    CHECK(lumen_live_count() == live_before, "json.stringify too deep: live count moved by %lld",
          (long long)(lumen_live_count() - live_before));

    /* A buffer recorded before an inner try belongs to the outer frame: the
       inner catch must leave it alone. */
    void *outer = rt_scratch_add(malloc(16));
    int before = lumen_scratch_n;
    CHECK(call_caught(lumen_encoding_msgpack_decode, drop_tail(packed, 3)), "inner raise not caught");
    CHECK(lumen_scratch_n == before && rt_scratch_find(outer) >= 0,
          "inner catch released a buffer recorded before its try");
    rt_scratch_free(outer);
    CHECK(lumen_scratch_n == before - 1, "rt_scratch_free did not drop the record");

    if (failures) {
        printf("scratch unwind: %d failure(s)\n", failures);
        return 1;
    }
    printf("scratch unwind: all checks passed\n");
    return 0;
}
