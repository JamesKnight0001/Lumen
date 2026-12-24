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

A variable has no value before the first assignment that runs. Reading it then
is an error that names it, on every engine:

```lumen
fn last_even(xs):
    for x in xs:
        if x % 2 == 0:
            let found = x
    return found

print(last_even([1, 4, 7]))  # 4
try:
    print(last_even([1, 3]))
catch e:
    print(e)  # undefined variable: found
```

Give such a variable a value first, for example `let found = nil`, when "none"
is a normal answer.

## Names

A name starts with a letter or `_`, and goes on with letters, digits and `_`.
These words are part of the language and cannot be names: `and`, `as`, `break`,
`catch`, `const`, `continue`, `defer`, `elif`, `else`, `enum`, `false`, `fn`,
`for`, `if`, `impl`, `import`, `in`, `let`, `nil`, `not`, `or`, `raise`,
`return`, `self`, `static`, `struct`, `true`, `try` and `while`.

Other words mean something in one place only, such as `match`, `case`, `from`,
`mut`, `union`, `export`, `trait` and `unsafe`. Everywhere else they are names,
and so are the names of types and of built-in functions:

```lumen
struct Span:
    from: int
    end: int

fn match(text, union = 1): return len(text) * union

let type = "word"
let from = Span(from=2, end=5)
print(match(type, union=2), from.end - from.from)   # 8 3
```

A variable with the name of a built-in function hides that function in its
scope.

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

`x OP= e` means `x = x OP e`.

## Order of evaluation

An assignment evaluates its right side first. It then evaluates the target from
left to right, the object before the index, and stores the value:

```lumen
fn say(name, v):
    print(name)
    return v

let xs = [0, 0]
say("object", xs)[say("index", 1)] = say("value", 7)   # value, object, index
print(xs)                                              # [0, 7]
```

So if the right side replaces the list or struct that the target names, the
assignment changes the new one.

A compound assignment has to read its target first. It evaluates the object and
the index once, reads the element or field, evaluates the right side, and
stores the result in the object it read:

```lumen
struct Box:
    items: list

fn refill(b):
    b.items = [10, 20]
    return 1

let b = Box([1, 2])
let old = b.items
b.items[0] += refill(b)
print(old, b.items)      # [2, 2] [10, 20]
b.items[0] = refill(b)
print(b.items)           # [1, 20]
```

Python uses the same order. In raw memory, a compound assignment through a
typed pointer reads any pointers along its path again for the store.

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
    return xs[0], xs[len(xs) - 1]     # the list [first, last]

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

The values can also stand one by one. An assignment without `let` takes several
names, fields or elements in the same way. All values are computed before the
first is stored, so two variables can swap:

```lumen
mut a, b = 1, 2
a, b = b, a
print(a, b)                   # 2 1

let xs = [1, 2, 3]
xs[0], xs[2] = xs[2], xs[0]
print(xs)                     # [3, 2, 1]
```

One name can have a `*`. It gets a list of what the other names leave over,
which may be empty. This works in `let`, in `for` and in comprehensions:

```lumen
let head, *tail = [1, 2, 3]
print(head, tail)             # 1 [2, 3]
let first, *middle, last = "abcd"
print(first, middle, last)    # a ["b", "c"] d
for name, *scores in [["ann", 3, 4], ["bo"]]:
    print(name, scores)       # ann [3, 4], then bo []
```

With a single value on the right side, Lumen evaluates it once, then reads indices `0`, `1`, and so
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
