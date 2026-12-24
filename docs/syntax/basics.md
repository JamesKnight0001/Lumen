# The basics: layout, comments, `main`

Save a Lumen program in a UTF-8 file with the extension `.lm`. Run it with
`lumen run filename.lm`.

## Indentation is the structure

A colon introduces an indented block. Keep statements in the same block at
the same indentation. Returning to an earlier indentation ends that block.

```lumen
fn classify(n):
    if n < 0:
        return "negative"
    elif n == 0:
        return "zero"
    else:
        return "positive"

print(classify(-2))        # negative
```

Four spaces per level is the convention. Tabs work too, and a tab stands for
four spaces where a file has both. A line that mixes them so that its depth
depends on the width of a tab is an error.

## Ending a statement

Write one statement per line. Inside parentheses, brackets, or braces, an
expression can continue on the next line. A semicolon (`;`) can separate
simple statements on one line.

```lumen
let x = 10; let y = 20
print(x + y)               # 30
```

Outside brackets a statement goes on in the next line after a `\` at the end of
a line, and when the next line starts with `.name`, `?.name` or `|>`. Blank
lines and comments can stand anywhere, at any indentation.

```lumen
let total = 1 + \
    2
let words = " b a "
    .strip()
    # a comment does not end the chain
    .split(" ")
print(total, words)        # 3 ["b", "a"]
```

Lines may end with LF, CR LF or CR, and the last one needs no end. Characters
that only look like Lumen's, such as `“` from a web page or a no-break space,
are an error that names the character and what to type instead. They are fine
in strings and comments.

## Comments start with `#`

Outside a string, `#` starts a line comment and `#[` starts a block comment.

```lumen
let radius = 5        # in metres
# the next line computes the area
let area = 3.14159 * radius * radius
```

For a multi-line comment, wrap it in `#[ ... ]#`. It spans any number of lines
and also works inline.

```lumen
#[ This is a block comment.
   It can span multiple lines without a `#` on each one. ]#
let x = 1 #[ inline note ]# + 2
```

## `main` is your entry point

Top-level statements run in order, so a one-line program can simply call
`print("hello")`. If a function named `main` exists, Lumen calls it with no
arguments after those statements finish. Any top-level reference to `main`
suppresses the automatic call. For example, `print(main())` calls it once
and prints its return value.

```lumen
fn main():
    print("this runs on its own")
```

A file used as a module contributes its declarations. Its top-level
statements are skipped. Put `main` in the entry file to avoid sharing that
name across modules. See [imports](imports.md).

## A complete first program

```lumen
fn greet(name):
    return f"Hello, {name}!"

fn main():
    print(greet("world"))
```

```
$ lumen run greet.lm
Hello, world!
```

[values](values.md) · [variables](variables.md) ·
[control flow](control-flow.md) · [functions](functions.md) ·
[strings](strings.md) · [lists](lists.md) · [maps](maps.md) ·
[structs](structs.md) · [errors](errors.md) · [imports](imports.md) ·
[the standard library](stdlib.md).
