# Errors: `try` / `catch` / `raise`

Use `raise` to signal an error and `try` / `catch` to handle it.

## `raise`: signal an error

`raise` transfers control to the nearest active handler, which gets the raised
value.

```lumen
try:
    raise "missing name"
catch message:
    print(message)                # missing name
```

## `try` / `catch`: handle it

When a Lumen runtime error occurs inside a `try` block or a function it
calls, execution jumps to the matching `catch` block, skipping the rest
of the `try`. Normal completion skips the handler.

```lumen
fn parse_positive(s):
    let n = int(s)
    if n <= 0:
        raise "must be positive: " + s
    return n

fn main():
    try:
        print(parse_positive("42"))   # 42
        print(parse_positive("-1"))   # raises here
        print("unreached")            # never runs
    catch e:
        print("error: " + e)          # error: must be positive: -1
```

## Raise a struct

Any value can be raised, and `catch e` binds that value: a string stays a
string, and a struct keeps its fields. So a handler can look at what went
wrong instead of reading a text:

```lumen
struct NotFound:
    path: str
    code: int

impl NotFound:
    fn __str__(self):
        return f"{self.path} was not found"

fn load(path):
    raise NotFound(path, 404)

fn main():
    try:
        load("a.txt")
    catch e:
        if type(e) == "NotFound":
            print(e.code)             # 404
            print(f"error: {e}")      # error: a.txt was not found
        else:
            raise e                   # some other error goes on
```

`str(e)` and `f"{e}"` give the text of every error. `"error: " + e` works only
if `e` is a string. An error of Lumen itself, such as `xs[9]` in a short list,
is a string.

## `assert`: state what must hold

`assert(cond, message)` raises `assertion failed: <message>` unless `cond` is
true. The message is made only then, so it can be expensive. Without a message
the error is `assertion failed`.

```lumen
fn withdraw(balance, amount):
    assert(amount <= balance, f"cannot take {amount} from {balance}")
    return balance - amount

fn main():
    print(withdraw(10, 4))       # 6
    try:
        withdraw(10, 40)
    catch e:
        print(e)                 # assertion failed: cannot take 40 from 10
```

## Built-in faults are catchable too

Integer division by zero, out-of-range list access, and missing map keys
raise catchable errors. A handler inside a loop can let the next iteration run.

```lumen
for x in [1, 0, 2]:
    try:
        print(10 / x)
    catch e:
        print("skipped: " + e)        # skipped: division by zero
```

## Nesting and re-raising

`try`/`catch` blocks nest, and a `catch` can `raise` again, pushing it to an
enclosing handler. That's how you wrap and rethrow:

```lumen
try:
    try:
        raise "inner"
    catch e:
        raise "wrapped: " + e     # hand it to the outer handler
catch e:
    print(e)                      # wrapped: inner
```

## What an uncaught error does

An uncaught Lumen runtime error prints a diagnostic to standard error and
exits with status 1:

```lumen,error
fn get(xs, i):
    let y = xs[i]
    return y

fn main():
    print(get([1, 2, 3], 5))      # error: index out of range: 5, but the list has 3 items
```

```text
runtime error[E0006]: index out of range: 5, but the list has 3 items
  --> main.lm:2:5
     2 |     let y = xs[i]
       |     ^
  = help: valid indexes run from 0 to len(xs) - 1; compare the index with len(xs) first
stack trace:
  #0 get
  #1 main
```

`-->` gives the file, line and column of the statement that failed. The trace
lists the active functions, innermost first. [Runtime errors](../lumen/diagnostics.md#runtime-errors)
explains each part and lists the error codes. A native executable prints the
source line and caret only while the source file is there and unchanged. Parse and compile errors happen
before a handler can run. A native memory fault in unsafe or foreign code
can terminate the process outside Lumen's error handling.

## Error messages

A method that gets an argument of a wrong type says what it takes and what it
got, with the same text on every engine:

```lumen
fn part(name, end):
    return name.strip(end)

try:
    part("a-b", 5)
catch e:
    print(e)                  # strip() takes a string, got i64
```

So does a function of the library, with the name of its module. `true` is no
int, and `nil` is no empty string. Only a float in place of an int is accepted
by some functions, such as those of `bits`, which cut it toward zero.

```lumen
import fs

try:
    fs.write_text("notes.txt", nil)
catch e:
    print(e)                  # fs.write_text() takes a string, got nil
```

The message of an uncaught error is the string form of the raised value, with
`__str__` if the struct has one. To include context when propagating an error,
use `raise f"reading settings: {e}"` inside the handler.

## Deferred cleanup: `defer` and `errdefer`

`defer` schedules a statement or indented block to run when the enclosing block
exits — whether by normal completion, `return`, loop `break`/`continue`, or a
raised error. Multiple `defer` statements execute in **LIFO** (last-in, first-out)
order, and a `return <expr>` evaluates `<expr>` before running deferred cleanups.

`errdefer` runs only when the scope unwinds via `raise` or a runtime error,
making rollback logic concise:

```lumen
fn work(buf):
    if buf.len() == 0:
        raise "empty buffer"
    return buf.len()

fn write_safe(buf):
    defer print("cleanup")
    errdefer print("rolled back!")
    return work(buf)

print(write_safe([1, 2]))
try:
    write_safe([])
catch e:
    print(f"caught: {e}")
```

This prints `cleanup` and `2` for the first call. The second call raises,
so it prints `rolled back!`, then `cleanup`, then `caught: empty buffer`.

Inline (`defer close_it()`) and indented block (`defer:\n    step1()\n    step2()`) forms are both supported, including inside `@nogc` functions.
