# Values and types

Every value has a runtime type. Use `type(value)` to read its name.

```lumen
let amount = 7
print(type(amount), amount / 2)     # i64 3
amount = 7.0
print(type(amount), amount / 2)     # f64 3.5
```

| Kind | Looks like | `type(x)` gives |
|------|-----------|-----------------|
| integer | `0`, `42`, `-7` | `"i64"` |
| float | `3.14`, `1.0`, `2e3` | `"f64"` |
| bool | `true`, `false` | `"bool"` |
| string | `"hi"`, `f"x = {x}"` | `"str"` |
| list | `[1, 2, 3]`, `[]` | `"list"` |
| map | `{"a": 1}`, `{}` | `"map"` |
| struct | `Point(x: 1, y: 2)` | its name, `"Point"` |
| variant of an enum with payloads | `Shape.Box(1, 2)`, `Shape.Dot` | the name of the enum, `"Shape"` |
| variant of an enum without payloads | `Color.Red` | `"str"`: it is a string |
| function or closure | `fn(x) = x + 1` | `"fn"` |
| C buffer | `cffi.cbuf(8)` | `"cbuf"` |
| nil | `nil` | `"nil"` |

## Numbers: integers vs floats

Integer division truncates toward zero. The remainder from `%` has the sign
of the dividend when it is nonzero.

```lumen
print(7 / 2)        # 3      (integer division - the remainder is dropped)
print(7 % 2)        # 1      (modulo)
print(-7 / 2, -7 % 2)  # -3 -1
print(7.0 / 2.0)    # 3.5    (any float operand makes the whole thing float)
print(2 + 3.0)      # 5.0    (mixing promotes to float)
```

The arithmetic operators are `+ - * / % @` (`@` is matrix multiplication, dispatched via `__matmul__`) and `**` (exponentiation).
Exponentiation groups from the right and binds more tightly than multiplication.

```lumen
print(2 ** 3 ** 2)  # 512    (right-associative: 2 ** (3 ** 2))
print(-2 ** 2)      # -4     (** binds tighter than the unary minus)
print(2 ** 10)      # 1024   (int ** non-negative int stays an integer)
print(2 ** -1)      # 0.5    (negative exponent, or any float, gives a float)
```

`print`, `str` and f-strings spell a float the same way on every engine. A
whole number gets `.0`. Any other value gets the fewest digits that read back
as the same float. When two spellings are equally short and equally close,
the last digit rounds up. Floats are written out in full, never with an
exponent, so very large and very small values produce long strings.

```lumen
print(0.1 + 0.2)    # 0.30000000000000004
print(1e15 + 0.25)  # 1000000000000000.3   (the tie rounds up)
print(1e-7)         # 0.0000001
print(1e21)         # 1000000000000000000000.0
```

### Radix literals and visual separators

Integers can be written in decimal, hexadecimal (`0x`), binary (`0b`), or octal (`0o`), with optional `_` separators for readability:

```lumen
print(1_000_000)      # 1000000
print(0xDEAD_BEEF)    # 3735928559
print(0b1010_0101)    # 165
print(0o755)          # 493
```

### Bitwise and shift operators

Bitwise operators work on 64-bit signed two's-complement integers:

```lumen
print(0xFF & 0x0F)    # 15     (bitwise AND)
print(0xF0 | 0x0F)    # 255    (bitwise OR)
print(0xFF ^ 0x0F)    # 240    (bitwise XOR)
print(~0)             # -1     (bitwise NOT)
print(1 << 8)         # 256    (left shift)
print(256 >> 4)       # 16     (arithmetic right shift)
```

### Integers are 64-bit

Lumen integers range from `-9223372036854775808` to `9223372036854775807`
inclusive (`-2⁶³` to `2⁶³−1`) on every engine. A result outside that range
raises an "integer overflow" error: `+`, `-`, `*`, `**`, `//`, `/`, `abs` and
`sum` never give a wrong number.

A number that is written in the program must fit too. `0xffffffffffffffff` and
`18446744073709551615u64` give the 64 bits of an unsigned number, which print as
`-1` in ordinary code.

```lumen
print(140737488355327 + 1)        # 140737488355328
print(1 << 50)                    # 1125899906842624
try:
    print(9223372036854775807 + 1)
catch e:
    print(e)   # integer overflow: the result of `+` does not fit in 64 bits; use floats or bigint, or math.wrapping_add to wrap around
```

Hashes and random number generators want the low 64 bits instead. Write that
with `math.wrapping_add`, `math.wrapping_sub` and `math.wrapping_mul`. Bitwise
operators and shifts work on the 64 bits and never raise. For larger numbers,
use floats or the `bigint` module.

```lumen
import math
print(math.wrapping_add(9223372036854775807, 1))   # -9223372036854775808
print(math.wrapping_mul(6364136223846793005, 3))   # 645664597830827399
```

`int()` of a float outside the range gives the nearest bound. Values that fit in
48 bits are stored inline, and larger ones in a small heap cell, so the range
costs nothing for ordinary numbers. See [how memory works](../lumen/memory.md).

### Numbers in low-level code

A `@nogc` function computes with the types of the machine, on every engine:

- `i8` to `i64` and `u8` to `u64` wrap around at their own width, without an
  error. An unsigned type divides, compares and shifts right without a sign.
- An operator on two types computes with the larger one, and with the unsigned
  one of two that have the same size. A float type wins over an integer type.
  `min`, `max` and `a if c else b` choose in the same way.
- A number that is written, such as `5`, takes the type that it is used with.
  `5u8` and `1.5f32` have the type that they name. Ordinary code reads the
  suffix as a check that the number fits.
- `f32` rounds each result to its precision.
- Shifting by the width of the type or more moves every bit out.
- A float that does not fit in the integer type of a cast gives the nearest
  number of 32 bits, or of 64 bits for `u32`, `i64` and `u64`, which is then cut
  to the type. NaN gives 0.
- An integer division by zero is an error, as in ordinary code.

```lumen
@nogc
fn next(seed: u64) -> u64:
    return seed * 6364136223846793005 + 1442695040888963407

@nogc
fn digit(n: u64) -> u64:
    return n % 10

@nogc
fn sum(a: u8, b: u8) -> u8:
    return a + b

print(digit(next(42)))    # 3
print(sum(200, 100))      # 44
```

Ordinary code has no unsigned numbers, so it sees a `u64` above 2⁶³−1 as a
negative `int` with the same bits.

### Casts with `as`

The type after `as` decides the result, on every engine:

- An integer type (`u8`, `i32`, `int`, `c_int`) cuts the number to its width
  and sign, as C does. A float loses its fraction first. A float outside the
  range of 64 bits is an error.
- A float type rounds to its precision: `f32`, `f16` and `bf16` keep fewer
  digits than `f64`.
- For a number, `true` is 1, and `false` and `nil` are 0.
- `as bool` takes a bool, or `nil` as `false`. For a number, write `n != 0`.
- `as ptr` gives the address of a buffer or of the text of a string.
- Text, a list, a map, a function or a struct is not a number, so casting one
  to a number is an error.
- Any other type, such as a struct or `list`, leaves the value as it is.

```lumen
print(300 as u8)      # 44
print(200 as i8)      # -56
print((-1) as u32)    # 4294967295
print(300.7 as u8)    # 44
print(2 as f64)       # 2.0
print(2.9 as f32)     # 2.9000000953674316
print(true as int)    # 1
let word = "12"
try:
    print(word as int)
catch e:
    print(e)          # cast to int expected a number, got str; use int(s) to read a number
```

`as` binds before a minus sign, so `-1 as u32` is `-(1 as u32)`.

Use `int(v)` and `float(v)` to convert ordinary values, including text. In
low-level code a float that does not fit [gives the nearest
number](#numbers-in-low-level-code) instead of an error.

## Booleans and nil

`true` and `false` are booleans. Functions return `nil` when they reach the
end of a block without returning a value. A map's `get(key)` also returns
`nil` when the key is absent.

A condition accepts a boolean or `nil`, which takes the false branch.
Numbers, strings, and collections used as conditions raise an error. Write
an explicit comparison such as `count != 0`. The operators `and` and `or`
evaluate the right operand only when its value is needed. Use `not` to
negate a boolean and parentheses to negate a comparison; `not nil` is `true`.
To test for a missing value, write `value == nil`.

```lumen
print(true and false)   # false
print(true or false)    # true
print(not true)         # false
let xs = ["ready"]
let i = 0
if 0 <= i and i < len(xs):
    print(xs[i])        # ready
```

## Equality and comparison

`==` and `!=` test value equality across int and float. The ordering operators
`< <= > >=` work on numbers and strings. Strings compare lexicographically, byte
by byte, so `"apple" < "banana"`, and uppercase sorts before lowercase:

```lumen
print(1 == 1.0)         # true
print("Dog" < "dog")    # true   (uppercase 'D' sorts before lowercase 'd')
```

Comparisons chain as in Python: `a == b == c` holds when `a == b` and `b == c`
do. Each value is computed once, and none after the first comparison that
fails. `<`, `<=`, `>` and `>=` chain with each other, and so do `==` and `!=`.
Parentheses make a result a value of its own, as in `(a == b) == false`. `in`
does not chain with another comparison, so that needs parentheses too.

```lumen
let x = 5
print(0 < x < 10)                 # true
print(0 <= x <= 3)                # false
print(5 == x == 5)                # true
print((5 == x) == 5)              # false
```

Two lists are equal when they have equal items in the same order. Two maps are
equal when they have the same keys with equal values, in any order. This holds
for nested lists and maps too, and `!=`, `in` and the list methods `contains`,
`index`, `count` and `remove` follow the same rule.

```lumen
print([1, [2, 3]] == [1, [2.0, 3]])              # true
print({"a": 1, "b": 2} == {"b": 2, "a": 1})      # true
print([1, 2] == [2, 1], [1, 2] in [[1, 2], 3])   # false true
```

A struct is compared by its `__eq__` method. Without one, a struct is equal only
to itself, as are functions and byte buffers. Two values of an
[enum with payloads](structs.md#tagged-enums-with-payloads) are equal when they
are the same variant and their payloads are equal. The key of a map is found by the
same rules. A map stores [a copy of a list or map](maps.md#lists-and-maps-as-keys)
that is a key.

```lumen
let a = [1, 2]
let m = {a: "found"}
print(a in m, [1, 2] in m)                       # true true
```

Comparing two different values that contain themselves, or that are nested more
than 200 deep, raises an error.

To compare contents, compare the parts, or give a struct an `__eq__` method.

## Type annotations and `any`

Annotations are optional, and each one is a promise. A value that does not fit
is an error, in a parameter, a return value, a variable or a field. The
compiler finds what it can before the program starts. Anything else is checked
when the value gets there:

```lumen
fn double(n: int) -> int:
    return n * 2

let inputs = [4, "four"]
print(double(inputs[0]))      # 8
try:
    print(double(inputs[1]))
catch e:
    print(e)   # type error in call to 'double': expected 'int', found 'str'
```

An `int` fits where a `float` is expected, and stays an int: the type is a check
and no conversion. So `/` still drops the remainder of two ints. Write `2.0` or
`float(x)` where the result must be a float:

```lumen
fn half(x: float) -> float: return x / 2
fn exact_half(x: float) -> float: return x / 2.0

print(half(5.0), half(5), exact_half(5))   # 2.5 2 2.5
let ratio: float = 5
print(ratio, float(ratio))                 # 5 5.0
```

Three places do convert the int, because they hold a float of the machine: a
`static`, a `const` with a value known at compile time, and the parameters,
variables and results of an `@nogc` function.

A machine type such as `u8` takes any int here; see
[statics](variables.md#shared-state-static) and [casts](#casts-with-as) for where
a value wraps.

Write `T?` for a value that may be `nil`, and `any` (or `dynamic`) for a value of
any type:

```lumen
struct Node:
    value: int
    next: Node?           # another Node, or nil

fn describe(x: any) -> str:
    return f"{x}"
```

`list[T]` and `map[K, V]` name the types of the items, and `(A, B)` those of a
list with a fixed length. A list or map fits when its items fit:

```lumen
struct Body:
    x: f64

fn total(bs: list[Body]) -> f64:
    let t = 0.0
    for b in bs:
        t += b.x
    return t

fn main():
    print(total([Body(1.0), Body(2.5)]))   # 3.5
```

```lumen
let sizes: map[str, list[int]] = {"small": [1, 2], "none": []}
print(sizes)                               # {"small": [1, 2], "none": []}
```

A check looks at the first 8 items, so a call with a long list is as fast as
one with a short list. An item of another type that comes later, or that a
`push` adds, is an error where the program uses it.

A name that is no type is an error, also in a function that is never called. For
the types of other languages it says what to write:

```lumen,error
fn count(words: List[string]) -> Dict[string, int]:   # unknown type 'List'; write `list[str]`
    return {}
```

## Membership: `in` / `not in`

`in` checks list elements, substrings, or map keys. Its result is a boolean.

```lumen
print(3 in [1, 2, 3])     # true   (element of a list, by value)
print("ell" in "hello")   # true   (substring of a string)
print("k" in {"k": 1})    # true   (key of a map)
print(9 not in [1, 2, 3]) # true
```

## Operator precedence

The table lists infix operators from lowest to highest precedence.

| Operation | Operators |
| --- | --- |
| Conditional expression | `x if condition else y` |
| Pipeline | `\|>` (inserts LHS as first arg, or replaces `_`) |
| Null coalescing | `??` (short-circuits when LHS != `nil`) |
| Logical OR | `or` |
| Logical AND | `and` |
| Equality | `==`, `!=` |
| Ordering and membership | `<`, `<=`, `>`, `>=`, `in`, `not in` |
| Range | `..` |
| Bitwise OR | `\|` |
| Bitwise XOR | `^` |
| Bitwise AND | `&` |
| Shifts | `<<`, `>>` |
| Addition and subtraction | `+`, `-` |
| Multiplication, matrix multiplication, division, remainder | `*`, `@`, `/`, `%` |
| Exponentiation | `**` |

The pipeline (`|>`) and null-coalescing (`??`) operators compose cleanly left-to-right:

```lumen
fn maybe_name():
    return nil

fn clamp(lo, x, hi):
    return lo if x < lo else (hi if x > hi else x)

let fallback = maybe_name() ?? "anonymous"
let root = 4 |> math.sqrt
let clamped = 15 |> clamp(0, _, 10)   # `_` picks the piped slot explicitly
print(fallback, root, clamped)        # anonymous 2.0 10
```

`<`, `<=`, `>` and `>=` bind stronger than `==` and `!=`: `a < b == c` is
`(a < b) == c`. Use `not (a == b)` or `a != b` to negate equality.

## Trailing commas are fine

Lists, maps, calls, and named function parameter lists accept a trailing
comma. Omit the trailing comma in an anonymous function's parameter list.

```lumen
let xs = [
    1,
    2,
    3,
]
```
