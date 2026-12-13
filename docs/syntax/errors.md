# Errors: `try` / `catch` / `raise`

Use `raise` to signal an error and `try` / `catch` to handle it.

## `raise`: signal an error

`raise` transfers control to the nearest active handler. Its message is
the string form of the raised value.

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

An uncaught Lumen runtime error prints a diagnostic and exits with status 1.
The interpreter can show the source line and caret. A native executable can
report its line number and a stack trace. Parse and compile errors happen
before a handler can run. A native memory fault in unsafe or foreign code
can terminate the process outside Lumen's error handling.

## Error messages

`catch e` binds `e` to a string. To include context when propagating an
error, use `raise f"reading settings: {e}"` inside the handler.
