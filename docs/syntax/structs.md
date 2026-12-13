# Structs and methods

A `struct` groups named fields into a new type. Declare each field on its
own indented line, construct a value, and read its fields with dot syntax.

```lumen
struct Vec2:
    x: f64
    y: f64

let v = Vec2(x: 3.0, y: 4.0)
print(v.x, v.y)              # 3.0 4.0
print(v)                     # Vec2(x: 3.0, y: 4.0)
```

## Constructing and reading

In a named construction such as `Vec2(y: 4.0, x: 3.0)`, you can supply
fields in any order. Omitted fields start as `nil` on a managed struct.
Duplicate and unknown field names are errors. Printing a struct shows its
fields in declaration order.

## Methods: `impl`

Behavior goes in an `impl` block. Methods take `self` as the first parameter
and use dot syntax. A method can return a new struct, which makes fluent,
value-style APIs natural:

```lumen
import math

struct Vec2:
    x: f64
    y: f64

impl Vec2:
    fn length(self) -> f64:
        return math.sqrt(self.x * self.x + self.y * self.y)
    fn scaled(self, k):
        return Vec2(x: self.x * k, y: self.y * k)

fn main():
    let v = Vec2(x: 3.0, y: 4.0)
    print(v.length())        # 5.0
    let w = v.scaled(2.0)
    print(w.x)               # 6.0
    print(w.length())        # 10.0
```

The `-> f64` on `length` is an optional return-type annotation. Leave it off (as
`scaled` does) and the method behaves the same.

## How structs relate to the rest

- `type(v)` on a managed struct value returns `"struct"`.
- Managed structs are allocated automatically. The interpreter uses
  reference counting and the native runtime uses a garbage collector.
  See [how memory works](../lumen/memory.md).
- For C-compatible memory layout, raw pointers (`*T`), inline fixed arrays (`[T; N]`), `volatile` MMIO fields, and byte-packed hardware structures, mark the struct `repr(C)` or `repr(C, packed)` - see [Systems programming, raw memory, and pointers](systems-and-memory.md).

## Enums

An `enum` names a fixed set of related constants. Write one variant per
line and refer to it as `Color.Red`. The values work in comparisons,
`match` cases, lists, and map keys.

```lumen
enum Color:
    Red
    Green
    Blue

fn warmth(c):
    match c:
        case Color.Red:
            return "warm"
        case Color.Green, Color.Blue:
            return "cool"

fn main():
    let c = Color.Blue
    print(warmth(c))        # cool
    print(c == Color.Blue)  # true
    print(c, type(c))       # Color.Blue str
```

The parser checks variant names in the file that declares the enum and
represents each as a qualified string, such as `"Color.Blue"`. Writing
`Color.Pink` in that file gives a compile error.
