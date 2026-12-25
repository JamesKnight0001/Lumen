# Control flow

## `if` / `elif` / `else`

```lumen
let score = 84
if score >= 90:
    print("A")
elif score >= 80:
    print("B")            # prints B for 84
else:
    print("C")
```

`elif` and `else` are optional, and `else if` is the same as `elif`. A block that
does nothing is `pass`. Conditions accept a boolean or `nil`, which
selects the false branch. To test a number or a collection, write the
comparison explicitly, such as `count != 0` or `len(names) > 0`.

A block can also stand on the line of its `:`. This holds for every block:
`if`, `elif`, `else`, `for`, `while`, `match` cases, `try`, `catch`, `finally`,
`defer` and functions.

```lumen
let left = 3
while left > 0: left -= 1
if left == 0: print("done")      # prints done
else: print("not done")
```

Such a line holds simple statements, separated by `;`. An `if` or a loop needs
a line of its own, and so does an `else` that follows.

## `while`

```lumen
let i = 0
while i < 5:
    print(i)
    i += 1
```

## `for`

`for` walks anything iterable: a range, a list, a string, or a map.

```lumen
# a half-open range: lo..hi includes lo, excludes hi
for i in 0..10:
    print(i)              # 0 through 9

# a list
for name in ["ana", "bo", "cy"]:
    print(name)

# a string yields one byte per iteration (here, ASCII letters)
for ch in "hi":
    print(ch)             # "h", then "i"

# a map yields its keys
for key in {"a": 1, "b": 2}:
    print(key)            # "a", then "b"
```

`range(n)` starts at zero. Both `range(lo, hi)` and `lo..hi` count up from
`lo` to just before `hi`. They produce an empty sequence when `hi <= lo`.
A direct range in a `for` header uses a counter. When stored as a value,
a range produces a list of up to 16,777,216 elements.

A `for` loop over a list goes by index, as in Python: it also visits elements
that its body adds, and removing one moves the next into its place. A map must
keep its size during a loop over it. Adding or removing a key raises an error
at the next step, while changing the value of a key is fine. Loop over a copy
to add or remove meanwhile: `xs.copy()`, or `m.keys()` for a map.

```lumen
let ages = {"ada": 36, "tim": 7, "zoe": 9}
for name in ages.keys():
    if ages[name] < 18:
        ages.remove(name)
print(ages)                   # {"ada": 36}
```

## `match` / `case`

`match` evaluates its subject once and tries cases from top to bottom. The
first matching case whose guard succeeds runs.

```lumen
let status = 503
match status:
    case 200:
        print("ok")
    case 301, 302, 307:        # or-pattern: any of these
        print("redirect")
    case code if code >= 500:  # guard: a bool condition
        print("server error")
    case _:                    # wildcard: the default
        print("other")
```

Patterns:

- **literal** (`case 200:`) matches when the value equals it.
- **or-pattern** (`case 1 | 2 | 3:` or `case 1, 2, 3:`) matches any of the
  listed values. `|` does not compute a bitwise or here.
- **constant** (`case MAX_SIZE:`) matches when the value equals the constant. A
  name is a constant here if it is a `const` of the file or is written in
  capitals.
- **binding** (`case code:`) with any other name always matches and binds the
  value to that name.
- **enum variant** (`case Shape.Box(w, h):`) matches that variant and binds its
  payload. A value in place of a name, as in `case Shape.Box(0, _):`, must equal
  that part of the payload; `1 | 2` allows several. [Enums](structs.md)
- **list** (`case ["go", place]:`) matches a list of that length. Values and
  constants must be equal, other names get the item, and one `*name` gets a
  list of what is left. A pattern can stand inside another one.
- **wildcard** (`case _:`) always matches and binds nothing.
- **guard** (`case _ if x > 0:`) adds a bool condition that must also hold.

An unguarded binding or wildcard matches every value and must come last.
A guarded binding such as `case code if code >= 500:` makes `code` available
inside the guard. A false guard continues with the next case.

```lumen
fn run(command):
    match command.split():
        case ["go", place]: return f"to {place}"
        case ["say", first, *more]: return f"{first} and {len(more)} more"
        case []: return "nothing"
        case _: return "what?"

print(run("go home"), run("say a b c"), run(""))   # to home a and 2 more nothing
```

```lumen
const PLUS = 43
const MINUS = 45

fn sign(c):
    match c:
        case PLUS: return 1
        case MINUS: return -1
        case other: return f"no sign: {other}"

print(sign(45), sign(9))      # -1 no sign: 9
```

```lumen
let x = 6
match x:
    case 0:
        print("zero")
    case _ if x % 2 == 0:
        print("even")
    case _:
        print("odd")
```

## `break` and `continue`

Both work in `while` and `for`. Use `break` to leave the innermost loop and
`continue` to begin its next iteration.

```lumen
for n in 0..100:
    if n % 2 == 1:
        continue          # skip odd numbers
    if n > 10:
        break             # stop once we pass 10
    print(n)              # 0 2 4 6 8 10
```

## The ternary expression

`value if cond else other` evaluates only the chosen branch.

```lumen
let n = 5
let label = "even" if n % 2 == 0 else "odd"
print(label)          # odd
```

Nested ternaries group from the right.

```lumen
let score = 84
let grade = "A" if score >= 90 else "B" if score >= 80 else "C"
print(grade)          # B
```

For building lists conditionally, use
[list comprehensions](lists.md#list-comprehensions). For bailing out on errors,
see [errors](errors.md). A function can hand items to a loop one at a time: see
[generators](generators.md).
