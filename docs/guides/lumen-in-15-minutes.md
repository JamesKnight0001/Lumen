# Lumen in 15 minutes

Lumen reads like Python and builds native executables. This page is a tour.
Each block is a complete program: save it as `tour.lm` and run
`lumen run tour.lm`. A `# value` comment shows what a line prints.

## Hello

```lumen
fn main():
    print("Hello, Lumen!")        # Hello, Lumen!
```

Lumen calls `main` after the top-level statements. A file can also be plain
top-level statements with no `main`. Indentation forms blocks.

## Values and variables

Declare a name with `let`. Use `const` for a fixed top-level value. Functions
can read a top-level `let`, but an assignment in a function makes a variable of
that function. Use `static mut` for a value that functions change.

```lumen
const LIMIT = 3
let name = "Ada"
let count = 2
count += 1
print(count, count == LIMIT)      # 3 true
print(f"{name} has {count}")      # Ada has 3
print(7 / 2, 7.0 / 2)             # 3 3.5
```

Two integers divide to an integer. `true`, `false` and `nil` are lowercase. A
condition must be a boolean or `nil`, so write `count > 0`, not `count`.

## Functions

```lumen
fn square(n) = n * n

fn greet(name, greeting = "Hi"):
    return f"{greeting}, {name}"

let double = fn(n) = n * 2

print(square(4), double(4))       # 16 8
print(greet("Ada"))               # Hi, Ada
print(greet("Ada", "Hello"))      # Hello, Ada
```

## Lists, maps and loops

```lumen
let nums = [3, 1, 2]
nums.push(4)
nums.sort()
print(nums)                       # [1, 2, 3, 4]
print(len(nums), nums[0])         # 4 1
print(nums[1:3])                  # [2, 3]
print([n * n for n in nums if n % 2 == 0])   # [4, 16]

let ages = {"ada": 36}
ages["bob"] = 41
print(ages.get("cy", 0))          # 0
print(ages.keys())                # ["ada", "bob"]

let total = 0
for i in 0..len(nums):
    total += nums[i]
print(total)                      # 10

for name, age in ages.items():
    print(name, age)
```

`0..n` counts from 0 to `n - 1`. A list index cannot be negative: use
`xs[len(xs) - 1]` for the last element.

## Structs

```lumen
struct Point:
    x: f64
    y: f64

impl Point:
    fn scaled(self, k):
        return Point(x: self.x * k, y: self.y * k)

let p = Point(x: 1.0, y: 2.0)
let q = p.scaled(3.0)
print(q.x, q.y)                   # 3.0 6.0
print(q)                          # Point(x: 3.0, y: 6.0)
```

## Errors

`raise` signals an error, and `try` / `catch` handles it. Built-in faults such
as a missing map key can be caught too.

```lumen
fn parse_age(text):
    let age = int(text)
    if age < 0:
        raise "age cannot be negative"
    return age

fn describe(text):
    try:
        return f"age {parse_age(text)}"
    catch e:
        return f"rejected {text}"

print(describe("36"))             # age 36
print(describe("abc"))            # rejected abc
print(describe("-1"))             # rejected -1
```

## Files and JSON

`os.read` returns `nil` when it cannot read a file. `json.parse` returns `nil`
for invalid text.

```lumen
import json
import os

os.write("notes.json", json.stringify([{"text": "first", "done": false}]))
let notes = json.parse(os.read("notes.json"))
print(notes[0]["text"])           # first
print(json.parse("{broken"))      # nil
os.remove("notes.json")
```

## Build an executable

```powershell
lumen run tour.lm                 # run with the bytecode VM
lumen build tour.lm -o tour.exe   # build a native program (Windows)
.\tour.exe
```

On Linux, name the output `tour` and run `./tour`. See
[running and building](../lumen/running.md).

## Next

- [Build a JSON todo CLI](todo-cli.md), a small program that keeps data between runs.
- [Coming from Python](coming-from-python.md) or [coming from C](coming-from-c.md).
- [Language reference](../README.md#language-reference).
- [Every library function](../syntax/library.md).
