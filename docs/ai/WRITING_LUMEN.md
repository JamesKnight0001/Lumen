# Writing Lumen programs

Use this guide when generating or reviewing `.lm` source. The example is a complete hosted program. It builds an ordered frequency map, captures that map in a closure, and prints `["red"]`.

```lumen
fn frequencies(values):
    let counts = {}
    for value in values:
        counts[value] = counts.get(value, 0) + 1
    return counts

fn main():
    let counts = frequencies(["red", "blue", "red"])
    let repeated = counts.keys().filter(fn(key) = counts[key] > 1)
    print(repeated)
```

Save it as `frequencies.lm`. With the current `lumen` on your path, run `lumen run frequencies.lm`. For a Windows executable, run `lumen build frequencies.lm -o frequencies.exe` and then `.\frequencies.exe`. [Building from source](../../README.md) · [Running programs](../lumen/running.md)

## Choose the language spelling

| Intent | Lumen |
| --- | --- |
| Introduce and update a local | `let count = 0`, then `count += 1`. An existing `mut count = 0` declaration also permits reassignment. |
| Return one expression | `fn square(n) = n * n` or `let square = fn(n) = n * n`. |
| Write a block | End the header with `:` and indent the statements. A block-bodied function uses `return value`. Falling through returns `nil`. |
| Choose a branch | Use `if`, `elif`, `else`. A condition accepts a boolean or `nil`, which is false. Write `if len(items) > 0:` or `if value != nil:`. |
| Iterate over indices | `for i in 0..len(items):`. The upper bound is exclusive. Iterate directly with `for item in items:` when the index is unnecessary. |
| Transform a list | `[n * n for n in 1..5]` yields `[1, 4, 9, 16]`. A callback can also be passed directly to `.map(fn(n) = n * n)`. |
| Look up an optional key | `counts.get(key, 0)`. Indexing a missing key with `counts[key]` raises an error. |
| Join text and a value | `f"score = {score}"`. The literals for boolean and absent values are `true`, `false`, and `nil`. |

Use a zero-argument `fn main():` for an application entry point. Plain scripts can also execute top-level statements. The list and enum examples in the portability guide show two cases where moving a call to file scope affects native execution. [Layout and entry point](../syntax/basics.md) · [Top-level calls](../lumen/limitations.md#calls-from-top-level-code)

A legacy inline closure written `fn(n): n * n` returns that expression. For new expression bodies, `=` works for both named and anonymous functions. [Bindings](../syntax/variables.md) · [Functions and closures](../syntax/functions.md)

## Behaviors that affect generated code

- Emit UTF-8 source with LF line endings when generating files. The current lexer can treat an empty CRLF line inside an indented block as a dedent and report an unexpected indent on the next statement. [Layout rules](../syntax/basics.md)
- Declare new names with `let`. An assignment to an undeclared name can have different scope in the interpreter and native code. Initialize a result before branching if it will be used after the branch. [Variable scope](../syntax/variables.md)
- Hosted integers have 64 signed bits, and a result that does not fit raises an error. Hash and random number code uses `math.wrapping_add`, `math.wrapping_sub` and `math.wrapping_mul`. With two integers, `7 / 2` produces `3`. Use a float operand when you need a fractional result. [Numbers and operators](../syntax/values.md)
- Maps iterate in insertion order. Overwriting a key keeps its position, and deleting then reinserting it appends it. An integer and an equal whole-valued float address the same key. Use scalar keys when the program must agree across engines. [Maps and key identity](../syntax/maps.md)
- Import a sibling `helpers.lm` with `import .helpers` and call a definition as `helpers.name(...)`. Imported definitions share a program-wide namespace. Give routines distinct names across modules. [Imports](../syntax/imports.md) · [Working multi-file program](../../examples/relimports/main.lm)
- Check builtin and method names in the reference before using a familiar Python, Rust, or Luau API. For example, a Lumen list grows with `items.push(value)`. [Standard library](../syntax/stdlib.md). `lumen doc <module>.<function>` shows the parameters and behaviour of a library function ([library reference](../syntax/library.md)).
- For C layout, put `repr(C) struct Header:` on one physical line and indent fields such as `length: u16` underneath. The packed spelling is `repr(C, packed) struct Header:`. [C layouts and pointers](../syntax/systems-and-memory.md)

## Pick an execution mode

For scripts, collections, and pure application logic, start with `lumen run`. For a Win32 callback or a graphical client that registers one, build a native executable. The Dodge example keeps its simulation independent of the window so the interpreter and compiled server can replay the same input. [Game and replay API](../../examples/dodge/README.md)

For C interop, read the ABI guide before choosing a pointer or integer representation. Freestanding kernels and drivers use a separate compiler path with a smaller set of supported constructs. [C interop](../lumen/ffi.md) · [Freestanding targets](../lumen/drivers-and-kernels.md) · [Checking a program in each hosted engine](VERIFICATION.md)
