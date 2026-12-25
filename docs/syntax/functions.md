# Functions

```lumen
fn add(a, b):
    return a + b

print(add(3, 4))     # 7
```

Declare a named function with `fn` and call it with parentheses. A block
that reaches its end returns `nil`. Functions can call a named function
declared later in the file, including a mutually recursive partner.

## Expression-bodied form

Use `=` for a single expression. Its value is returned automatically.

```lumen
fn square(n) = n * n
fn greet(name) = f"Hello, {name}!"
```

A named function with a `:` body uses `return` to produce a value. For
example, `fn square(n): return n * n` returns the square, and
`fn square(n): n * n` evaluates the multiplication and returns `nil`.

## Direct and indirect calls

```lumen
fn sum6(a, b, c, d, e, f):
    return a + b + c + d + e + f

print(sum6(1, 2, 3, 4, 5, 6))    # 21
```

A direct call to a named function can pass any number of arguments. A
compiled call through a function value takes up to twelve.

A call with the wrong number of arguments is an error on every engine, for a
function, a method and a builtin. The compiler reports it if it knows what is
called. Otherwise the program raises when it reaches the call. It also raises
for a method that the value does not have:

```lumen
fn add_twice(items, x):
    items.push(x)
    items.push(x)

# xs.push(1, 2) does not compile: method 'push' on list expects 1 argument(s), got 2
try:
    add_twice("text", 1)
catch e:
    print(e)          # no method 'push' on str, only on list
let one = fn(a) = a
try:
    one(1, 2)
catch e:
    print(e)          # the function expects 1 argument(s), got 2
```

## Default arguments

A parameter can carry a default with `= expression`. Names in it mean what they
mean where the function is written, not in the caller.

```lumen
fn power(base, exp=2):
    let r = 1
    for _ in 0..exp:
        r = r * base
    return r

fn main():
    print(power(5))      # 25     (exp defaults to 2)
    print(power(2, 10))  # 1024
```

A default is computed for each call that needs it. Every parameter after the
first default also needs a default, up to a `*rest`. As a value,
such as in `[1, 2].map(power)`, a function takes only the arguments without a
default. For a method
with a computed default and an unknown receiver type, supply the argument
explicitly if the native compiler cannot resolve the call.

## Named arguments

An argument can name its parameter: `name=value`. Named arguments come after
the others and in any order. They are evaluated in the order you write them.

```lumen
fn area(width, height=2, unit="cm"):
    return f"{width}x{height} {unit}"

print(area(3, unit="mm"))             # 3x2 mm
print(area(height=5, width=4))        # 4x5 cm
```

This works for functions, structs, enum variants and methods, for the functions
of the built-in modules by the names in the [library reference](library.md),
and for `print(…, sep=, end=, flush=)`, `sorted(…, key=, reverse=)`,
`xs.sort(key=, reverse=)`, `max` and `min(…, key=, default=)` and
`enumerate(…, start=)`. A name that the function does not have, or one given
twice, is an error when the program is compiled. A function value has no
parameter names, so `let f = area` can only be called with arguments in order.

As text, a function is `<fn area>`: `print(area)`, `str(area)`. A function
without a name of its own, inside another one or of a built-in module is `<fn>`.

## Any number of arguments

A parameter `*rest` is a list of the arguments that are left over. Parameters
after it can only be given by name. `*xs` in the call passes the items of a
list.

```lumen
fn total(label, *numbers, unit=""):
    return f"{label}: {sum(numbers)}{unit}"

print(total("none"))                  # none: 0
print(total("some", 1, 2, unit="kg")) # some: 3kg
let weights = [4, 5]
print(total("list", *weights))        # list: 9
```

Such a function cannot be used as a value or exported to C. There is no
`**options`: take a map.

## Functions are values

A bare function name is a value. Pass it to another function, store it in a
list or map, or return it to a caller.

```lumen
fn add(a, b): return a + b
fn mul(a, b): return a * b

fn apply(f, x, y):
    return f(x, y)               # call through a parameter

fn main():
    print(apply(add, 3, 4))      # 7
    let ops = [add, mul]
    print(ops[0](10, 5))         # 15   (a function pulled out of a list)
    let table = {"+": add, "*": mul}
    print(table["*"](8, 2))      # 16   (a dispatch table)
    print(type(add))             # fn
```

Builtin functions and the functions of modules are values too:

```lumen
import math

print(["kiwi", "fig"].map(len))        # [4, 3]
print([4.0, 9.0].map(math.sqrt))       # [2.0, 3.0]
let show = str
print(show(12) + "!")                  # 12!
```

A builtin whose calls differ in their arguments, such as `max` or `range`, needs a function around it: `fn(a, b) = max(a, b)`.

## Variables named after a function

A variable may reuse a function's name. The name means the variable from the line that binds it, so the right side of that line can still call the function:

```lumen
fn total(xs):
    return sum(xs)

fn report(xs):
    let total = total(xs)
    print(total)          # 6
    print(total([10]))    # 10

report([1, 2, 3])
```

A call reaches the function as long as the variable does not hold something callable. Once it holds a function, as in `let total = fn(xs) = 0`, a call uses that one.

Builtin modules work the same way. The name means the module until the variable is bound:

```lumen
fn count(text):
    let json = json.parse(text)
    return json.len()

print(count("[1, 2, 3]"))    # 3
```

## Reusing a builtin's name

A function you define replaces the builtin of the same name in the whole file, whatever arguments you pass:

```lumen
fn max(a, b):
    if b > a:
        return b
    return a

print(max(3, 9))   # 9
```

Other files are not affected; they import your `max` by name if they want it. Inside a function, a parameter or variable of that function also replaces the builtin once it has a value. A top-level variable does so only if it holds a function, so `max` stays callable after `let max = max(scores)`.

## Anonymous functions and closures

Write `fn(params) = expression` for an anonymous function that returns its
expression. The older inline spelling `fn(params): expression` returns the same
value. Use a colon and an indented block for multiple statements. A block
returns `nil` when execution reaches its end. Types are written as in a
function with a name: `fn(x: int) -> str = f"{x}"`. Defaults and `*rest` need
a name.

```lumen
let double = fn(x) = x * 2
print(double(4))                  # 8
```

A closure can read variables from the enclosing scope, including parameters.
When a captured binding is reassigned, closures and the enclosing scope see
the same value. Each call to the enclosing function creates fresh bindings.

```lumen
fn make_counter():
    let count = 0
    return fn():
        count = count + 1
        return count

fn main():
    let c = make_counter()
    print(c())     # 1
    print(c())     # 2
    let d = make_counter()
    print(d())     # 1   (each counter keeps its own independent count)
```

Pass a closure directly to `list.map` or `list.filter`.

```lumen
let evens = [1, 2, 3, 4, 5, 6].filter(fn(v) = v % 2 == 0)   # [2, 4, 6]
let squares = [1, 2, 3, 4].map(fn(v) = v * v)               # [1, 4, 9, 16]
```

### A block inside a call

A function with an indented block can stand in the arguments of a call, in a
list and in a map. The block is indented more than the line with its `fn`. It
ends where the bracket around it closes, at a line that starts with `,`, or at
a line that is indented less than the block.

```lumen
fn route(path, handler, label):
    print(label, path, handler("ann"))

route("/hello", fn(name):
    if name == "":
        return "nobody"
    return "hello " + name
, "GET")                          # GET /hello hello ann

print([3, 4].map(fn(x):
    let y = x * x
    return y + 1))                # [10, 17]
```

The next argument stands on a line of its own, because `return a, b` returns
both values. A block of one expression gives its value, as `fn(x): x + 1` does
on one line. On one line the body can also be one `return`, `raise` or
assignment: `fn(x): total += x`.

### A function inside a function

`fn name(params):` inside a function makes a closure with that name. It can call
itself, and it is known from its own line on. Types of parameters are checked;
the result type is a note for the reader. Default values, `*rest` and named
arguments work as above. Type parameters and `self` need a function outside.

```lumen
fn total(items, tax=1):
    mut sum = 0
    fn add(price: int, extra=tax):
        sum += price + extra
    for item in items:
        add(item)
    add(10, extra=0)
    return sum

print(total([3, 4]))              # 19
```

## Exporting a function from a DLL

`export fn` exposes a typed C entry point when building a library. For a
Windows DLL, use `--kind cdylib`. The library guide covers supported types,
static libraries, and object files. See [Building and calling a Windows DLL](../lumen/dlls.md).

```lumen
export fn add(a: i64, b: i64) -> i64:
    return a + b
```

## Foreign callbacks

Use `cffi.callback(f)` in a compiled program when a native API needs a
function pointer. The callback accepts up to eight integer or pointer
arguments. Runtime errors are captured at the native boundary; use
`cffi.callback_error()` to retrieve and clear the first pending message. See
[FFI](../lumen/ffi.md).
