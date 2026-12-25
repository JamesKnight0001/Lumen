# Strings

Enclose a string in single or double quotes. A string holds bytes, as a rule
UTF-8 text. `len(s)`, `s[i]`, slices and search positions count **bytes**, so
`s[i]` is a string of one byte. A loop over a string gives **characters**.

```lumen
let s = "hello"
print(s.len())        # 5
print(s[0])           # h
print(s[1:4])         # ell
print(len("é"), [c for c in "né"])   # 2 ["n", "é"]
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

A `=` after the expression shows its text too, which helps while debugging.

```lumen
let total = 5
print(f"{total=} {total * 2 = }")   # total=5 total * 2 = 10
```

### Format specs

A `:` after the expression says how to show the value. The form is Python's:
`[[fill]align][sign][#][0][width][, or _][.precision][type]`, each part
optional.

```lumen
let price = 1234.5
print(f"{price:,.2f}")          # 1,234.50     (thousands, two decimals)
print(f"{0.256:.1%}")           # 25.6%
print(f"[{42:6}] [{42:<6}] [{42:^6}] [{42:*>6}]")  # [    42] [42    ] [  42  ] [****42]
print(f"{7:03}")                # 007          (zeros in front)
print(f"{5:+} {-5:+}")          # +5 -5
print(f"{255:x} {255:#X} {5:b} {8:o}")  # ff 0XFF 101 10
print(f"{12345.678:.2e} {1e10:g}")      # 1.23e+04 1e+10
print(f"[{'name':8}] [{'name':.2}]")    # [name    ] [na]
```

`{...}` inside a spec is replaced by its value first, so the width or the
precision can be computed. There is no `!r` or `!s`; write `str(x)`.

```lumen
let width = 8
let digits = 3
print(f"[{3.14159:{width}.{digits}f}]")   # [   3.142]
```

| Part | Meaning |
| --- | --- |
| `<` `>` `^` `=` | left, right, centered, or padding between sign and digits; a character in front of it is the fill |
| `+`, a space, `-` | a `+` or a space in front of numbers that are not negative; `-` is the default |
| `#` | `0x`, `0o` or `0b` in front |
| `0` | fill with zeros behind the sign |
| `,` `_` | thousands; `_` makes groups of four in `x`, `o` and `b` |
| `.n` | digits after the point (100 at most), or the first `n` characters of a text |
| `d` `x` `X` `o` `b` | a whole number in base 10, 16, 8 or 2 |
| `f` `e` `g` `%` | decimals, scientific, the shorter of the two, percent |
| `s` | a text |

Any other type is an error, also at compile time where the spec is written out.
`d`, `x`, `o` and `b` do not cut the fraction of a float: write
`{int(x):d}`, or `{x:.0f}` to round.

Numbers go to the right and everything else to the left. Width and precision
count characters, not bytes. A type for numbers raises an error for a value that
is no number. `x`, `o` and `b` show the 64 bits of a negative number.

## Building and combining

```lumen
print("ab" + "cd")              # abcd          (concatenation)
print("ab" * 3)                 # ababab        (the same as "ab".repeat(3))
print(",".join(["a", "b", "c"])) # a,b,c        (glue a list with this string)
let parts = "a,b,c".split(",")   # ["a", "b", "c"]
print(" two  words ".split())   # ["two", "words"]  (at runs of blanks; also words())
print("a,b,c".split(",", 1))    # ["a", "b,c"]
print("a,b,c".rsplit(",", 1))   # ["a,b", "c"]
print("k=v=w".partition("="))   # ["k", "=", "v=w"]
print("k=v=w".rpartition("="))  # ["k=v", "=", "w"]
print("one\r\ntwo\n".splitlines())  # ["one", "two"]
```

These give what Python gives. `split` cuts from the left and `rsplit` from the
right; `partition` cuts at the first separator and `rpartition` at the last.
`partition` and `rpartition` return a list of
three strings, so `let key, sep, value = line.partition("=")` works. A negative
limit for `split` and `rsplit` means no limit. `splitlines` cuts at `\n`,
`\r\n`, `\r` and Python's other line breaks, and does not keep them. An empty
separator gives the whole string from `split` and `rsplit`, and is an error for
`partition` and `rpartition`.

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
print("abc".isalpha())           # true  (also: isdigit, isalnum, isspace, isupper, islower)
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
joining the pieces gives the character again. With a step, `s[lo:hi:step]`
takes whole characters of that part, so `s[::-1]` is `s` backwards.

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
print(ord("A"), ord("€"))      # 65 8364   (the code point of the first character)
print(chr(66), chr(0x1F600))   # B 😀       (the character of a code point)
print(len(byte(255)))          # 1         (a string of one byte, 0 to 255)
print(is_digit("7"))   # true
print(is_alpha("x"))   # true
print(is_space(" "))   # true
```

`ord` of a string that does not start with a UTF-8 character gives its first
byte, so `ord(s[i])` is the byte at position `i`. `chr` and `byte` raise an error
for a number outside their range.

### Text by characters

`len`, indexing and slicing count bytes. To work with characters, use
a loop, `s.chars()`, a list with one string for each character, or
`s.char_count()`, their number. A byte that belongs to no UTF-8 character is a piece of its own,
so joining the list gives the string back. `encoding.codepoint` and
`encoding.from_codepoint` convert between a character and its code point, for
all of Unicode and on every engine.

```lumen
import encoding

let price = "€5"
print(len(price), price.char_count())   # 4 2
print(price.chars())                    # ["€", "5"]
print(encoding.codepoint(price))        # 8364
print(encoding.from_codepoint(8364))    # €
# Pad to a width in characters.
let name = "Zoë"
print(name + " ".repeat(6 - name.char_count()) + "|")  # Zoë   |
```

A character here is one code point. An accent that is written as a code point of
its own counts as a character, and wide characters count once.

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

## Escapes

| Escape | Meaning |
| --- | --- |
| `\n` `\r` `\t` `\0` | newline, carriage return, tab, a zero byte |
| `\\` `\"` `\'` | the character itself |
| `\u{e9}` | the character of a code point, here `é` |
| `\xe9` | one byte, two hexadecimal digits |

Any other `\` stays in the string, so `"\d+"` works as a pattern. Errors that show
a wrong pattern or number write control characters and broken bytes as these
escapes too.

```lumen
print("\x41", len("\xff"), "\xc3\xa9" == "é", len("\d"))   # A 1 true 2
```

## Embedded NUL bytes

String operations count an embedded NUL as data.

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
