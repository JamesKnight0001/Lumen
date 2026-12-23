# Strings

Enclose a string in single or double quotes. Length, indexing, and search
offsets count UTF-8 bytes. At an ASCII position, indexing returns the
letter as a one-byte string.

```lumen
let s = "hello"
print(s.len())        # 5
print(s[0])           # h
print(s[1:4])         # ell
```

## f-strings: interpolation

Prefix a string with `f` to substitute expressions in `{...}`. Write
`{{` or `}}` for a literal brace.

```lumen
let name = "World"
let a = 3
let b = 4
print(f"Hello, {name}!")        # Hello, World!
print(f"{a} + {b} = {a + b}")   # 3 + 4 = 7
```

An interpolation can contain string literals. Using different quote
characters for the inner string and the f-string keeps the expression readable.

```lumen
let m = {"v": "x"}
print(f"value: {m['v']}")       # value: x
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
print("a,b,c".find(",", 2))        # 3     (search from byte 2)
print("hello".starts_with("he"))   # true
print("hello".ends_with("lo"))     # true  (startswith / endswith also work)
print("a,b".replace(",", ";"))     # a;b   (replaces every occurrence)
print("  hi  ".trim())             # hi  (also: lstrip / rstrip; strip() = trim())
print("hello".capitalize())        # Hello  (first char up, rest down)
print("Hi There".swapcase())       # hI tHERE
print("banana".count("a"))         # 3     (non-overlapping)
print("hello".rfind("l"))          # 3     (last index, or -1)
print("hi".ljust(5) + "|")         # hi   |
print("|" + "hi".rjust(5))         # |   hi
print("|" + "hi".center(6) + "|")  # |  hi  |
print("42".zfill(5))               # 00042
```

## Slicing

`s[lo:hi]` includes byte `lo` and excludes byte `hi`. Either bound can
be omitted. Bounds clamp to the string length, and negative slice bounds
count from the end. A single index, `s[i]`, requires `0 <= i < len(s)`.
A string can hold any bytes. Slice UTF-8 text at character boundaries to get
readable text: a slice through a multibyte character keeps its bytes, and
joining the pieces gives the character again.

```lumen
let s = "hello"
print(s[0:2])     # he
print(s[1:])      # ello
print(s[:3])      # hel
print(s[-2:])     # lo
print(s[:])       # hello
```

(Slicing works the same way on [lists](lists.md#slicing).)

## Characters and codes

```lumen
print(ord("A"))        # 65    (first byte as an integer code)
print(chr(66))         # B   (code back to a 1-char string)
print(is_digit("7"))   # true
print(is_alpha("x"))   # true
print(is_space(" "))   # true
```

For portable byte values, read `ord(s[i])` at a valid index. The
interpreter treats codes 128 through 255 passed to `chr` as Unicode
characters, while native builds emit one byte. A loop over a string gives whole characters
under `lumen run` and single bytes in a native build, so use `s[i]` when the
text may not be ASCII.

## Ordering

Strings compare lexicographically by byte. Within ASCII, uppercase
letters sort before lowercase letters.

```lumen
print("apple" < "banana")   # true
print("Dog" < "dog")        # true
```

## Raw strings (`r"..."`)

Prefix a string literal with `r` (or `R`) to disable backslash escaping. Every character between quotes is kept verbatim, which is handy for Windows paths and regular expressions:

```lumen
let win_path = r"C:\Users\dev\notes.txt"
let pattern = r"^\d{2,4}\.\w+$"
```

## Embedded NUL bytes

Use `\0` for a NUL byte. Other escapes include `\n`, `\r`, `\t`, `\\`,
`\"`, and `\'`. The lexer preserves an unrecognized escape such as `\x00`
as literal text. String operations count an embedded NUL as data.

```lumen
let s = "a\0b"
print(len(s))        # 3
print(s.find("b"))   # 2
print(s == "ab")     # false
```

When passing a NUL-terminated string to C, the receiving function sees
only the bytes before the first NUL.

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
