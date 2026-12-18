# Variables

Use `let` to introduce a local name and `=` to update its value. Every `let`
binding can be reassigned. Older code may use `mut x = 10`, which supports the
same assignments as `let x = 10`.

```lumen
let x = 10        # bind a new name
x = x + 1         # reassign the existing name
print(x)          # 11
```

An assignment to an undeclared name is accepted. The interpreter creates a
global in that case, and the native backends allocate a slot in the current
function. Declare new names with `let` for consistent scope across backends.

## Compound assignment

The arithmetic and bitwise compound shorthands are all available:

```lumen
let total = 0
total += 5        # total = total + 5
total -= 2        # total = total - 2
total *= 3        # total = total * 3
total /= 2        # total = total / 2
total %= 3        # total = total % 3
total |= 0x10     # total = total | 0x10
total &= 0xFF     # total = total & 0xFF
total ^= 0x01     # total = total ^ 0x01
total <<= 2       # total = total << 2
total >>= 1       # total = total >> 1
```

`x OP= e` is sugar for `x = x OP e`.

## Compile-time constants (`const`)

Top-level `const` bindings are evaluated at compile time and can be used in expressions and fixed-size array types (`[T; N]`):

```lumen
const PAGE_SIZE: i64 = 0x1000
const MASK: i64 = PAGE_SIZE - 1
```

## Destructuring

`let` can bind several names at once from a list, in order. A function can
return a pair this way.

```lumen
fn endpoints(xs):
    return [xs[0], xs[len(xs) - 1]]

fn main():
    let first, last = endpoints([3, 7, 9])
    print(first, last)        # 3 9
    let a, b = [1, 2, 3]      # a = 1, b = 2
```

`for` destructures each item the same way, which makes pair iteration clean:

```lumen
let points = [[0, 0], [3, 4]]
for x, y in points:
    print(x + y)              # 0, then 7
```

Lumen evaluates the right side once, then reads indices `0`, `1`, and so
on, one per name. Extra elements are ignored. If an index is missing,
destructuring raises an out-of-range error.

## Scope

Parameters and local bindings live in the current function call. An `if`,
`while`, or `for` body shares this frame. A binding created in a branch can
be read after the branch executes.

```lumen
fn main():
    let total = 1
    if true:
        let scale = 3
        total += scale
    print(total, scale)       # 4 3
```

Initialize a result before a conditional or loop when later code needs it.
Use an explicit result variable for the last item in a loop. The value left in
a range loop's iteration variable can differ between backends. A list
comprehension has its own iteration variable.

Top-level `let` binds a name for the file's top-level statements. Pass that
value as an argument when a named function needs it. An anonymous function can
capture it directly.

For state that every function shares, declare a `static`. Functions read it and
assign it by name. `static mut` allows assignment; a plain `static` is
read-only by convention.

```lumen
static mut HITS: int = 0
static mut SEEN: map = {}

fn visit(page: str):
    HITS += 1
    SEEN[page] = true

fn main():
    visit("/")
    visit("/about")
    print(HITS, len(SEEN))   # 2 2
```

A static with a machine type (`u8`, `i32`, `f32`, ...) behaves like native
storage on every engine: a store wraps or rounds to the type, so `u8` 255 plus 1
is 0. A static of any other type (`int`, `float`, `str`, `list`, `map`, a struct)
holds an ordinary Lumen value. The hosted assembly backend does not support
`static`; use the default LLVM backend for native builds.

## A note for the curious

The compiler can keep numeric locals in machine registers or unboxed slots
when it can prove their type. See [how it runs fast](../lumen/performance.md).
