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
| `xs.pop()`, `xs.pop(0)` | `xs.pop()`, `xs.pop(0)` |
| `sorted(xs, key=len)` | `sorted(xs, len)` |
| `d.get(k, 0)` | `d.get(k, 0)` |
| `[a + b for a, b in pairs]` | `[a + b for a, b in pairs]` |
| `{k: v for k, v in pairs if v}` | `{k: v for k, v in pairs if v > 0}` (the condition is a `bool`) |
| `{x for x in xs}` | `set.from_list([x for x in xs])` |
| `k in d` | `k in d` |
| `sep.join(xs)` | `sep.join(xs)` |
| `try:` / `except Exception as e:` | `try:` / `catch e:` |
| `raise ValueError("x")` | `raise "x"` |
| `class P:` with `__init__` | `struct P:` and `impl P:` |
| `import json` / `json.loads(s)` | `import json` / `json.parse(s)` |
| `open(p).read()` | `os.read(p)`, `nil` if it cannot be read |
| `open(p, "w").write(s)` | `os.write(p, s)`, `false` if it fails |
| `sys.argv[1:]` | `os.user_args()` |
| `sys.stdin.read()` | `io.stdin_read(n)` until it gives `""` |
| `print(x, file=sys.stderr)` | `io.eprintln(x)` |
| `sys.exit(2)` | `os.exit(2)` |
| `x if c else y` | `x if c else y` |
| `s.splitlines()` | `s.splitlines()` |
| `s.split(sep, 1)`, `s.rsplit(sep, 1)` | `s.split(sep, 1)`, `s.rsplit(sep, 1)` |
| `head, _, tail = s.partition(sep)` | `let head, found, tail = s.partition(sep)` (also `rpartition`) |
| `len(s)`, `list(s)` for characters | `s.char_count()`, `s.chars()` (`len(s)` counts bytes) |
| `chr(8364)`, `ord("€")` | `encoding.from_codepoint(8364)`, `encoding.codepoint("€")` |
| `d.pop(k)`, `d.pop(k, None)` | `d.pop(k)`, `d.pop(k, nil)` |
| `yield x`, `list(gen())`, `next(g, None)` | `yield x`, `gen().collect()`, `g.next()` ([generators](../syntax/generators.md)) |
| `asyncio.run(main())`, `asyncio.gather(a, b)` | `async fn main()`, `async.gather([a, b])` ([async](../syntax/async.md)) |
| `d.setdefault(k, [])`, `d.update(e)` | `d.setdefault(k, [])`, `d.update(e)` |
| `d.copy()`, `d.clear()` | `d.copy()`, `d.clear()` |
| `print(x, end="")` | `io.print(str(x))` |
| `sys.stderr.write(s)` | `io.eprint(s)` |
| `json.dumps(x, indent=2)` | `json.pretty(x, 2)` ([differences](../syntax/stdlib.md#the-json-module-import-json)) |
| `t.strftime(f)`, `datetime.strptime(s, f)` | `datetime.format(t, f)`, `datetime.parse(s, f)` (UTC seconds, English names) |
| `urllib.parse.unquote(s)` | `http.url_decode(s.replace("+", "%2B"))` |

## Input and output

`print` always ends the line: there is no `end=`, `sep=` or `file=`. Build
the whole line first, or write without a line break with `io.print`. `input()` reads one line. To read all of standard input,
collect parts until one is empty:

```lumen
import io

fn read_stdin():
    let parts = []
    while true:
        let part = io.stdin_read(65536)
        if part == "":
            return "".join(parts)
        parts.push(part)

io.eprintln("reading...")
print(len(read_stdin()) >= 0)     # true
```

`lumen run` reads its own flags, such as `--vm` and `--interp`, also behind the
file name. Put `--` before the words that are meant for the program. `lumen run`
reads nothing after it, and `os.user_args()` gets the `--` and what follows:
`lumen run app.lm -- --vm` gives `["--", "--vm"]`.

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

`/` between integers truncates toward zero. `//` rounds down, as in Python.
`%` takes the sign of the left side, where Python takes the right one.

```lumen
print(-7 / 2, -7 // 2, -7 % 2)    # -3 -4 -1
```

A float prints without an exponent: `str(1e16)` is `10000000000000000.0`. Use
`f"{x:e}"` or `f"{x:g}"` for one. `int(text)` takes no `_` between digits.

## Strings are bytes

`len`, indexing and slicing count UTF-8 bytes, so an index can land inside a
character. A `for` loop visits characters under `lumen run`, and single bytes
in a built executable. Code that must do the same in both reads bytes with
`s[i]`. A byte from 128 to 191 continues a character:

```lumen
fn count_chars(s):
    let n = 0
    for i in 0..len(s):
        let b = ord(s[i])
        if b < 128 or b >= 192:
            n += 1
    return n

print(count_chars("café"))        # 4
```

`ord` gives the first byte, not the code point, and `chr` is portable only
below 128. The width of a [format spec](../syntax/strings.md#format-specs)
does count characters.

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
A typed field does not take `nil`, the usual `None` of an `__init__`: write
the type with a `?`.

```lumen
struct Job:
    name: str
    log_file: str?

print(Job("build", nil).log_file)    # nil
```

As in Python, a function reads top-level variables, and an assignment in a
function makes a local variable. There is no `global` keyword: declare a value
that functions change as `static mut`.

```lumen
let greeting = "hi"
static mut calls: int = 0

fn greet(name):
    calls += 1
    return f"{greeting}, {name}"

print(greet("Ann"), calls)     # hi, Ann 1
```

A top-level `const` holds a value that is known when the program is compiled,
such as a number.

```lumen
struct Dog:
    name: str

impl Dog:
    fn speak(self):
        return self.name + " says woof"

print(Dog(name: "Rex").speak())   # Rex says woof
```

## Loops and tuples

`pass`, `a, b = b, a`, `0 < x < 10`, functions inside functions and
[comprehensions](../syntax/maps.md#map-comprehensions) with several `for`
clauses work as in Python. There is no `with`: use `defer` for cleanup. A pair is a two-element list, which a `for` loop and a
comprehension take apart: `[k for k, v in d.items()]`.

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

## Programs ported from Python

[`examples/ports`](../../examples/ports/) holds CPython's `json.tool`, its file
server and a CSV report script next to their Lumen versions.

## Next

[Lumen in 15 minutes](lumen-in-15-minutes.md) ·
[standard library](../syntax/stdlib.md) ·
[library reference](../syntax/library.md) ·
[limitations](../lumen/limitations.md)
