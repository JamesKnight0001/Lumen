# Systems Programming, Raw Memory, and Pointers

Lumen combines Python-clean syntax with zero-overhead systems programming primitives: compile-time constants, radix literals, bitwise operators, `repr(C)` and `repr(C, packed)` structs, `volatile` MMIO fields, fixed-size inline arrays `[T; N]`, typed raw pointers `*T` / `**T`, layout intrinsics (`sizeof`, `alignof`, `offsetof`), and raw memory management (`mem.*`).

Every feature on this page runs with **byte-identical semantics** across `lumen run` (interpreter), `lumen build` (LLVM default backend), and `lumen build --backend asm` (x86-64 assembly backend).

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
| `a & b` | Bitwise AND (48-bit signed) | `a &= b` |
| `a \| b` | Bitwise OR (48-bit signed) | `a \|= b` |
| `a ^ b` | Bitwise XOR (48-bit signed) | `a ^= b` |
| `~a` | Bitwise NOT (48-bit signed) | - |
| `a << b` | Left shift (shift count masked `& 63`, wrapped to 48-bit) | `a <<= b` |
| `a >> b` | Arithmetic right shift (shift count masked `& 63`) | `a >>= b` |
| `a % b` | Modulo | `a %= b` |

---

## 2. Compile-Time Constants (`const`)

Top-level `const` declarations are folded at compile time into every expression and fixed-array length `[T; N]`:

```lumen
const HEADER_MAGIC: i64 = 0x4C4D_4E31
const BUF_LEN: i64 = 16
const MASK: i64 = (1 << 8) - 1
```

Constants can be formed from integer, float, boolean, or string literals, unary/binary arithmetic and bitwise expressions, and previously declared `const` identifiers.

---

## 3. `repr(C)`, `repr(C, packed)`, `[T; N]`, and `volatile`

While normal `struct` types live on the GC heap as NaN-boxed objects, `repr(C)` and `repr(C, packed)` structs have an exact C-compatible memory layout with fixed-width scalar fields, inline fixed-size arrays `[T; N]`, nested `repr(C)` structs, and raw pointers `*T`:

```lumen
const RING_SIZE: i64 = 8

repr(C)
struct Vec3f:
    x: f32
    y: f32
    z: f32

repr(C, packed)
struct UsbSetupPacket:
    bmRequestType: u8
    bRequest: u8
    wValue: u16
    wIndex: u16
    wLength: u16

repr(C)
struct DeviceRegs:
    volatile status: u32
    volatile control: u32
    ring: [u32; RING_SIZE]
```

Supported field types in `repr(C)` structs:
- Signed integers: `i8`, `i16`, `i32`, `i64`
- Unsigned integers: `u8`, `u16`, `u32`, `u64`
- IEEE-754 floats: `f32`, `f64`
- Raw pointers: `ptr`, `*T`, `**T`
- Fixed-size inline arrays: `[T; N]` (where `N` is an integer literal or `const` name)
- Nested `repr(C)` structs

### `volatile` MMIO Fields
Marking a `repr(C)` field `volatile` guarantees that reads and writes emit `load volatile` / `store volatile` in LLVM IR (and uncached direct loads/stores in x86-64 assembly), preventing the optimizer from eliding, caching, or coalescing hardware register accesses.

---

## 4. Compile-Time Layout Intrinsics (`sizeof`, `alignof`, `offsetof`)

Query exact byte sizes, alignments, and field offsets at compile time:

```lumen
print(sizeof(Vec3f))                  # 12
print(alignof(Vec3f))                 # 4
print(sizeof(UsbSetupPacket))         # 8 (packed: alignment 1, no padding)
print(offsetof(DeviceRegs, control))  # 4
print(offsetof(DeviceRegs, ring))     # 8
```

---

## 5. `unsafe:` Blocks, Typed Pointers `*T` / `**T`, and Zero-Call LLVM Lowering

Pointer dereferencing (`*p`), pointer indexing (`p[i]`), `repr(C)` pointer field access (`p.field`, `p[i].field`), and hardware intrinsics require either an `unsafe:` block or an `unsafe fn`:

```lumen
import mem

repr(C)
struct Particle:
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

In the default LLVM backend, `p[i].x` lowers directly to `inttoptr` + `getelementptr inbounds nuw i8` + native `load float` / `store float` instructions with **zero runtime calls**, matching `gcc -O2` and `clang -O2` performance.

---

## 6. The `mem` Module (`import mem`)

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
