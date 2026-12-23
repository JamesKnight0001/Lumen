# Coming from Python

Indentation, `for`, `if`/`elif`/`else`, f-strings and list comprehensions work
much as you expect. This page covers what differs.

When you write a word from Python out of habit, the error names Lumen's:

```text
parse error[E0002]: line 1: expected the end of the line, found `f`; a function starts with `fn`: `fn f(x):`
```

## Common idioms

| Python | Lumen |
| --- | --- |
| `def f(x):` | `fn f(x):` |
| `x = 1` (new name) | `let x = 1` |
| `lambda x: x * 2` | `fn(x) = x * 2` |
| `None`, `True`, `False` | `nil`, `true`, `false` |
| `for i in range(n):` | `for i in 0..n:` |
| `xs.append(v)` | `xs.push(v)` (`append` also works) |
| `xs[-1]` | `xs[len(xs) - 1]` |
| `sorted(xs)` | `let ys = xs.copy()` then `ys.sort()` |
| `d.get(k, 0)` | `d.get(k, 0)` |
| `k in d` | `k in d` |
| `sep.join(xs)` | `sep.join(xs)` |
| `try:` / `except Exception as e:` | `try:` / `catch e:` |
| `raise ValueError("x")` | `raise "x"` |
| `class P:` with `__init__` | `struct P:` and `impl P:` |
| `import json` / `json.loads(s)` | `import json` / `json.parse(s)` |
| `open(p).read()` | `os.read(p)` |
| `sys.argv[1:]` | `os.user_args()` |

## Conditions need a boolean

Empty lists, empty strings and `0` are not false. Writing `if items:` is an
error. Compare instead.

```lumen
let items = []
if len(items) == 0:
    print("empty")
let name = nil
if name == nil:
    print("no name")
```

## Containers compare by identity

`==` on two lists or two maps asks whether they are the same object. Compare
the elements when you need value equality. Structs behave the same way.

```lumen
let a = [1, 2]
let b = [1, 2]
let c = a
print(a == b, a == c)             # false true

fn same(x, y):
    if len(x) != len(y):
        return false
    for i in 0..len(x):
        if x[i] != y[i]:
            return false
    return true

print(same(a, b))                 # true
```

## Integers are 64-bit

Integer arithmetic wraps at 64 bits instead of growing. `/` between two
integers gives an integer.

```lumen
print(7 / 2, 7.0 / 2)             # 3 3.5
print(-7 / 2)                     # -3
print(2 ** 10)                    # 1024
```

Division truncates toward zero, where Python's `//` rounds down.

## Strings are bytes

`len`, indexing and slicing count UTF-8 bytes, so an index can land inside a
character. A `for` loop visits characters.

```lumen
let word = "café"
print(len(word))                  # 5
for ch in word:
    print(ch)
```

## No chained comparisons, no `%` formatting

```lumen
let x = 5
print(0 < x and x < 10)           # true
print(f"{3.14159:.2f}|{42:>5}")   # 3.14|   42
```

`round(x)` and `round(x, digits)` round halves away from zero, so `round(2.5)`
is 3 where Python gives 2.

## Closures

Nested `fn name():` declarations are not supported. Bind an anonymous function
with `let`. It can change the variables around it without `nonlocal`.

```lumen
fn make_counter():
    let n = 0
    let next = fn():
        n += 1
        return n
    return next

let counter = make_counter()
counter()
print(counter())                  # 2
```

## Functions and arguments

Default values work. Pass arguments by position: Lumen has no keyword
arguments for functions, and no `*args` or `**kwargs`. A default is evaluated
on every call, so a `[]` default starts empty each time.

```lumen
fn add(item, bag = []):
    bag.push(item)
    return bag

add(1)
print(add(2))                     # [2]
```

## Structs instead of classes

Construct with field names or with positions. There is no inheritance.

```lumen
struct Dog:
    name: str

impl Dog:
    fn speak(self):
        return self.name + " says woof"

print(Dog(name: "Rex").speak())   # Rex says woof
```

## Loops and tuples

There is no `pass`, `with` or dictionary comprehension. Build a map with a
loop. Use `defer` for cleanup. A pair is a two-element list.

```lumen
let squares = {}
for i in 0..4:
    squares[i] = i * i
print(squares)                    # {0: 0, 1: 1, 2: 4, 3: 9}

fn min_max(xs):
    return [min(xs), max(xs)]

let low, high = min_max([3, 1, 2])
print(low, high)                  # 1 3
```

`min` and `max` take one list, not separate arguments. For two numbers use
`math.min(a, b)`.

## Next

[Lumen in 15 minutes](lumen-in-15-minutes.md) ·
[standard library](../syntax/stdlib.md) ·
[limitations](../lumen/limitations.md)
