# Coming from C

Lumen builds native executables, lays out structs like C and can call C. Most
code runs on managed values; raw memory is there when you ask for it.

## Build an executable

```powershell
lumen build main.lm -o main.exe             # Windows
lumen build --backend llvm main.lm -o main  # Linux
```

`--backend llvm` needs Clang; `--backend asm` needs GCC. `@nogc` functions
need the LLVM backend. See [running and building](../lumen/running.md).

## Declarations

```lumen
const SIZE = 4

fn add_up(n: i64) -> i64:
    let total = 0
    for i in 0..n:
        total += i
    return total

fn main():
    print(add_up(SIZE))           # 6
```

Types are optional annotations. There are no semicolons or braces, no `++`,
and a condition must be a boolean.

## `repr(C)` structs

`repr(C)` gives a struct C's size, alignment and field offsets.

```lumen
repr(C) struct Header:
    kind: u16
    length: u16
    id: u32

repr(C, packed) struct Wire:
    tag: u8
    value: u32

print(sizeof(Header), offsetof(Header, id))   # 8 4
print(sizeof(Wire), offsetof(Wire, value))    # 5 1
```

A plain `struct` is a managed object with no C layout.

## Pointers and `mem`

`*T` is a typed pointer. `p[i]` and `p.field` work as `p[i]` and `p->field` do
in C. `mem.alloc` and `mem.free` manage the system heap; nothing frees it for
you. `defer` runs a statement when the block exits. Mark code that relies on
pointer lifetimes and bounds with `unsafe:`.

```lumen
import mem

repr(C) struct Point:
    x: i32
    y: i32

fn main():
    unsafe:
        let pts: *Point = mem.alloc(2 * sizeof(Point))
        defer mem.free(pts)
        pts.x = 1
        pts.y = 2
        pts[1].x = 10
        pts[1].y = 20
        print(pts.x + pts[1].x, pts.y + pts[1].y)
```

Untyped memory uses `mem.read_*` and `mem.write_*`:

```lumen
import mem

fn main():
    unsafe:
        let buf: ptr = mem.alloc(8)
        defer mem.free(buf)
        mem.zero(buf, 8)
        mem.write_u16(buf, 0x1234)
        print(mem.read_u8(buf), mem.read_u8(mem.ptr_add(buf, 1)))
```

`mem.read_u8` reads the low byte first on x86-64, so this prints `52 18`.

## `@nogc` functions

`@nogc` marks a function that must not allocate managed memory. The compiler
checks it. Use it for inner loops over raw buffers.

```lumen
import mem

@nogc
fn total(values: *i64, n: i64) -> i64:
    let sum = 0
    let i = 0
    while i < n:
        sum += values[i]
        i += 1
    return sum

fn main():
    unsafe:
        let values: *i64 = mem.alloc(3 * sizeof(i64))
        defer mem.free(values)
        values[0] = 10
        values[1] = 20
        values[2] = 12
        print(total(values, 3))
```

This prints `42`.

## Calling C

Declare the C signature in an `extern "C"` block. The compiler cannot check it
against the header, so a wrong type can crash the program.

```lumen,no-run: the library name is specific to Windows
extern "C" from "msvcrt.dll":
    fn abs(n: i32) -> i32
    fn strlen(s: str) -> size_t

fn main():
    print(abs(-7), strlen("hello"))
```

On Windows this prints `7 5`. On Linux, name the library `libc.so.6`.

Passing `repr(C)` structs by value works only in built executables, not under
`lumen run`; pass a pointer in both. Read [calling C](../lumen/ffi.md) before
you pass buffers or callbacks, and use `lumen bindgen header.h` to generate
declarations.

```lumen,no-run: needs a compiled C library
repr(C) struct Pair:
    a: i32
    b: i32

extern "C" from "./pairs.dll":
    fn make_pair(a: i32, b: i32) -> Pair

fn main():
    let p = make_pair(5, 7)
    print(p.a, p.b)
```

## What differs from C

- Integer overflow raises an error; it is not undefined behavior.
  `math.wrapping_add`, `math.wrapping_sub` and `math.wrapping_mul` wrap around.
- Lists and maps grow and are garbage collected. Indexing is bounds-checked.
- Errors use `raise` and `try` / `catch`, not return codes.
- There is no preprocessor. Use `const` and `import`.
- There are no header files. Import the source module.

## Next

[Systems programming and memory](../syntax/systems-and-memory.md) ·
[freestanding targets](../lumen/drivers-and-kernels.md)
