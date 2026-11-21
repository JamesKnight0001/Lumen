# Strings

A string is text in double quotes. Indexing gives back a one-character string;
there's no separate character type.

```lumen
let s = "hello"
print(s.len())        # 5
print(s[0])           # "h"   (a 1-character string)
print(s[1:4])         # "ell" (a slice - see below)
```

## f-strings: interpolation

Prefix with `f`, then drop any expression inside `{...}`:

```lumen
let name = "World"
let a = 3
let b = 4
print(f"Hello, {name}!")        # Hello, World!
print(f"{a} + {b} = {a + b}")   # 3 + 4 = 7
```

An interpolation is ordinary Lumen source, including nested strings. If the
inner string uses the same quote as the outer f-string, escape it:

```lumen
let m = {"v": "x"}
print(f"value: {m[\"v\"]}")     # value: x
```

## Building and combining

```lumen
print("ab" + "cd")              # abcd          (concatenation)
print("ab".repeat(3))           # ababab
print(",".join(["a", "b", "c"])) # a,b,c        (glue a list with this string)
let parts = "a,b,c".split(",")   # ["a", "b", "c"]
```

## Inspecting and transforming

```lumen
print("Hello".upper())              # HELLO
print("Hello".lower())              # hello
print("hi there".title())          # Hi There
print("hello".contains("ell"))     # true
print("hello".find("ll"))          # 2     (byte index, or -1 if absent)
print("hello".starts_with("he"))   # true
print("hello".ends_with("lo"))     # true
print("a,b".replace(",", ";"))     # a;b   (replaces every occurrence)
print("  hi  ".trim())             # "hi"  (also: lstrip / rstrip)
print("hello".capitalize())        # Hello (first char up, rest down)
print("Hi There".swapcase())       # hI tHERE
print("banana".count("a"))         # 3     (non-overlapping)
print("hello".rfind("l"))          # 3     (last index, or -1)
print("hi".ljust(5))               # "hi   "
print("hi".rjust(5))               # "   hi"
print("hi".center(6))              # "  hi  "
print("42".zfill(5))               # 00042
```

## Slicing

`s[lo:hi]` returns the half-open slice: it includes `lo` and excludes `hi`.
Bounds clamp to the length, negative indices count from the end, so a slice
never goes out of range. Either bound can be omitted.

```lumen
let s = "hello"
print(s[0:2])     # "he"
print(s[1:])      # "ello"  (open end → to the end)
print(s[:3])      # "hel"   (open start → from 0)
print(s[-2:])     # "lo"    (negative start)
print(s[:])       # "hello" (a full copy)
```

(Slicing works the same way on [lists](lists.md#slicing).)

## Characters and codes

```lumen
print(ord("A"))        # 65    (first byte as an integer code)
print(chr(66))         # "B"   (code back to a 1-char string)
print(is_digit("7"))   # true
print(is_alpha("x"))   # true
print(is_space(" "))   # true
```

## Ordering

Strings compare lexicographically, byte by byte; uppercase sorts before
lowercase:

```lumen
print("apple" < "banana")   # true
print("Dog" < "dog")        # true
```

## Embedded NUL bytes

`\0` is a real data byte. `len`, indexing, slicing, search, split, replace,
compare, and `print` all see the full byte string:

```lumen
let s = "a\x00b"
print(len(s))        # 3
print(s.find("b"))   # 2
print(s == "a\x00b") # true ("ab" is a different, 2-byte string)
```

FFI and path/text boundaries (C strings) truncate at an embedded NUL by design.

## Reading input

`input(prompt?)` reads one line from standard input, strips the trailing
newline, returns it. At end of file it returns `nil`. Pass a prompt to print it
first:

```lumen
let name = input("What is your name? ")
print(f"Hello, {name}!")
```

Full method list, with examples and results, on
[the standard library page](stdlib.md#string-methods).
