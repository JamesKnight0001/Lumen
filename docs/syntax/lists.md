# Lists

A list is an ordered, growable sequence. Elements can be any type, and they don't have to match, so mixing numbers and strings in one list is fine.

```lumen
let xs = [3, 1, 4]
print(xs[0])          # 3      (index access)
print(xs.len())       # 3
print([1, "two", 3.0]) # [1, "two", 3.0]
```

## Growing and shrinking (these mutate the list)

```lumen
let xs = [3, 1, 4]
xs.push(1)            # [3, 1, 4, 1]
let last = xs.pop()   # last == 1; xs is back to [3, 1, 4]
xs.insert(0, 99)      # [99, 3, 1, 4]
let first = xs.pop(0) # first == 99; xs is back to [3, 1, 4]
xs.sort()             # ascending order, in place; lists compare item by item
xs.reverse()          # reverse, in place
xs.extend([5, 9])     # append every item of another list
xs.remove(9)          # delete the first item equal to 9
xs.clear()            # remove every item; xs is now []
```

`pop(i)` takes out the item at position `i` and returns it. Positions count
from 0 and there are no negative ones, as in `xs[i]`: the last item is
`xs.pop()`. A position that the list does not have raises
`pop index out of range`. `xs.pop(0)` moves every other item, so a long queue
is faster with [`deque`](library.md#deque).

`remove` takes the value, not its position, and raises
`list.remove: value not in list` when no item matches. `xs.extend(xs)`
doubles the list, because it reads the length before appending.

`a + b` joins two lists into a new one. `a += b` adds the items of `b` to the
list `a` itself, like `a.extend(b)`, so every other name of that list sees them.
`xs * n` is a new list with the items `n` times, and an empty one for a count
below 1. A repeated inner list is the same list each time: write
`[[0] * 3 for _ in 0..2]` for rows that change on their own.

```lumen
let a = [1, 2]
let b = a
print(a + [3], a)     # [1, 2, 3] [1, 2]
a += [4]
print(b)              # [1, 2, 4]
print([0] * 3)        # [0, 0, 0]
```

`==` compares lists by their contents. `<`, `<=`, `>` and `>=` compare them item
by item, as in Python: the first items that are not equal decide, and a list is
smaller than a longer one that starts with it. `sort`, `min` and `max` use the
same order, so a list of pairs sorts by its first items and then by the second.
Items without an order, such as a number and a string, raise
`unsupported operands for <: i64 and str`. Maps have no order.

```lumen
print([1, 2] < [1, 3], [1] < [1, 0])   # true true
let ages = {"tim": 7, "ada": 36, "bo": 7}
let pairs = ages.items()
pairs.sort()
print(pairs)          # [["ada", 36], ["bo", 7], ["tim", 7]]
pairs.sort_by(fn(e) = [e[1], e[0]])
print(pairs)          # [["bo", 7], ["tim", 7], ["ada", 36]]
```

Lists are shared by reference: `let ys = xs` makes `ys` a second name for the
same list. `xs.copy()` returns a new list with the same items (a shallow copy:
nested lists and maps are still shared).

```lumen
let a = [1, 2]
let b = a.copy()
b.push(3)
print(a, b)           # [1, 2] [1, 2, 3]
```

`xs.append(v)` is accepted as another spelling of `xs.push(v)`. The rewrite
happens before types are known, so if any struct or trait in the program
defines its own `append` method, `append` keeps that meaning everywhere and
lists need `push`.

## Asking questions

```lumen
let xs = [10, 20, 30, 20]
print(xs.len())          # 4
print(xs.contains(20))   # true
print(xs.index(20))      # 1     (first match, or -1)
print(xs.count(20))      # 2
print(sum(xs))           # 80
print(min(xs))           # 10
print(max(xs))           # 30
print(["a", "b"].join("-")) # a-b
```

## Transforming with functions

`map` calls a one-argument function on each element. `filter` keeps an
element when its predicate succeeds. Both return a fresh list and visit
a snapshot of the receiver's elements. Callbacks may be named functions or
closures. See [functions](functions.md).

```lumen
fn double(x): return x * 2
fn is_even(x): return x % 2 == 0

print([1, 2, 3].map(double))         # [2, 4, 6]
print([1, 2, 3, 4].filter(is_even))  # [2, 4]

print([1, 2, 3].map(fn(x) = x * x))  # [1, 4, 9]
```

## Slicing

`xs[lo:hi]` includes index `lo` and excludes `hi`. Integer bounds clamp
to the length, negative slice bounds count back from the end, and either
bound can be omitted. A bound of `nil` is an error; leave it out. A slice is written with `:`; `0..n` is a range, so write
`xs[1:]`, not `xs[1..]`. A single index must satisfy `0 <= i < len(xs)`.

```lumen
let xs = [10, 20, 30, 40, 50]
print(xs[1:3])     # [20, 30]
print(xs[-2:])     # [40, 50]   (negative start)
print(xs[2:100])   # [30, 40, 50]  (clamped)
print(xs[:2])      # [10, 20]   (open start)
print(xs[:])       # [10, 20, 30, 40, 50]  (a full copy)
```

`xs[lo:hi:step]` takes every `step`-th item. A negative step walks backwards,
so `lo` is the larger bound then. The bounds mean the same as in Python. A step
of 0 is an error.

```lumen
let xs = [10, 20, 30, 40, 50]
print(xs[::2])     # [10, 30, 50]
print(xs[::-1])    # [50, 40, 30, 20, 10]
print(xs[3:0:-2])  # [40, 20]
```

## List comprehensions

Write `[expression for name in iterable]`. Add `if condition` after the
iterable to keep selected items. A comprehension can visit whatever a `for`
loop can: a range, a list, a string's bytes, a map's keys, or a generator. Its
names are local to the comprehension. The element expression may include a
[ternary](control-flow.md#the-ternary-expression).

With several names, each item is unpacked as in a
[`for` loop](variables.md#destructuring):

```lumen
let pairs = [["ana", 31], ["bo", 25]]
print([name for name, age in pairs if age > 30])   # ["ana"]
print([f"{i}:{x}" for i, x in ["a", "b"].enumerate()])   # ["0:a", "1:b"]
```

```lumen
print([x * x for x in 0..6])              # [0, 1, 4, 9, 16, 25]
print([n for n in 0..10 if n % 2 == 0])   # [0, 2, 4, 6, 8]
print([c for c in "lumen"])               # ["l", "u", "m", "e", "n"]
print([key for key in {"a": 1, "b": 2}])  # ["a", "b"]
print(["even" if n % 2 == 0 else "odd" for n in 0..3])
```

As the only argument of a call, a comprehension needs no brackets of its own.
The list is built before the call:

```lumen
print(sum(n * n for n in 1..4))           # 14
print(any(n > 2 for n in [1, 2, 3]))      # true
```

A comprehension can have several `for` clauses, each with its own `if`. The
first one is the outer loop:

```lumen
print([a * b for a in [1, 2] for b in [3, 4]])            # [3, 4, 6, 8]
print([x for row in [[1, 2], [3]] for x in row if x > 1])   # [2, 3]
```

When joining mixed values, convert the elements explicitly, for example
`[str(x) for x in [1, 2]].join(",")`. Native builds require string
elements for `join`, while the interpreter also converts other values.
See [list methods](stdlib.md#list-methods).
