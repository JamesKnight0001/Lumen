# Systems Programming, Raw Memory, and Pointers

Use `repr(C)` to describe memory shared with C code. Lumen computes the
size and field offsets for the selected target. In this header, each
unsigned 16-bit field occupies two bytes.

```lumen
repr(C) struct Header:
    kind: u16
    length: u16

print(sizeof(Header), offsetof(Header, length))    # 4 2
```

---

## 1. Radix Literals & Bitwise Operators

Integer literals support hexadecimal (`0x`), binary (`0b`), and octal (`0o`) prefixes with optional `_` visual separators:

```lumen
const PAGE_MASK: i64 = 0xFFFF_F000
const FLAGS: i64     = 0b1010_0101
const PERMS: i64     = 0o755
const MILLION: i64   = 1_000_000
```

Full bitwise and shift operators are built in, along with compound assignments:

| Operator | Meaning | Compound Form |
|---|---|---|
| `a & b` | Bitwise AND (64-bit signed) | `a &= b` |
| `a \| b` | Bitwise OR (64-bit signed) | `a \|= b` |
| `a ^ b` | Bitwise XOR (64-bit signed) | `a ^= b` |
| `~a` | Bitwise NOT (64-bit signed) | - |
| `a << b` | Left shift, wrapped to 64 bits | `a <<= b` |
| `a >> b` | Arithmetic right shift, extending the sign bit | `a >>= b` |
| `a % b` | Modulo | `a %= b` |

In ordinary code a negative shift count raises an error. In
[low-level code](values.md#numbers-in-low-level-code) it does not. A count of
64 or more moves every bit out: a left shift gives 0, and a right shift gives 0,
or `-1` for a negative number.

---

## 2. Compile-Time Constants (`const`)

Top-level `const` declarations are folded at compile time into every expression and fixed-array length `[T; N]`:

```lumen
const HEADER_MAGIC: i64 = 0x4C4D_4E31
const BUF_LEN: i64 = 16
const MASK: i64 = (1 << 8) - 1
```

Constant initializers support scalar literals (including `nil`), constant
arithmetic, bitwise expressions, other constants, and layout queries.
Lumen resolves dependencies before use, including forward references.
Cyclic constant definitions are errors.

---

## 3. `repr(C)`, `repr(C, packed)`, `repr(C, align(N))`, `union`, `[T; N]`, and `volatile`

`repr(C)` lays out fields with target-specific C alignment and padding.
`repr(C, packed)` uses alignment one, and `repr(C, align(N))` enforces a
power-of-two minimum byte alignment (e.g., `16`, `32`, or `64` for SIMD/cachelines).
A `repr(C) union` overlays all fields at offset `0`. A fixed
array such as `[u32; 8]` stores its elements inline. Use `zeroed()` to
zero-initialize a stack `repr(C)` struct, union, or array. Write the layout
specifier and `struct`/`union` on the same physical line.

Static C globals use `static [mut] NAME: T = init`, and UTF-8 byte / UTF-16
wide string literals use `b"..."` and `u"..."` (null-terminated). Use `&x`
to take the address of a variable or function (`&name`), and `expr as T` for
explicit scalar or pointer casts.

```lumen
const RING_SIZE: i64 = 8

repr(C, align(64)) struct Vec3f:
    x: f32
    y: f32
    z: f32

repr(C) union Reg32:
    raw: u32
    bytes: [u8; 4]

static mut TICK_COUNT: u64 = 0u64

repr(C, packed) struct UsbSetupPacket:
    bmRequestType: u8
    bRequest: u8
    wValue: u16
    wIndex: u16
    wLength: u16

repr(C) struct DeviceRegs:
    volatile status: u32
    volatile control: u32
    ring: [u32; RING_SIZE]
```

The following field types have C layouts.

- Signed integers: `i8`, `i16`, `i32`, `i64`
- Unsigned integers: `u8`, `u16`, `u32`, `u64`
- IEEE-754 floats: `f32`, `f64`
- Boolean: `bool` (one byte)
- Raw pointers: `ptr`, `*T`, `**T`
- Fixed-size inline arrays: `[T; N]` (where `N` is an integer literal or `const` name)
- Nested `repr(C)` structs

### `volatile` MMIO Fields

Mark a scalar register field `volatile` when each access matters to the
device. The LLVM backend emits volatile loads and stores for that field.
Hardware cache policy, atomicity, and synchronization are separate concerns.

---

## 4. Compile-Time Layout Intrinsics (`sizeof`, `alignof`, `offsetof`)

With the declarations in the preceding section, the layout queries give
these byte sizes, alignments, and offsets.

```lumen,after-previous
print(sizeof(Vec3f))                  # 64  (align(64) rounds the size up)
print(alignof(Vec3f))                 # 64
print(sizeof(UsbSetupPacket))         # 8  (packed: alignment 1, no padding)
print(offsetof(DeviceRegs, control))  # 4
print(offsetof(DeviceRegs, ring))     # 8
```

---

## 5. Typed pointers and `unsafe` blocks

Annotate a raw pointer with its target type, such as `*Particle`. A
pointer index advances by the size of that type. Use an `unsafe:` block
to mark code that relies on the allocation's lifetime and bounds. Ordinary
hosted pointer operations currently also compile outside such a block.
Use `export unsafe fn` to declare a C entry point with raw pointers.

```lumen
import mem

repr(C) struct Particle:
    x: f32
    y: f32
    vx: f32
    vy: f32

fn step_particles(p: *Particle, n: i64, dt: f64):
    unsafe:
        let i = 0
        while i < n:
            p[i].x = p[i].x + p[i].vx * dt
            p[i].y = p[i].y + p[i].vy * dt
            i = i + 1

fn main():
    unsafe:
        let count = 4
        let buf: *Particle = mem.alloc(count * sizeof(Particle))
        mem.set(buf, 0, count * sizeof(Particle))
        buf[0].x = 1.0
        buf[0].vx = 0.5
        step_particles(buf, count, 2.0)
        print(buf[0].x)   # 2.0
        mem.free(buf)
```

The LLVM backend can lower typed field access to address arithmetic and
native loads and stores. Keep the allocation alive for every access and
free it once through its original pointer.

A read or write through a null typed pointer stops the program with
`null pointer dereference` and exit status 1:

```lumen,error
import mem

fn main():
    let p: *i64 = mem.null()
    print("before")
    print(p[0])   # error: null pointer dereference
```

A compiled program also reports an access outside mapped memory, as
`invalid memory access` with the source location. An out-of-bounds
access that lands in mapped memory is not detected.

`try` catches the null access under `lumen run` and in programs built with
the LLVM backend:

```lumen
import mem

fn read(p: *i64) -> i64:
    try:
        return p[0]
    catch e:
        return -1

print(read(mem.null()))  # -1
```

A program built with the ASM backend has no null check. The access faults,
so the error is printed and the program ends even inside `try`.

---

## 6. The `mem` Module (`import mem`)

Hosted programs can allocate raw memory with `mem`. A positive allocation
size returns a pointer on success. Raw allocations are owned by the caller.
Integer reads return exact Lumen integers. A `u64` value above
`9223372036854775807` reads back as its signed 64-bit equivalent.

| Function | Signature | Description |
|---|---|---|
| `mem.alloc(size)` | `(i64) -> ptr` | Allocate `size` uninitialized bytes on the system heap |
| `mem.realloc(p, size)` | `(ptr, i64) -> ptr` | Resize an existing heap allocation |
| `mem.free(p)` | `(ptr) -> nil` | Free a heap allocation (`0` / `mem.null()` is a safe no-op) |
| `mem.copy(dst, src, n)` | `(ptr, ptr, i64) -> nil` | Overlap-safe `memmove` of `n` bytes |
| `mem.set(dst, byte, n)` | `(ptr, i64, i64) -> nil` | Fill `n` bytes at `dst` with `byte & 0xFF` |
| `mem.cmp(a, b, n)` | `(ptr, ptr, i64) -> i64` | Compare `n` bytes (`-1`, `0`, or `1`) |
| `mem.null()` | `() -> ptr` | Return the null pointer (`0`) |
| `mem.fence()` | `() -> nil` | Full sequential-consistency memory barrier (`fence seq_cst`) |
| `mem.read_i8..read_i64(p)` | `(ptr) -> i64` | Unaligned signed integer read (`i8`, `i16`, `i32`, `i64`) |
| `mem.read_u8..read_u64(p)` | `(ptr) -> i64` | Unaligned unsigned integer read (`u8`, `u16`, `u32`, `u64`) |
| `mem.read_f32(p)` / `read_f64(p)` | `(ptr) -> f64` | Unaligned `f32` (promoted to `f64`) or `f64` read |
| `mem.read_ptr(p)` | `(ptr) -> ptr` | Unaligned pointer read |
| `mem.write_i8..write_ptr(p, v)` | `(ptr, val) -> nil` | Unaligned typed write (`i8..i64`, `u8..u64`, `f32`, `f64`, `ptr`) |
| `mem.vread_u8..vread_i64(p)` | `(ptr) -> i64` | Volatile MMIO read (`u8`, `u16`, `u32`, `u64`, `i32`, `i64`) |
| `mem.vwrite_u8..vwrite_i64(p, v)` | `(ptr, i64) -> nil` | Volatile MMIO write (`u8`, `u16`, `u32`, `u64`, `i32`, `i64`) |
| `mem.alloc_aligned(size, align)` / `free_aligned(p)` | `(i64, i64) -> ptr` | Power-of-two aligned allocation (`_aligned_malloc` / `aligned_alloc`) |
| `mem.virtual_alloc(size, prot)` / `virtual_free(p, size)` | `(i64, i64) -> ptr` | OS virtual page allocation (`RW=1`, `RX=2`, `RWX=3`, `RO=4`) |
| `mem.protect(p, size, prot)` | `(ptr, i64, i64) -> bool` | Change page protection (`VirtualProtect` / `mprotect`) |
| `mem.zero(dst, n)` / `ptr_add(p, n)` / `ptr_sub(a, b)` | — | Zero memory block or perform byte pointer arithmetic |
| `mem.mmap_ro(path)` / `mmap_rw(path, bytes)` | `-> ptr` | Memory-map an existing file read-only or create/map read-write |
| `mem.mmap_size(p)` / `munmap(p)` | — | Query mapped byte length or unmap a `mem.mmap_*` view |

### Bump Arena (`import arena`) & IEEE-754 `bits.*`

- **`arena.new(bytes) -> ptr`**, **`arena.alloc(a, size) -> ptr`** (16-byte aligned, returns `0` when full), **`arena.reset(a)`**, **`arena.used(a) -> i64`**, and **`arena.free(a)`** provide deterministic O(1) arena allocation for VM heaps, parsers, and scratch buffers.
- **`bits.*` IEEE-754 & Half-Precision**: `bits.f64_to_u64`/`u64_to_f64` (full 64-bit bitcast in `@nogc`), lossless 32-bit `bits.f64_hi32`/`f64_lo32`/`f64_from_parts`/`f32_to_u32`/`u32_to_f32`, plus round-to-nearest-even `bits.f32_to_f16`/`f16_to_f32` and `bits.f32_to_bf16`/`bf16_to_f32`.
- **`@nogc` Switch Jump Tables, Hints & Dispatch**: chains of 3+ `var == const_int` checks lower to LLVM `switch` jump tables; `likely(c)`/`unlikely(c)` lower to `@llvm.expect.i1`; `[fn(...) -> ...; N]` arrays support `table[idx](...)` dispatch.
- **`pub import` & `[native]` Manifest**: re-export symbols cleanly across library crates with `pub import` / `pub from ... import ...`, and declare `link_libs`, `lib_dirs`, and `c_sources` in `lumen.toml`'s `[native]` section.

---

## 7. `@nogc`, Inline Assembly, Atomics, Multithreading, SIMD, and `@gpu`

A function decorated with `@nogc` uses no managed memory: no text, lists, maps,
closures, `try` or `raise`, and it calls only other `@nogc` functions and C. The
compiler refuses anything else, on every engine. LLVM compiles it to plain
machine code, and the interpreters run it with
[the same numbers](values.md#numbers-in-low-level-code). Its parameters and its
result need types. Inside `@nogc` or freestanding functions, `asm("...", ...)`
emits LLVM inline assembly.

A function for C to call, `extern "C" fn add(a: i32, b: i32) -> i32:`, has the
same rules and the same numbers. It also works with the assembly back end.

A method of a `repr(C)` struct can be `@nogc` too. It is called with a struct, or
in low-level code with the address of one, and it changes that struct. A method
without `@nogc` is an ordinary method, which low-level code cannot call:

```lumen
repr(C) struct Counter:
    n: u8

impl Counter:
    @nogc
    fn add(self, by: u8) -> u8:
        self.n += by
        return self.n

    fn show(self):
        print(f"count {self.n}")

@nogc
fn twice(c: *Counter):
    c.add(100)
    c.add(100)

fn main():
    let c = Counter(200)
    print(c.add(100))    # 44
    c.show()             # count 44
```

A `@nogc` function can take a function pointer, typed `fn(i64) -> i64`. Pass
a `@nogc` function by name, and the call goes straight to its native code:

```lumen
@nogc
fn square(n: i64) -> i64:
    return n * n

@nogc
fn apply(cb: fn(i64) -> i64, n: i64) -> i64:
    return cb(n)

fn main():
    print(apply(square, 7))   # 49
```

A function without `@nogc` may allocate, so passing one there is a compile
error that says to mark it `@nogc`. A function value held in a variable
(`let f = square`) is a managed closure. Passing that variable stops the
native build with an error that names the line; pass the function by name
instead.

A slice is a pointer with a length, of the type `[]T`. `slice(p, n)` makes one,
`s.ptr` and `s.len` are its parts, and `s[i]` is an element; nothing checks `i`.
Slices work in `@nogc` and freestanding functions of programs built with the
LLVM backend. `lumen run` stops at `slice()` with an error that says so.

```lumen,native
import mem

@nogc
fn sum(xs: []i64) -> i64:
    let total = 0
    for i in 0..xs.len:
        total += xs[i]
    return total

@nogc
fn first_squares(n: i64) -> i64:
    let p: *i64 = mem.alloc(n * 8)
    let xs = slice(p, n)
    for i in 0..n:
        xs[i] = i * i
    let total = sum(xs)
    mem.free(p)
    return total

print(first_squares(5))   # 30
```

- **`atomic.*`**: Hardware atomic memory ops (`fence`, `load/store/add/sub/xchg/cas` on `u32`/`u64`/`i64`).
- **`thread.*` & `sync.*`**: OS threads (`spawn`, `join`, `cpu_count`, `current_id`, `yield`, `sleep_ms`); a value can go from one thread to another ([Objects between threads](../lumen/memory.md)), plus `mutex_*`, `spinlock_*`, `barrier_*`, and bounded `channel_*`.
- **`parallel.for_range(lo, hi, &worker, ctx)` & `parallel for i in lo..hi:`**: Persistent work-stealing/fork-join thread pool over raw integer ranges (including first-class `parallel for` loop syntax).
- **Structs in `@nogc` functions are values**, as in C: `let b = a`, `b = a`, an argument, a field and `return` copy a `repr(C)` struct or a `[T; N]` array, so a change of `b` leaves `a` as it was. Use `&a` to share it. In other functions two names can mean the same struct. The view `a[0:3]` of an array changes the array itself; `lumen run` refuses it and names `lumen build`.
- **Portable SIMD Vector Types (`f32x4`, `f32x8`, `f64x4`, `i32x4`, `i32x8`, `i64x4`)**: Compute directly on LLVM hardware vectors with `+`, `-`, `*`, `/`, plus `simd.splat_*`, `load_*`, `store_*`, `fma_*`, and `hsum_*`. Use `@inline`, `@cold`, and `@align(N)` to guide optimization.
- **`simd.*`, `tensor.*`, & `--native` / `--fast-math` / `--lto` / `--pgo`**: Cache-blocked multi-core AVX2+FMA `gemm_f32` plus `dot_f32`/`dot_f64`/`sum_f32`/`axpy_f32`/`add_f32`/`mul_f32`/`relu_f32`, aligned `32`-byte `f32` `tensor.*` engine (`zeros`, `ones`, `full`, `from_list`, `to_list`, `free`, `rows`, `cols`, `numel`, `data_ptr`, `get`, `set`, `add`, `sub`, `mul`, `scale`, `matmul`, `transpose`, `relu`, `sigmoid`, `softmax`, `sum`, `mean`, `dot`, `argmax`), ThinLTO bitcode linking (`--lto`), PGO (`--pgo-gen` / `--pgo-use`), and host auto-vectorization via `--native` (`-march=native`) and `@fastmath` / `--fast-math`.
- **`@gpu fn` & `gpu.*`**: Functions marked `@gpu` (supporting native `f16`/`bf16`/`f32`/`f64` scalars and pointers, `restrict *T`, `gpu.thread_x`/`block_x`/`block_dim_x`, static/dynamic shared memory `gpu.shared_f32`/`shared_i32`/`shared_f64`/`shared_f16`/`shared_bf16` and `gpu.dynamic_shared_f32`/`f16`/`bf16`/`i32`/`u8`, inline PTX `asm(...)`, warp/shuffle/atomic intrinsics `gpu.lane_id`/`warp_size`/`sync_warp`/`shfl_down_f32`/`shfl_xor_f32`/`atomic_add_f32`/`atomic_add_i32`, and GPU `math.exp`/`log`/`sin`/`cos`/`tanh`/`pow`/`rsqrt`/`sqrt`/`floor`/`ceil`/`fma`/`abs`/`min`/`max`) compile to NVIDIA PTX (`--gpu-arch sm_75`), embed directly into the host executable, and launch via `nvcuda.dll` (`gpu.init`, `gpu.alloc`, `gpu.alloc_pinned`, `gpu.copy_h2d`/`d2h`/`copy_h2d_async`/`copy_d2h_async`, `gpu.arg_*`, `gpu.set_shared_mem`, `gpu.load_ptx`/`unload_module`/`set_module`, `gpu.launch`, `gpu.sync`, and CUDA streams `gpu.stream_create`/`stream_destroy`/`stream_sync`/`set_stream`). See [FlashAttention + RoPE](../../examples/flash_attention_rope.lm).

Freestanding builds provide typed memory operations and bare-metal `io`,
`cpu`, and `atomic` intrinsics without a hosted GC heap. See
[bare-metal kernels and Windows drivers](../lumen/drivers-and-kernels.md).
