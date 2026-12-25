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
fields in any order; their values are evaluated in the order you write them. A field must be given, unless it has a
default value or a type that includes `nil`: `T?` or `any`. Such a field starts
as `nil`. (In freestanding code, the fields of a `repr(C)` struct start as 0.)
Duplicate and unknown field names are errors. `Vec2(y=4.0, x=3.0)` means the
same, and names may follow positions, as in `Vec2(3.0, y=4.0)`. Printing a struct shows its
fields in declaration order.

Field types are checked when the compiler can see them: a constructor
argument, or an assignment such as `p.x = v` when `p` is known to be a `P`.
A value whose type is only known at run time is not converted or checked,
so an `f64` field given the integer `1` holds `1`.

### Fields with a default

`name: type = value` gives a field a value for constructions that leave it out.
The value is computed anew for each of them, so two structs never share a list.
The fields after it need a default as well.

```lumen
struct Job:
    name: str
    tries: int = 3
    log: list = []

let a = Job("build")
a.log.push("started")
print(a)                        # Job(name: "build", tries: 3, log: ["started"])
print(Job("test", tries=1))     # Job(name: "test", tries: 1, log: [])
```

### The name of a struct as a function

The name of a struct is also a function that makes a value. As a value, it
takes the fields without a default. The variant of an enum that holds values
works the same way.

```lumen
struct Item:
    name: str
    count: int = 1

print(["pen", "cup"].map(Item))
# [Item(name: "pen", count: 1), Item(name: "cup", count: 1)]
let make = Item
print(make("ink"))              # Item(name: "ink", count: 1)
```

A generic struct as a function makes structs that take anything, like
`Box[any]`. To have the types checked, give them: `xs.map(Box[int])`.

## Methods: `impl`

Behavior goes in an `impl` block. Methods take `self` as the first parameter
and use dot syntax. A field that holds a function is
called the same way, `button.on_click(event)`. A method can return a new struct, which makes fluent,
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

A method name that no struct and no builtin type has is an error before the
program runs, also in a function that is never called:

```lumen,error
struct Pin:
    n: int

impl Pin:
    fn turn(self):
        return self.n + 1

fn step(pin):
    return pin.trun()      # error: no type has a method 'trun'; did you mean 'turn'?

fn main():
    print(step(Pin(1)))
```

So is a call of a field that cannot hold a function: `pin.n()` says that `n`
holds an `int`, and `Pin(1).upper()` that a `Pin` has no such method. Where the
type of the value is not known and some type has the method, the error comes when
the call runs, with the same text: `no method 'upper' on struct 'Pin'`. For a
method of another language the error says what to write: `xs.length()` is
`len(xs)`.

### Functions of a type

A function in an `impl` block without `self` belongs to the type itself. Call
it with the name of the struct or enum:

```lumen
struct Color:
    r: int
    g: int
    b: int

impl Color:
    fn gray(v): return Color(v, v, v)
    fn sum(self): return self.r + self.g + self.b

print(Color.gray(10).sum())     # 30
print([1, 2].map(Color.gray).len())    # 2
```

There is no special name for a constructor: `Color(1, 2, 3)` makes a value.

### Methods of the same name

Structs can have methods of the same name with other parameters. The value
before the `.` decides which one runs, also when only the running program knows
its type:

```lumen
struct Client:
    name: str
struct Member:
    nick: str
impl Client:
    fn send(self, *lines): return f"{self.name}: {len(lines)} lines"
impl Member:
    fn send(self, text, loud=false): return text + "!" if loud else text

for who in [Client("c"), Member("m")]:
    print(who.send("hello"))              # c: 1 lines, then hello
    try: print(who.send("hello", loud=true))
    catch e: print(e)                     # `send` has no parameter `loud`; ...
```

Arguments that fit none of the structs are an error before the program runs.

## How structs relate to the rest

- `type(v)` gives the name of the struct as its source file has it: `"Point"`,
  also for a struct from another module. For an instance of a generic struct it
  is the name without the types: `"Pair"` for `Pair[int](1, 2)`. `print` shows the
  same name. A `catch e` can tell errors apart by it.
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

A variant of an enum without payloads is a string, such as `"Color.Blue"`, so
`type` gives `"str"`. The parser checks variant names in the file that declares
the enum. Writing `Color.Pink` in that file gives a compile error.

### Tagged enums with payloads

Variants can carry tuple-style payload fields (`Variant(a, b)` or `Variant(a: T)`).
`match` destructures payloads cleanly, supports guards after bindings, and verifies
at compile time that enum matches without `case _:` cover every variant:

```lumen
enum Activation:
    Relu
    Scale(alpha: f64)

fn apply(act: Activation, x: f64) -> f64:
    match act:
        case Activation.Relu:
            return x if x > 0.0 else 0.0
        case Activation.Scale(a) if a > 0.0:
            return x * a
        case Activation.Scale(_):
            return 0.0
```

`type` gives the name of the enum, for every variant. A value prints as it is
written. `==` compares the variant and the payloads, as it compares lists, and
`in`, `index`, `count` and `remove` ask the same question. As the key of a map or
the member of a set, a value is found by its variant and its payloads too.

```lumen
enum Shape:
    Dot
    Box(int, str)
    Group(any)

let shapes = [Shape.Dot, Shape.Box(1, "q")]
print(shapes, type(shapes[0]))                 # [Shape.Dot, Shape.Box(1, "q")] Shape
print(Shape.Box(1, "q") == shapes[1])          # true
print(shapes.index(Shape.Box(1, "q")))         # 1
print(Shape.Group([Shape.Dot]) == Shape.Group([Shape.Dot]))   # true

let sizes = {Shape.Box(1, "q"): "small"}
print(sizes[Shape.Box(1, "q")])                # small
```

The payloads have no field names: read them with `match`. A payload that `==`
compares by identity, such as a struct without `__eq__`, counts by identity here
too. An `impl` block for the enum can define `__eq__`, `__hash__` and `__str__`
and replace these rules. `json.stringify` writes `null` for such a value, as for a
struct: build a map in a `match` to choose its JSON.

A `match` can ask any value for a variant, for example the value of a `catch`:

```lumen
enum Failure:
    Missing(str)
    Denied

fn explain(e):
    match e:
        case Failure.Missing(path):
            return f"no {path}"
        case Failure.Denied:
            return "not allowed"
        case _:
            return f"other: {e}"

print(explain(Failure.Missing("a.txt")), explain("boom"))   # no a.txt other: boom
```

Without `case _:`, a `match` that covers every variant raises an error for a value
that is not of the enum.

## Operator overloading

Structs can customize arithmetic, `@` (`__matmul__`), indexing, calls, length,
formatting, and ordering by defining dunder methods inside `impl Type:`:

- Binary arithmetic & matmul: `__add__`, `__sub__`, `__mul__`, `__div__`, `__mod__`, `__matmul__`
- Unary & conversions: `__neg__`, `__len__`, `__str__`
- Comparisons: `__eq__` (used by `==` and `!=`), `__lt__` (used by `<`, `<=`, `>`, `>=`, and by `sort`, `sort_by`, `sorted`, `min`, `max` and heaps)
- Indexing & invocation: `__getitem__`, `__setitem__`, `__call__`

## Struct keys in maps and sets

A struct can be a key of a map, and so a member of a set. Give it both methods
to find keys by their value:

- `__eq__(self, other)` says whether two keys are the same key.
- `__hash__(self)` returns an `int`. The map uses it to compare a key only with
  the stored keys that have the same value.

```lumen
struct Point:
    x: int
    y: int

impl Point:
    fn __eq__(self, other): return self.x == other.x and self.y == other.y
    fn __hash__(self): return self.x * 31 + self.y

fn main():
    let names = {Point(x: 0, y: 0): "origin"}
    names[Point(x: 2, y: 3)] = "door"
    print(names[Point(x: 2, y: 3)])      # door
    print(Point(x: 0, y: 0) in names)    # true
    print(Point(x: 1, y: 1) in names)    # false
```

Follow these rules:

- **Equal keys must have equal hashes.** Compute the hash only from fields that
  `__eq__` compares. Otherwise a key may not be found.
- **Do not change a key while it is in a map.** The map keeps the hash from the
  time of the insert. Remove the key, change it, and insert it again.
- Sets and `group_by` follow the same rule: two equal structs are one member of a
  set, and the first one stays.
- Without `__eq__`, a struct is found by identity: only the same value finds it.
  `__hash__` alone does not change that.
- A struct in a list or tuple that is a key follows these rules too:
  `m[(point, 1)]` asks `__eq__` of `point`.
- With `__eq__` but without `__hash__`, equal keys are found, but each search
  asks every such key, so a large map is slow.

## Traits and monomorphized generics

Define shared interfaces (with required stubs and optional default methods) via
`trait Name:`, implement them with `impl Name for Type:`, and parameterize structs,
`impl` blocks, and functions with `[T]` or bounded `[T: Trait]`:

```lumen
trait Module:
    fn forward(self, x: i64) -> i64
    fn tag(self) -> str = "Module"

struct Scale:
    k: i64

impl Module for Scale:
    fn forward(self, x: i64) -> i64:
        return x * self.k

struct Pair[A, B]:
    first: A
    second: B

fn run_layer[M: Module](layer: M, x: i64) -> i64:
    return layer.forward(x)
```

Each set of types gets its own copy of the function or struct when the program
is compiled, so a generic call costs no more than a plain one.

The arguments of a call tell the types: `Box(3)` is a `Box[int]`. Where they do
not, because a variable holds a list, a value without a known type or first an
int and then a string, the parameter is `any`, and the call works with whatever
the variable holds:

```lumen
struct Stack[T]:
    items: list[T]

impl Stack[T]:
    fn push(self, x: T) -> void: self.items.push(x)

fn first[T](xs: list[T]) -> T: return xs[0]

let xs = [1, "two"]
print(first(xs))             # 1

let s = Stack([])            # a Stack[any]
s.push(1)
s.push("two")

let t: Stack[int] = Stack([])
t.push(3)                    # t.push("three") is an error
```

- A type can name any `Box`: `b: Box` and `b: Box[any]` take a `Box[int]` and a
  `Box[str]`. `b: Box[int]` takes only a `Box[int]`, so write the types where the
  value is made: `Box[int](x)`, or `let b: Box[int] = Box(x)`.
- With a bound, `[M: Module]`, every type that is known when the program is
  compiled must have the trait. A value of unknown type is not refused at the
  call; a method that it does not have is an error when the function calls it.
- In `@nogc`, `@gpu` and freestanding code every type must be known. If the
  arguments do not tell it, the compiler asks for it: `first[int](xs)`.
