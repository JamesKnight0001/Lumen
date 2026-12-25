/* The Lumen runtime, one translation unit in parts.
 *
 * The compiler embeds the parts in this order (src/runtime_source.rs) and
 * builds them as one file, so the C compiler can inline across them. A part
 * may use anything from the parts above it. C tests include this file.
 */
#include "lumen_rt/values.c"        /* NaN-boxed values, tags and object layouts */
#include "lumen_rt/output.c"        /* output that nobody reads */
#include "lumen_rt/math_windows.c"  /* accurate sin, exp and others on Windows */
#include "lumen_rt/errors.c"        /* raise, try and error traces */
#include "lumen_rt/int_overflow.c"  /* errors of integer arithmetic, and wrapping */
#include "lumen_rt/machine_numbers.c"  /* numbers of `extern "C"` functions */
#include "lumen_rt/gc.c"            /* allocation and the garbage collector */
#include "lumen_rt/changes.c"       /* changes of lists and maps that threads share */
#include "lumen_rt/shared.c"        /* objects that several threads can reach */
#include "lumen_rt/faults.c"        /* memory faults, DLL entry and program start */
#include "lumen_rt/objects.c"       /* string building, structs and maps of fields */
#include "lumen_rt/enum_values.c"   /* values of enums with payloads */
#include "lumen_rt/hash.c"          /* hashes of map keys */
#include "lumen_rt/text.c"          /* printing and parsing numbers */
#include "lumen_rt/task_errors.c"   /* errors of tasks that nobody awaited */
#include "lumen_rt/exports.c"       /* exported functions, environment and files */
#include "lumen_rt/sockets.c"       /* TCP and UDP */
#include "lumen_rt/calls.c"         /* calls between Lumen and native code */
#include "lumen_rt/casts.c"         /* `v as T` */
#include "lumen_rt/strings.c"       /* string methods */
#include "lumen_rt/format.c"        /* format specs of f-strings */
#include "lumen_rt/maps.c"          /* the hash map */
#include "lumen_rt/equality.c"      /* `==` of lists and maps */
#include "lumen_rt/lists.c"         /* list methods, sorting and slices */
#include "lumen_rt/container_keys.c" /* lists, maps and enum values as map keys */
#include "lumen_rt/sequences.c"     /* `+`, `+=` and `*` of lists and strings */
#include "lumen_rt/dispatch.c"      /* method calls, checks of C signatures */
#include "lumen_rt/contracts.c"     /* values that a type annotation refuses */
#include "lumen_rt/raw_memory.c"    /* the mem module */
#include "lumen_rt/atomics.c"       /* atomics and threads */
#include "lumen_rt/parallel.c"      /* the fork-join worker pool */
#include "lumen_rt/simd.c"          /* AVX2 and FMA kernels */
#include "lumen_rt/cuda.c"          /* the NVIDIA driver bridge */
#include "lumen_rt/fs.c"            /* path and fs */
#include "lumen_rt/bytes.c"         /* bits and bytes */
#include "lumen_rt/unicode.c"       /* the category of every code point */
#include "lumen_rt/regex.c"         /* the linear-time regex engine */
#include "lumen_rt/process.c"       /* proc and http */
#include "lumen_rt/tensor_memory.c" /* the limit and the buffers of tensors */
#include "lumen_rt/tensor.c"        /* tensor and dynamic libraries */
#include "lumen_rt/big_mul.c"       /* multiplication of big integers */
#include "lumen_rt/big_div.c"       /* division of big integers, hex digits */
#include "lumen_rt/collections.c"   /* set, deque, heap and byte buffers */
#include "lumen_rt/decimal.c"       /* decimal numbers */
#include "lumen_rt/sort.c"          /* sort and sort_by */
#include "lumen_rt/io.c"            /* io, file extras and processes */
#include "lumen_rt/json_encoding.c" /* json extras and encodings */
#include "lumen_rt/json_parse.c"    /* json.parse */
#include "lumen_rt/compress.c"      /* deflate, gzip and zstd */
#include "lumen_rt/tar_zip.c"       /* tar and zip archives */
#include "lumen_rt/crypto.c"        /* hashes, ciphers and signatures */
#include "lumen_rt/datetime.c"      /* datetime and math extras */
#include "lumen_rt/certificates.c"  /* certificate checks on Windows */
#include "lumen_rt/net.c"           /* net extras */
#include "lumen_rt/ws_tls.c"        /* encrypted web sockets */
#include "lumen_rt/net_tls.c"       /* net.tls_* */
#include "lumen_rt/web.c"           /* url, http servers and web sockets */
#include "lumen_rt/sqlite.c"        /* sqlite */
#include "lumen_rt/tensor_nd.c"     /* tensors of any number of dimensions */
