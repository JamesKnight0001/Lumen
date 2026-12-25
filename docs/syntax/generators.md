# Generators

A function with `yield` in its body is a generator. Calling it runs nothing yet:
the call gives a generator value. Each time a loop asks for the next item, the
function runs to its next `yield`, hands over that value and stops there. The
items never have to exist all at once.

```lumen
fn countdown(n):
    while n > 0:
        yield n
        n -= 1

for x in countdown(3):
    print("in", x)

print(countdown(4).collect())             # [4, 3, 2, 1]
print([x * x for x in countdown(3)])      # [9, 4, 1]
print({x: x * x for x in countdown(2)})   # {2: 4, 1: 1}
```

`return` ends a generator early. A generator that reaches the end of its body
is finished too.

## An endless generator

Because it makes one item at a time, a generator does not have to end. The loop
decides when to stop.

```lumen
fn naturals():
    let i = 0
    while true:
        yield i
        i += 1

for n in naturals():
    if n * n > 50:
        print(n)          # 8
        break
```

Never call `collect()` on a generator that does not end: it goes on until the
memory is full.

## One item at a time

| Call | Result |
| --- | --- |
| `g.next()` | The next item, or `nil` when there is none |
| `g.done()` | `true` when no item is left. It runs the function to its next `yield` to find out, and keeps that item for `next` |
| `g.collect()` | A list of all the items that are left |
| `sum(g)`, `min(g)`, `max(g)` | The same as for that list |
| `x in g` | Whether an item that is left equals `x`. It takes the items up to that one |

```lumen
fn letters():
    yield "a"
    yield "b"

let g = letters()
print(g.next())           # a
print(g.done())           # false
print(g.next())           # b
print(g.next())           # nil
print(g.done())           # true
```

A generator can also yield `nil`. Then only `done()` tells the end apart from
an item; a `for` loop always does.

A generator is used up by reading it. To go through the items again, call the
function again.

## Generators that read other generators

A generator can take any iterable and pass on what it wants. Each step still
moves one item through the whole chain, so an endless source is fine.

```lumen
fn naturals():
    let i = 0
    while true:
        yield i
        i += 1

fn only(items, keep):
    for x in items:
        if keep(x):
            yield x

fn take(items, n):
    for x in items:
        if n == 0:
            return
        yield x
        n -= 1

print(take(only(naturals(), fn(n) = n % 7 == 3), 4).collect())   # [3, 10, 17, 24]
print(take(["x", "y", "z"], 2).collect())                        # ["x", "y"]
```

Lumen has no `yield from`. Write the loop: `for x in other: yield x` on two
lines. A method can be a generator as well, and can call itself:

```lumen
struct Tree:
    left: dynamic
    value: int
    right: dynamic

impl Tree:
    fn walk(self):
        if self.left != nil:
            for v in self.left.walk():
                yield v
        yield self.value
        if self.right != nil:
            for v in self.right.walk():
                yield v

let t = Tree(Tree(nil, 1, nil), 2, Tree(nil, 3, nil))
print(t.walk().collect())  # [1, 2, 3]
```

## A generator inside a function

A function inside another one can `yield` too. It shares the variables of the
function around it.

```lumen
fn halves(n):
    let steps = 0
    fn go():
        let left = n
        while left > 1:
            left = left // 2
            steps += 1
            yield left
    let all = go().collect()
    return [all, steps]

print(halves(20))   # [[10, 5, 2, 1], 4]
```

## Errors

An error in a generator is raised where the next item is asked for, so a `try`
around the loop catches it.

```lumen
fn readings():
    yield 20
    raise "sensor lost"

try:
    for r in readings():
        print("reading", r)
catch e:
    print("stopped:", e)
```

This prints `reading 20` and then `stopped: sensor lost`.

## Limits

- `yield` is a statement. It gives a value out and gets none back.
- An `async fn` cannot contain `yield`.
- `len` takes no generator: write `len(g.collect())`.

```lumen,error
async fn numbers():
    yield 1          # error: async fn 'numbers' cannot contain 'yield'
```

See also: [loops](control-flow.md), [list comprehensions](lists.md#list-comprehensions),
[async and await](async.md).
