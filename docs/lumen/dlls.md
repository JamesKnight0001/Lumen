# Building and calling a Windows library (ABI v2)

`lumen build --kind cdylib` produces a Windows DLL with an explicit, versioned C
ABI. The boundary is deliberately typed; Lumen's NaN-boxed values and GC
pointers never cross it directly.

```lumen
# structlib.lm
print("init")                       # runs once, on the first export call

repr(C) struct Vec2:
    x: f64
    y: f64

repr(C) struct Mmio:
    volatile status: u32
    volatile data: u32

export fn add(a: i64, b: i64) -> i64:
    return a + b

export unsafe fn scale(v: *Vec2, k: f64) -> nil:
    v.x = v.x * k
    v.y = v.y * k

export unsafe fn mmio_step(m: *Mmio) -> i64:
    let before = m.status
    m.status = before + 1
    return m.status

export fn greet(name: str) -> str:
    return f"hello, {name}!"

export fallible fn divide(a: i64, b: i64) -> i64:
    if b == 0:
        raise "division by zero"
    return a / b
```

Build it:

```sh
lumen build structlib.lm --kind cdylib -o structlib.dll
```

The build writes:

| File | Purpose |
|---|---|
| `structlib.dll` | PE32+ dynamic library |
| `structlib.h` | C header with `LUMEN_ABI_VERSION 2`, layouts, and assertions |
| `structlib.def` | explicit export list (public name aliases the wrapper symbol) |
| `structlib.dll.a` | GNU import library for MinGW/GCC consumers |

Both native backends support this. LLVM is the default; add `--backend asm` to
use the assembly backend.

The same source can be built as `--kind staticlib` (`.a`) or `--kind obj`
(relocatable object) for an existing C/C++ build. Library kinds require at least
one `export fn`.

## The ABI (version 2)

| Lumen | C | Notes |
|---|---|---|
| `i8/i16/i32/i64` | `int8_t`..`int64_t` | Narrowed on entry, truncated on return. `i64` keeps the 48-bit wrapping payload. |
| `u8/u16/u32/u64` | `uint8_t`..`uint64_t` | Same narrowing rules. |
| `f64` | `double` | IEEE-754 binary64; NaNs are canonicalized on entry. |
| `nil` return | `void` | No value. |
| `str` parameter | `const char *, size_t` | The library copies exactly `len` bytes, preserving embedded NULs. Caller keeps ownership. |
| `str` return | `char *` | A library-allocated NUL-terminated copy; release with `lumen_string_free`. |
| `ptr` / `*ReprCStruct` | `void *` / `Struct *` | Requires `unsafe fn`; only `repr(C)` fields are dereferenceable. |
| `handle` | `uint64_t` | Opaque 48-bit token for a library-owned managed value; release explicitly. |
| `export fallible fn` | `int32_t` + out-parameter | `0` success, `1` caught Lumen error; no exception unwinds into C. |

Rules:

- Only free `export fn` declarations are exported. Methods are rejected.
- Every parameter and return type must be declared. Managed lists, maps,
  structs, closures, and `dynamic` are rejected.
- Export names must be valid non-keyword C identifiers and cannot be `main`,
  `lumen_*`, or `lm_*`.
- Raw pointers require `unsafe fn`. A `repr(C)` struct is passed by pointer, not
  by value.
- There are no default arguments on exports; C passes every argument.
- Calls are **single-threaded**. The collector has one root stack.
- Initialization is lazy on the first export call; there is no `DllMain` work and
  no host `atexit` reporter.
- An uncaught Lumen runtime error terminates the process and prints a stack
  trace; it does not unwind into C. `LUMEN_NO_STACKTRACE=1` suppresses the trace.

The exported symbol is `lumen_export_<name>`; the `.def` aliases it to the public
name. This keeps user names from colliding with runtime symbols. Inspect it:

```sh
objdump -p structlib.dll
# or: llvm-readobj --coff-exports structlib.dll
```

You should see exactly the declared names and the documented helpers
(`lumen_set_allocator`, plus `lumen_string_free`, `lumen_handle_release`, and
`lumen_last_error` when used), with no `main` or internal `lm_*` symbols.

## C layout structs

`repr(C)` and `repr(C, packed)` structs are described, not boxed. The generated
header contains the field types (including `f32`, `f64`, `i8..u64`, `[T; N]`
fixed arrays, and `*T` pointers), size/alignment assertions, and `offsetof`
assertions, so a layout mismatch fails the C build. Nested structs are inline.

`volatile name: T` marks a scalar field as MMIO: the LLVM backend emits
`load volatile`/`store volatile`, and the assembly backend emits direct loads and
stores with no reordering passes. The C header spells the member `volatile T`.
Volatile fields must be scalars.

## Strings, handles, and errors

String results are allocated outside the GC so C ownership is unambiguous:

```c
char *s = greet("world", 5);
if (s) {
    puts(s);
    lumen_string_free(s);
}
```

Handles keep a managed value alive across calls:

```lumen
export fn counter_new(start: i64) -> handle:
    return Counter(start)

export fallible fn counter_add(h: handle, d: i64) -> i64:
    let c = handle_get(h)
    c.value = c.value + d
    return c.value

export fallible fn counter_release(h: handle) -> nil:
    if handle_release(h) != 0:
        raise "invalid handle"
    return
```

Released handles are rejected rather than aliasing a later object. The handle
table is a GC root; release it explicitly. `handle_get`/`handle_release` are
Lumen builtins available to library code.

Fallible exports convert a caught Lumen error into status `1` and leave the
out-parameter untouched. The message is available from `lumen_last_error()`
until the next call.

## Allocator injection

An embedder can route every runtime allocation through its own allocator. Call
this before the first export:

```c
static void *my_alloc(void *ctx, size_t n) { return calloc(1, n); }
static void *my_realloc(void *ctx, void *p, size_t n) { return realloc(p, n); }
static void my_free(void *ctx, void *p) { free(p); }

LumenAllocator a = { my_ctx, my_alloc, my_realloc, my_free };
int rc = lumen_set_allocator(&a);   /* 0 ok, -1 invalid vtable, -2 too late */
```

`alloc` must return zero-filled memory, `realloc` must preserve bytes, and
`free` must accept NULL. The vtable and context must outlive the library.
Switching after the runtime has allocated returns `-2` instead of corrupting the
heap. The end-to-end test uses a counting allocator and verifies deterministic
counters across runs.

## Reproducible builds

`--repro` writes `<artifact>.build.json` next to the output with the compiler
version, target, backend, flags, source SHA-256, artifact hashes, and toolchain
versions/paths. DLL and freestanding links pass content-derived PE metadata
(`/Brepro` and `--no-insert-timestamp`), so rebuilding the same source produces
byte-identical DLLs on the same toolchain. Use `toolchain.lock` and
`lumen doctor --json` to pin and inspect that toolchain.

## Not supported yet

- C++ ABI, SEH, COM interfaces, and callbacks across the boundary.
- Thread-safe or reentrant calls.
- Union/bitfield/packed layout and aggregate returns by value.
- Kernel-mode images and driver packaging (a DLL is a user-mode artifact).
- A Lumen UMDF driver: WDF callbacks and COM lifetime rules are not part of this
  ABI. See `tests/umdf/README.md`.

## Tests

```sh
python tests/dll/run_dll_test.py        # scalar DLL + C consumer
python tests/abi/run_abi_test.py        # v2 layout/strings/handles/allocator
python tests/freestanding/run_freestanding_test.py  # bare-metal i686 ELF
python tests/diagnostics/run_stacktrace_test.py
```

`run_abi_test.py` builds both backends, checks the export table, compiles a C
consumer against the header/import library, runs it, rebuilds the DLL and
requires identical bytes, and also links the fixture as a static library and an
object. The Docker/Windows requirements are Windows, `gcc`, and `objdump`.
