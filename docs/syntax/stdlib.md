# The standard library

Call global builtins directly and methods on their receiver. Use the module
name for library functions. This page explains the modules with examples; the
[library reference](library.md) has one row for every function, and
`lumen doc <module>.<function>` prints a row in the terminal.

```lumen
import math
let sides = [3, 4]
print(len(sides), sides.contains(3))     # 2 true
print(math.hypot(sides[0], sides[1]))    # 5.0
```

## Global builtins

| Function | Does | Example -> result |
|----------|------|------------------|
| `print(..., sep=" ", end="\n", flush=false)` | print values with `sep` between them and `end` behind them | `print(1, "x")` -> `1 x` |
| `len(x)` | byte length of a string, or number of list elements or map entries | `len([1,2,3])` -> `3` |
| `str(v)` | value -> its string form | `str(3.5)` -> `"3.5"` |
| `int(v)` | truncate a float toward zero or parse integer text; text must be a whole number, with or without spaces around it, or it raises. `int(float(s))` reads `"3.7"` and `bigint.to_int(bigint.from_hex(s))` reads `"0x1f"` | `int(3.9)` -> `3`, `int(" 7 ")` -> `7`, `int("12abc")` raises |
| `int(text, base)` | text in base 2 to 36, with or without the prefix `0x`, `0o` or `0b`; raises like `int(v)` | `int("ff", 16)` -> `255` |
| `float(v)` | convert an integer or parse numeric text (decimal with optional exponent, `inf`, `nan`); other text raises | `float(2)` -> `2.0`, `float("1e3")` -> `1000.0` |
| `abs(n)` | absolute value (int or float) | `abs(-7)` -> `7` |
| `min(list)`, `min(a, b, ...)` | smallest item, in the order of `sort`; takes `key=` and `default=` as `max` does | `min([3,1,4])` -> `1` |
| `max(list)`, `max(a, b, ...)` | largest item, in the order of `sort`; `key=f` compares what `f(item)` returns, `default=x` is the result for an empty list | `max(3, 4)` -> `4` |
| `sum(list)` | sum (int if all ints, else float) | `sum([1,2,3])` -> `6` |
| `range(n)` | list of `0..n` | `range(4)` -> `[0,1,2,3]` |
| `range(lo,hi)` | list of `lo..hi` | `range(2,5)` -> `[2,3,4]` |
| `type(v)` | runtime type name as a string; for a struct its name | `type(3.5)` -> `"f64"` |
| `assert(cond)`, `assert(cond, message)` | require `true`, raising a catchable error for `false`, `nil`, or an invalid condition; the error is `assertion failed: <message>` | `assert(n > 0, f"{n} is not positive")` |
| `ord(c)` | code point of the first character, or the byte of a part of one such as `s[i]` | `ord("€")` -> `8364` |
| `chr(n)` | the character of a code point | `chr(8364)` -> `"€"` |
| `byte(n)` | a string of one byte, `n` from 0 to 255 | `len(byte(233))` -> `1` |
| `is_digit(c)` | test the first byte for an ASCII digit | `is_digit("7")` -> `true` |
| `is_alpha(c)` | test the first byte for an ASCII letter | `is_alpha("x")` -> `true` |
| `is_space(c)` | test the first byte for ASCII whitespace | `is_space(" ")` -> `true` |
| `input(prompt?)` | read a line, strip its newline, and return `nil` at EOF | `input("name? ")` -> `"Ada"` when the user enters Ada |
| `round(x)` | round to the nearest integer, halves away from zero | `round(3.6)` -> `4` |
| `round(x, digits)` | round to that many decimals, or to tens and hundreds with `-1` and `-2`; a float stays a float | `round(2.567, 2)` -> `2.57` |
| `sorted(items, key=nil, reverse=false)` | a new sorted list, by what `key(item)` returns if given | `sorted(["bb","a"], key=len)` -> `["a","bb"]` |
| `reversed(items)` | a new list, last item first | `reversed([1,2])` -> `[2,1]` |
| `any(items)`, `all(items)` | whether one boolean is true, whether none is false | `any([false,true])` -> `true` |
| `enumerate(xs, start=0)` | `[index, value]` pairs for a list | `enumerate(["a","b"])` -> `[[0,"a"],[1,"b"]]` |
| `zip(a, b)` | pair elements of two lists up to shorter length | `zip([1,2], ["a","b"])` -> `[[1,"a"],[2,"b"]]` |
| `likely(cond)` / `unlikely(cond)` | branch-prediction hints for `@nogc` native LLVM | `if likely(ok): ...` |
| `sizeof(T)` | compile-time byte size of a scalar, pointer, `[T; N]`, or `repr(C)` struct | `sizeof(i64)` -> `8` |
| `alignof(T)` | compile-time byte alignment of a scalar, pointer, `[T; N]`, or `repr(C)` struct | `alignof(f32)` -> `4` |
| `offsetof(S, f)` | compile-time byte offset of field `f` in `repr(C)` struct `S` | `offsetof(Vec2, y)` -> `8` |
| `zeroed()` | zero-initialize a `repr(C)` struct, union, or fixed array | `let z: Vec2 = zeroed()` |
| `asm(template, ...)` | emit inline assembly in `@nogc` or freestanding functions | `asm("pause")` |
| `drop(x)` | compatibility hint / cleanup for a managed value | `drop([1, 2])` |

`sum`, `min` and `max` also take what a `for` loop goes through: a
[generator](generators.md), a struct with `__iter__` or `__next__`, a map (its
keys) or a string. Items without an order, such as a number and a string, raise
`unsupported operands for <: str and i64`.

## String methods

| Method | Does | Example -> result |
|--------|------|------------------|
| `s.len()` | length in UTF-8 bytes | `"hi".len()` -> `2` |
| `s.upper()` | uppercase copy | `"hi".upper()` -> `"HI"` |
| `s.lower()` | lowercase copy | `"HI".lower()` -> `"hi"` |
| `s.title()` | title-case each word | `"hi there".title()` -> `"Hi There"` |
| `s.contains(sub)` | substring test | `"hello".contains("ell")` -> `true` |
| `s.find(sub)`, `s.find(sub, start)` | byte index of the first match at or after `start` (default `0`; negative counts from the end), or `-1` | `"a,b,c".find(",", 2)` -> `3` |
| `s.replace(old,new)` | replace every occurrence | `"a,b".replace(",",";")` -> `"a;b"` |
| `s.starts_with(p)` | prefix test | `"hello".starts_with("he")` -> `true` |
| `s.ends_with(p)` | suffix test | `"hello".ends_with("lo")` -> `true` |
| `s.lstrip()` | strip leading whitespace | `"  hi".lstrip()` -> `"hi"` |
| `s.rstrip()` | strip trailing whitespace | `"hi  ".rstrip()` -> `"hi"` |
| `s.strip(chars)`, `s.lstrip(chars)`, `s.rstrip(chars)` | strip any of these characters instead of whitespace | `"1.500".rstrip("0")` -> `"1.5"` |
| `s.trim()` | strip both ends | `"  hi  ".trim()` -> `"hi"` |
| `s.split(sep)` | split into a list | `"a,b".split(",")` -> `["a","b"]` |
| `s.repeat(n)` | concatenate `s` n times, like `s * n` | `"ab".repeat(3)` -> `"ababab"` |
| `s.join(list)` | join the items as text, with `s` as glue | `",".join(["a","b"])` -> `"a,b"` |
| `s.capitalize()` | first char up, rest down | `"hELLO".capitalize()` -> `"Hello"` |
| `s.swapcase()` | invert the case of each letter | `"Hi".swapcase()` -> `"hI"` |
| `s.isalpha()` / `s.isdigit()` / `s.isalnum()` / `s.isspace()` | every byte is an ASCII letter / digit / either / white space; `false` for `""` | `"a1".isalnum()` -> `true` |
| `s.isupper()` / `s.islower()` | has ASCII letters, and all are upper / lower case | `"A1".isupper()` -> `true` |
| `s.count(sub)` | non-overlapping occurrences | `"banana".count("a")` -> `3` |
| `s.rfind(sub)` | byte index of last match, or `-1` | `"hello".rfind("l")` -> `3` |
| `s.ljust(w)` | pad with spaces to width `w` (left-align) | `"hi".ljust(5)` -> `"hi   "` |
| `s.rjust(w)` | pad with spaces to width `w` (right-align) | `"hi".rjust(5)` -> `"   hi"` |
| `s.center(w)` | pad both sides to width `w` | `"hi".center(6)` -> `"  hi  "` |
| `s.zfill(w)` | pad with leading zeros to width `w` | `"42".zfill(5)` -> `"00042"` |

f-strings interpolate any expression: `f"sum is {a + b}"`. For slicing and the
`ord`, `chr` and `byte` functions, see [strings](strings.md).

## List methods

| Method | Does | Example -> result |
|--------|------|------------------|
| `xs.len()` | number of elements | `[1,2,3].len()` -> `3` |
| `xs.push(v)` | append in place | `xs.push(4)` |
| `xs.pop()` | remove + return the last | `xs.pop()` -> last element |
| `xs.pop(i)` | remove + return the item at `i` | `[5,6,7].pop(0)` -> `5` |
| `xs.insert(i,v)` | insert at index `i` in place | `xs.insert(0,9)` |
| `xs.extend(ys)` | append every item of `ys` in place, like `xs += ys` | `xs.extend([4,5])` |
| `xs.remove(v)` | delete the first item equal to `v`; raises if none | `[1,2,1].remove(1)` -> list is `[2,1]` |
| `xs.clear()` | remove every item in place | `xs.clear()` -> list is `[]` |
| `xs.copy()` | new list with the same items (shallow) | `[1,2].copy()` -> `[1,2]` |
| `xs.contains(v)` | membership test | `[1,2].contains(2)` -> `true` |
| `xs.index(v)` | index of first match, or `-1` | `[10,20,30].index(20)` -> `1` |
| `xs.count(v)` | how many equal `v` | `[1,2,2,3].count(2)` -> `2` |
| `xs.map(f)` | new list of `f(x)` | `[1,2,3].map(fn(x) = x * 2)` -> `[2,4,6]` |
| `xs.filter(p)` | new list keeping items for which `p(x)` succeeds | `[1,2,3,4].filter(fn(x) = x % 2 == 0)` -> `[2,4]` |
| `xs.reduce(init, f)` | fold elements left-to-right from `init` | `[1,2,3].reduce(0, fn(a,b) = a + b)` -> `6` |
| `xs.flat_map(f)` | map and flatten one level of nested lists | `[[1],[2,3]].flat_map(fn(x) = x)` -> `[1,2,3]` |
| `xs.any(p)` / `xs.all(p)` | true if any / every element matches predicate `p` | `[2,4].all(fn(x) = x % 2 == 0)` -> `true` |
| `xs.sort_by(key_fn)`, `xs.sort(key=key_fn, reverse=true)` | sort in place by what `key_fn(item)` returns; items with equal keys keep their order | `xs.sort_by(fn(x) = -x)` |
| `xs.chunk(n)` | split list into chunks of size `n` | `[1,2,3,4].chunk(2)` -> `[[1,2],[3,4]]` |
| `xs.group_by(key_fn)` | group elements into a map keyed by `key_fn(x)` | `xs.group_by(fn(s) = s.len())` |
| `xs.zip(other)` / `xs.enumerate()` | pair elements or attach indices as `[idx, val]` | `["a","b"].enumerate()` |
| `xs.repeat(n)` | repeat list contents `n` times | `[1,2].repeat(2)` -> `[1,2,1,2]` |
| `xs.join(sep)` | join the items as text | `["a","b"].join("-")` -> `"a-b"` |
| `xs.sort()` | sort in place: numbers (NaN last), strings by byte order, lists item by item, structs by `__lt__`; items without a common order are an error and leave the list as it was | `xs.sort()` |
| `xs.reverse()` | reverse in place | `xs.reverse()` |
| `xs[i]` / `xs[lo:hi]` | index / slice | `[10,20][1]` -> `20` |

For slicing details and comprehensions, see [lists](lists.md).

## Map (dictionary) methods

A map literal is `{key: value, ...}`. The empty map is `{}`. Index with
`m[key]`, assign with `m[key] = value`. Keys keep their insertion order.

| Method | Does | Example -> result |
|--------|------|------------------|
| `m[key]` | look up (error if missing) | `{"a":1}["a"]` -> `1` |
| `m[key] = v` | insert or overwrite | `m["b"] = 2` |
| `len(m)` / `m.len()` | number of entries | `len({"a":1})` -> `1` |
| `m.has(key)` | key present? | `{"a":1}.has("a")` -> `true` |
| `m.contains(key)` | alias for `has` | `{"a":1}.contains("a")` -> `true` |
| `m.get(key)` | value, or `nil` if missing | `{"a":1}.get("z")` -> `nil` |
| `m.get(key, default)` | value, or `default` if missing | `{"a":1}.get("z", 0)` -> `0` |
| `m.keys()` | keys, in insertion order | `{"a":1,"b":2}.keys()` -> `["a","b"]` |
| `m.values()` | values, in insertion order | `{"a":1,"b":2}.values()` -> `[1,2]` |
| `m.items()` | `[key, value]` pairs, in insertion order | `{"a":1,"b":2}.items()` -> `[["a",1],["b",2]]` |
| `m.remove(key)` | delete a key and return its value, or `nil` if absent | `{"a":1}.remove("a")` -> `1` |

Iterating `for k in m:` yields the keys. For the full story, see [maps](maps.md).

---

## The `math` module (`import math`)

Trigonometric functions use radians. Most `math` functions return a
float. The predicates `isnan`, `isinf`, and `isfinite` return booleans.
`gcd`, `lcm`, and `factorial` return integers.

```lumen
import math
print(math.sqrt(2.0))       # 1.4142135623730951
print(math.floor(3.7))      # 3.0
print(math.pow(2.0, 10.0))  # 1024.0
```

| Operation | Functions |
| --- | --- |
| Roots, powers, and logarithms | `sqrt`, `cbrt`, `pow`, `exp`, `expm1`, `log`, `log1p`, `log2`, `log10` |
| Trigonometry | `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2(y,x)`, `sinh`, `cosh`, `tanh` |
| Rounding and sign | `floor`, `ceil`, `round`, `trunc`, `sign`, `abs` |
| Other arithmetic | `min(x,y)`, `max(x,y)`, `hypot(x,y)`, `fmod(x,y)`, `copysign(x,y)`, `deg(x)`, `rad(x)` |
| Predicates | `isnan`, `isinf`, `isfinite` |
| Integer results | `gcd(a,b)`, `lcm(a,b)`, `factorial(n)` (zero for negative `n`; an error for a fraction, and above 20, where the result no longer fits in an int) |

`math.pi`, `math.e`, `math.tau`, `math.inf` and `math.nan` are numbers. The parentheses in
`math.pi()` may be left out.

## The `os` module (`import os`)

File reads, directory listings, and environment lookups return the result
or `nil` on failure. Directory listings are sorted. Run the following
file-writing example in an empty directory.

```lumen
import os
os.mkdir("out")
os.write("out/log.txt", "hello\n")        # overwrite → true
os.append("out/log.txt", "world\n")       # → true
print(os.read("out/log.txt").split("\n")) # ["hello", "world", ""]
print(os.listdir("out"))                  # ["log.txt"]  (sorted)
os.remove("out/log.txt")
os.rmdir("out")
```

| Function | Returns |
|----------|---------|
| `os.read(path)` | file text, or `nil` |
| `os.write(path, s)` / `os.append(path, s)` | bool |
| `os.exists(path)` / `os.is_file(path)` / `os.is_dir(path)` | bool |
| `os.remove(path)` / `os.mkdir(path)` / `os.rmdir(path)` | bool |
| `os.rename(a, b)` | bool |
| `os.listdir(path)` | sorted list of names, or `nil` |
| `os.getenv(name)` / `os.setenv(name, v)` | string-or-`nil` / bool |
| `os.user_args()` | the words after the program, the same under `lumen run` and in a built executable |
| `os.args()` | the raw command line; under `lumen run` it also holds the compiler, `run` and the script |
| `os.cwd()` | current directory, or `nil` |
| `os.time()` / `os.clock()` / `os.getpid()` | integers (epoch seconds / ms / pid) |
| `os.sep()` / `os.platform()` | `"\\"`-or-`"/"` / `"windows"`,`"linux"`,`"macos"` |
| `os.system(cmd)` | run via the shell, return exit code (int) |
| `os.exec(cmd)` | run via the shell, return captured stdout (string, `nil` on failure) |
| `os.exit(code)` | terminate immediately (never returns) |

`os.args()` describes the running process. Under `lumen run`, its
arguments include the CLI and the script. A native executable receives
its own command line.

File paths, environment variables, arguments and command lines are UTF-8
text on every platform, including Windows:

```lumen
import os
print(os.setenv("CAFÉ", "crème"), os.getenv("CAFÉ") == "crème")  # true true
print(os.write("menu ✓.txt", "thé\n"))  # true
print(os.exists("menu ✓.txt"), os.remove("menu ✓.txt"))  # true true
```

`os.setenv` returns `false` for a name that is empty or contains `=`.

## The `io` module (`import io`)

| Function | Does |
| --- | --- |
| `io.print(text)` | write a string to standard output, without a newline |
| `io.eprint(x)` / `io.eprintln(x)` | write to standard error, the second with a newline |
| `io.stdin_read(n)` | up to `n` bytes of standard input; `""` at its end |
| `io.flush_stdout()` | send buffered output now |
| `io.open(path, mode)` | a file handle, or `0` if it cannot be opened |
| `io.read_all(f)` / `io.write(f, s)` / `io.close(f)` | work on a handle from `io.open` |

## The `rand` module (`import rand`)

The generator uses SplitMix64. Set a seed to repeat a sequence.

```lumen
import rand
rand.seed(42)
print(rand.int(1, 6))   # 2  (a dice roll, the same every run for this seed)
print(rand.float())     # 0.1599103928769201  (0.0 <= x < 1.0)
```

`rand.seed(n)`, `rand.int(lo, hi)` (inclusive), and `rand.float()` (`[0.0, 1.0)`).
For a time-dependent seed, import `os` and call `rand.seed(os.time())`.

## The `time` module (`import time`)

```lumen
import time
print(time.format(0))   # 1970-01-01 00:00:00  (UTC, deterministic)
time.sleep(100)         # pause 100 ms
```

`time.now()` (epoch milliseconds, int), `time.format(secs)` (UTC
`"YYYY-MM-DD HH:MM:SS"`), `time.sleep(ms)`.

For other forms of a date there is `datetime`. `datetime.format(secs, fmt)`
knows `%Y %m %d %H %M %S %%` and leaves everything else as it is, so names of
days and months come from a list of your own. `datetime.parts(secs)` gives the
UTC fields, with `weekday` 0 for Sunday, and
`datetime.from_parts(year, month, day, hour, minute, second)` the seconds.
`datetime.parse` reads ISO 8601, such as `2023-11-14T22:13:20Z`.

```lumen
import datetime

let t = datetime.parts(1700000000)
print(t["year"], t["month"], t["day"], t["weekday"])   # 2023 11 14 2
print(datetime.format(1700000000, "%d.%m.%Y %H:%M"))    # 14.11.2023 22:13
print(datetime.from_parts(2023, 11, 14, 22, 13, 20))    # 1700000000
```

## The `json` module (`import json`)

`json.stringify` produces compact JSON and visits map entries in insertion
order. Use string keys for JSON objects. Parsing returns a Lumen value or
`nil` on failure.

```lumen
import json
print(json.stringify({"name": "lumen", "tags": ["fast", "small"]}))
# -> {"name":"lumen","tags":["fast","small"]}

let data = json.parse("{\"ok\":true,\"n\":3}")   # nil if invalid
print(data["n"])                                  # 3
```

`json.stringify(v)` (lists->arrays, maps->objects, `nil`->`null`, functions, structs and
values of an enum with payloads->`null`, and so are `inf` and `nan`, which JSON cannot write) and `json.parse(s)` (objects->maps, arrays->lists, or `nil` if invalid).
An integer that does not fit in 64 bits becomes a float. Lists and objects can
be 128 deep.

`json.pretty(v, 2)` lays text out like Python's `json.dumps(v, indent=2)`: the
same line breaks, the same spaces, and `[]` and `{}` for empty ones. It differs
in these ways:

- Characters above ASCII stay as they are, as with `ensure_ascii=False`.
- Floats have no exponent: Python writes `1e-07` and `1e+100`, Lumen writes
  `0.0000001` and all 101 digits.
- `inf` and `nan` become `null`; Python writes `Infinity` and `NaN`.
- An indent of `0` gives the compact form on one line; Python still breaks lines.

`json.parse` also gives `nil` for the text `null`. `json.parse_result(s)` tells
the two apart and says where a text is wrong:

```lumen
import json

for text in ["null", "[1, 2,]"]:
    let got = json.parse_result(text)
    if got["ok"]:
        print("value:", got["value"])    # value: nil
    else:
        print(got["error"])    # line 1, col 7: unexpected byte ']'
```

## The `csv` module (`import csv`)

`csv` reads and writes comma-separated values, or values separated by any
other single character. It is written in Lumen and compiled into the
toolchain, so it behaves the same on every engine. A project file named
`csv.lm`, or a `csv` package dependency, takes its place.

| Function | Result |
| --- | --- |
| `csv.parse(text, delimiter = ",")` | A list of rows. Each row is a list of strings. A `text` that is not a string raises `csv.parse: expected a string, got i64`. |
| `csv.parse_records(text, delimiter = ",")` | One map per row, keyed by the header row. A short row gets `""` for its missing fields, extra fields are dropped, and blank lines are skipped. |
| `csv.stringify(rows, delimiter = ",")` | The text for `rows`, with quotes only where a field needs them. `nil` writes an empty field. |
| `csv.stringify_records(records, fields, delimiter = ",")` | A header line of `fields`, then one line per map. A missing key writes an empty field. |

A field that starts with `"` can hold the delimiter and line breaks. `""`
inside it stands for one quote. Both `\n` and `\r\n` end a row.

```lumen
import csv

let text = "name,city\nana,\"Lyon, FR\"\nbo,Oslo\n"
let rows = csv.parse(text)
print(rows.len())             # 3
print(rows[1][1])             # Lyon, FR
for p in csv.parse_records(text):
    print(p["name"], p["city"])
print(csv.parse("a;b;c", ";")[0][2])  # c
print(csv.stringify([["id", "note"], [1, "say \"hi\""]]))
```

The loop prints `ana Lyon, FR` and `bo Oslo`. The last line prints the
header `id,note` and then `1,"say ""hi"""`.

A quoted field without a closing quote and a delimiter that is not one
character raise an error that names the function. The names match the
`csv` package, so a program that imports it runs the same without it. The
native `encoding.csv_parse` and `encoding.csv_stringify` remain, and
they are faster on inputs with many quoted fields.

## The `toml` module (`import toml`)

Reads and writes [TOML](https://toml.io) configuration files. Tables become
maps and arrays become lists.

```lumen
import toml

let config = toml.parse("""
name = "shop"
ports = [80, 443]

[database]
host = "localhost"
timeout = 2.5

[[worker]]
queue = "mail"

[[worker]]
queue = "images"
""")
print(config["database"]["host"])        # localhost
print(config["worker"].len())            # 2
print(toml.stringify({"port": 80}).trim())  # port = 80
```

`toml.parse(text)` raises an error with the line for a mistake in the file:

```lumen
import toml

try:
    toml.parse("name = shop")
catch e:
    print(e)  # toml.parse: line 1: `shop` is not a value; write text in quotes: "shop"
```

The module reads TOML 1.0, and inline tables over several lines, `\e` and
`\x41` from TOML 1.1. A date or time is checked and stays the text of the file,
which `datetime.parse` takes. `toml.stringify(map)` puts plain values before
tables, writes `nan` and `inf`, and raises an error for `nil`, functions and
structs. Comments are not kept.

`encoding.toml_parse` is an older reader for simple files. It takes unknown words
as text and cannot read a `[[list]]` of more than one table: it raises an error
there, and for a key with no value. Use `toml`.

## The `net` module (`import net`)

The `net` module provides TCP and UDP sockets on Windows through Winsock.
A socket is an integer handle. Socket creation returns `-1` on failure.
`recv` and the `data` field of `recvfrom` return strings suited to text
protocols.

| Function | Does | Returns |
|----------|------|---------|
| `net.listen(host, port)` | Open a TCP listening socket (`host=""` = all interfaces, `port=0` = OS-assigned) | socket, or `-1` |
| `net.accept(sock)` | Accept the next pending TCP connection (blocks) | connection socket, or `-1` |
| `net.connect(host, port)` | Open a TCP connection to `host:port` | socket, or `-1` |
| `net.udp(host, port)` | Open a UDP socket; binds when `host`/`port` given (`port=0` = OS-assigned) | socket, or `-1` |
| `net.send(sock, data)` | Send `data` (string) on a connected socket | bytes sent, or `-1` |
| `net.recv(sock, max)` | Receive up to `max` bytes | text, or `nil` on error/timeout |
| `net.sendto(sock, data, host, port)` | Send a UDP datagram to `host:port` | bytes sent, or `-1` |
| `net.recvfrom(sock, max)` | Receive a UDP datagram | `{data, host, port}`, or `nil` |
| `net.close(sock)` | Close a socket | `nil` |
| `net.shutdown(sock, how)` | Shut down a connection (`0`=recv, `1`=send, `2`=both) | `0`, or `-1` |
| `net.set_timeout(sock, ms)` | Set send+recv timeout in milliseconds (`0` = block forever) | `0`, or `-1` |
| `net.set_blocking(sock, on)` | Set blocking (`1`) or non-blocking (`0`) mode | `0`, or `-1` |
| `net.set_opt(sock, name, val)` | Set a socket option (see below) | `0`, or `-1` |
| `net.poll(sock, ms)` | Wait up to `ms` (`-1` = forever) for readiness; bit `1`=readable, bit `2`=writable | bitmask, or `-1` |
| `net.poll_many(socks, ms)` | Wait up to `ms` (`-1` = forever) until any socket in the list is readable (a pending connection on a listener, data, or a closed peer) | list of ready sockets, empty on timeout |
| `net.resolve(host)` | Resolve a hostname to a dotted IPv4 string | IP string, or `nil` |
| `net.local_port(sock)` | The local port a socket is bound to (useful after `port=0`) | port, or `-1` |
| `net.errno()` | The last socket error code (Winsock `WSAGetLastError`) | int |

`set_opt` names: `"reuseaddr"`, `"keepalive"`, `"broadcast"`, `"sndbuf"`,
`"rcvbuf"` (socket level) and `"nodelay"` (TCP level, disables Nagle). Pass `1`
to enable a flag, or a byte count for buffer sizes.

```lumen
import net

fn main():
    # TCP echo round-trip over loopback
    let srv = net.listen("127.0.0.1", 0)   # OS picks a free port
    let port = net.local_port(srv)
    let cli = net.connect("127.0.0.1", port)
    let conn = net.accept(srv)
    net.send(cli, "ping")
    print(net.recv(conn, 1024))            # ping
    net.close(cli)
    net.close(conn)
    net.close(srv)
    # UDP datagram
    let a = net.udp("127.0.0.1", 0)
    let b = net.udp("", 0)
    net.sendto(b, "hi", "127.0.0.1", net.local_port(a))
    let msg = net.recvfrom(a, 1024)
    print(msg["data"] + " from " + msg["host"])   # hi from 127.0.0.1
    net.close(a)
    net.close(b)
```

For blocking servers, set a recv timeout with `net.set_timeout`, or switch to
non-blocking mode with `net.set_blocking` and drive readiness via `net.poll`.
See the [loopback socket example](../../examples/19_net.lm).

## The `cffi` module (`import cffi`)

Use cffi to construct C buffers, pass out-parameters, call COM methods, register callbacks, and load native libraries. The interpreter/VM callback bridge has passed Linux fixtures; its Windows runtime gate is pending, so it is not yet claimed as cross-platform support. Floating-point callbacks remain available to compiled programs. See [calling foreign code](../lumen/ffi.md). A declaration that does not match the native function can crash the process. Disconnect native registrations before cffi.callback_free.

A `cbuf` is a fixed-size byte buffer. You write typed fields at byte offsets, then
hand it to an `extern` function, which receives its data pointer. Fields are
little-endian, and out-of-range access raises a catchable error instead of
corrupting anything.

| Call | Does |
|------|------|
| `cffi.cbuf(n)` | allocate a zero-filled `n`-byte buffer |
| `cffi.len(b)` / `cffi.addr(b)` | size in bytes / raw data pointer as an int |
| `cffi.set_i8/i16/i32/i64(b, off, v)` | write a signed integer field |
| `cffi.set_ptr(b, off, v)` | write a 64-bit pointer/handle field |
| `cffi.set_f32/f64(b, off, v)` | write a float/double field |
| `cffi.get_i8/i16/i32/i64(b, off)` | read a signed integer field |
| `cffi.get_ptr(b, off)` / `cffi.get_f32/f64(b, off)` | read pointer / float field |
| `cffi.peek_i64/i32/i16(addr)` | read an integer through a raw pointer (e.g. a callback's `lParam`); caller must provide a valid readable address |
| `cffi.poke_i64/i32(addr, v)` | write an int through a raw pointer |
| `cffi.str_ptr(s)` | a Lumen string's `char*` with a NUL at the end, as an int (to store in a struct field); valid while the string is in use |
| `cffi.guid(s)` | parse `"xxxxxxxx-xxxx-…"` into a 16-byte cbuf in Windows GUID layout |
| `cffi.vcall(obj, slot, args, ret_kind)` | call COM method `slot` on `obj` through its vtable |
| cffi.callback(fn[, signature]) | a C function pointer that calls `fn`; accepts up to eight integer, boolean, or pointer arguments and an integer, boolean, pointer, or void result; omitted signature assumes signed 64-bit words |
| cffi.callback_f64(fn) | register a floating-point callback in compiled programs; interpreter and VM registration is rejected |
| cffi.callback_free(ptr) | deactivate an interpreted callback; in-flight calls finish, stale calls return zero, and its thunk address is never reused; 64 registrations per arity and return class per process; disconnect native registrations first |
| cffi.callback_stats(ptr) | read `active`, `in_flight`, `rejected_calls`, and last `rejection_reason` on the registering thread |
| cffi.callback_error() / cffi.callback_error_clear() | consume or clear the first Lumen error or panic captured at an interpreted callback boundary; nil if none. An unconsumed error clears at the next outermost native call. |
| cffi.dlopen(path) / cffi.dlsym(lib, name) | dynamically load a library and resolve an exported function address |
| cffi.dlclose(lib) / cffi.dlerror() | invalidate library and symbol handles immediately; unload waits for active calls and callback pins created when `call_raw` uses the library while interpreted callbacks are active; read the last loader error |
| cffi.call_raw(fn_ptr, args, ret_kind) | invoke a function pointer with a list of up to 16 integer/pointer words; float values and return selectors outside 0–3 are rejected; callback pointers require 0 for word or 3 for void returns |

On `cffi.vcall`: `args` is a cbuf of 8-byte argument words (or `nil`), and
`ret_kind` is `0` for an int/HRESULT/pointer return or `1` for `f64`. The `this`
pointer is passed automatically. `IUnknown` always occupies slots `0`=QueryInterface,
`1`=AddRef, and `2`=Release. Additional methods follow the inherited slots
in the order defined by the interface.

```lumen
import cffi
extern "C" from "kernel32.dll":
    fn GetSystemTime(p: ptr) -> nil       # fills a SYSTEMTIME through the pointer

fn main():
    let st = cffi.cbuf(16)                # SYSTEMTIME is 8 × u16
    GetSystemTime(st)                     # pass the buffer as the struct pointer
    print(cffi.get_i16(st, 0))            # wYear
    print(cffi.get_i16(st, 6))            # wDay
```

Working examples cover [COM](../../examples/com/com_demo.lm),
[callbacks](../../examples/callback/callback_demo.lm), and
[Direct2D](../../examples/DirectX/d2d_demo.lm).

## Modern built-in modules

| Module | Functions |
|---|---|
| `path` | `join`, `dirname`, `basename`, `stem`, `ext`, `normalize`, `is_abs`, `with_ext`, `abs` |
| `fs` | `read_text`, `write_text`, `append_text`, `read_bytes`, `write_bytes`, `embed_text`, `embed_bytes` ([packed files](../lumen/running.md#pack-files-into-the-program)), `exists`, `is_file`, `is_dir`, `size`, `mkdir_all`, `remove`, `remove_all`, `copy`, `rename` (replaces the target), `sync_dir`, `list`, `walk`, `temp_dir`, `glob`, `symlink`, `readlink`, `stat`, `chmod`, `mkstemp`, `flock`, `try_flock`, `funlock` ([file locks](#file-locks)) |
| `bits` | `popcount`, `clz32`, `ctz32`, `rotl32`, `rotr32`, `bswap32`, `bit_len`, `get`, `set`, `clear`, `toggle`, `f64_to_u64`/`u64_to_f64`, `f32_to_u32`/`u32_to_f32`, `f16`/`bf16` conversions |
| `bytes` | `from_str`, `to_str`, `to_hex`, `from_hex`, `b64_encode`, `b64_decode`, `b64_decode_bytes`, `pack_u32_le/be`, `unpack_u32_le/be`, mutable `buf_new`/`buf_from`/`buf_push`/`buf_to_bytes`/`buf_free` |
| `crypto` | `sha256`, `sha512`, `blake3`, `hmac_sha256`, `hkdf_sha256`, `pbkdf2_sha256`, `argon2id`, `aes_gcm_encrypt`/`decrypt`, `chacha20_poly1305_encrypt`/`decrypt`, `x25519_*`, `ed25519_*`, `fnv1a`, `crc32`, `random_bytes`, `random_hex`, `ct_eq`, `zeroize` |
| `regex` | Linear-time Thompson NFA: `is_valid`, `is_match`, `find`, `find_all`, `replace`, `replace_all`, `split`, compiled handles (`compile`, `compile_flags`, `captures`, `*_compiled`, `free`) |
| `proc` | `run`, `shell`, `output`, `which`, streaming `spawn`/`write_stdin`/`close_stdin`/`read_stdout`/`read_stderr`/`try_wait`/`wait`/`kill` |
| `http` | `url_encode`, `url_decode`, `get`, `post`, `request`, `request_ex`, HTTP server (`server_listen`, `server_accept`, `server_next`, `server_respond`, `server_close`) |
| `tensor` | 2D tensors (`zeros`, `ones`, `matmul`, `softmax`, …) and N-D tensors with autograd (`nd_zeros`, `nd_reshape`, `nd_transpose`, `nd_slice`, `nd_matmul`, `nd_set_requires_grad`, `nd_backward`, `nd_grad`) |
| `set` / `deque` / `heap` | Hash set (`new`, `from_list`, `add`, `has`, `union`, `intersect`, `diff`), double-ended queue (`push_front/back`, `pop_front/back`), and binary min-heap in the order of `sort`, so `[distance, node]` pairs work (`push`, `pop`, `peek`). `free` gives back a deque, a heap or a byte buffer; every later use of that handle raises an error |
| `bigint` / `decimal` | Arbitrary-precision integers (`from_int`, `from_hex`, `add`, `mul`, `pow`, …) and fixed-scale decimal arithmetic (`add`, `sub`, `mul`, `div`, `round`, `to_float`) |
| `io` / `encoding` / `compress` | Buffered file/stdin streams (`open`, `read_line`, `write`, `sync`, `flush_stdout`, `signal_trap`), `csv`/`toml`/`yaml`/`xml`/`msgpack`/`b64url`, `deflate`/`inflate`/`gzip`/`zlib`/`tar`/`zip`/`zstd` |
| `datetime` / `log` / `cli` / `uuid` | UTC & monotonic clocks + date formatting/parsing, leveled logging, CLI flag parser, `v4`/`v7` UUIDs |
| `url` / `ws` / `sqlite` | URL parser/builder/query strings, WebSocket client/server (`connect`, `accept`, `send_text`, `recv`), embedded SQLite (`open`, `exec`, `query`, `exec_params`, `query_params`, `error`, `close`) |
| `atomic` / `thread` / `parallel` / `sync` / `simd` / `gpu` / `arena` | Lock-free atomics, OS threads, work pool, mutexes/barriers/channels, AVX2+FMA SIMD kernels, CUDA GPU compute, and bump arenas |

`bigint.*` and `decimal.*` take an int or a number in a string, such as `"-12"`
or, for `decimal`, `"3.50"`. Spaces around the number and `_` between digits are
allowed. Any other text or value is an error. `decimal.to_float` also takes a
float and text with an exponent.

```lumen
import bigint
import decimal

print(bigint.add(5, "1_000"))     # 1005
print(decimal.mul("2.50", 3))     # 7.50
try:
    print(bigint.add("12 apples", 1))
catch e:
    print(e)  # bigint.add: expected an int or a string of digits
```

A request is a map: `conn` (the socket), `method`, `path` (as sent, with the
query, not decoded), `version`, `headers` (names in lower case) and `body`.
`http.server_respond(conn, status, headers, body)` adds `Connection: close` and
`Content-Length` when the headers have none; give `Content-Length` yourself to
answer a `HEAD` request with an empty body. `http.url_decode` reads `+` as a
space, as in a query string; in a path, replace `+` with `%2B` first.

To serve several requests on one connection, respond with a `Connection: keep-alive` header and read the next request with `http.server_next(conn)`, which returns `nil` (and closes the connection) when the client is done. Clients must wait for each response before sending the next request; pipelined requests are not supported.

```lumen,no-run: serves forever on port 8080
import http

fn main():
    let srv = http.server_listen("127.0.0.1", 8080)
    while true:
        let req = http.server_accept(srv)
        while req != nil:
            http.server_respond(req["conn"], 200, {"Connection": "keep-alive"}, f"hello {req['path']}")
            req = http.server_next(req["conn"])
```

One thread can also serve many clients: wait on the listener and every connection with `net.poll_many`, and handle only the sockets it returns. There is no limit on the number of sockets (Windows uses `WSAPoll`, other systems `poll`).

```lumen,no-run: serves forever on port 8080
import net

fn main():
    let srv = net.listen("127.0.0.1", 8080)
    let clients = []
    while true:
        let socks = [srv]
        socks.extend(clients)
        for s in net.poll_many(socks, -1):
            if s == srv:
                clients.push(net.accept(srv))
            else:
                let data = net.recv(s, 65536)
                if data == nil or data == "":
                    net.close(s)
                    clients.remove(s)
                else:
                    net.send(s, data)
```

<a id="file-locks"></a>

`io.open(path, mode)` returns a handle, or `0` if the file cannot be opened.
The mode is `r`, `w` or `a`, with an optional `+` to both read and write. A
`b` or `t` after it changes nothing, because every mode reads and writes bytes.
Any other mode is an error, and so is a call with a handle that is not open.

A file lock keeps programs from working on the same data at once. `fs.flock(file, exclusive)` locks a file from `io.open` and waits until it can. `fs.try_flock` returns `false` instead of waiting. With `true` only one handle can have the lock; with `false` it is shared with others that ask for it that way. `fs.funlock` and closing the file release it, and so does the end of the program. Release a lock before you ask for the other kind. On Linux and macOS a lock only stops programs that ask for it; on Windows it also stops others from reading or writing the file, so lock a separate file.

```lumen
import fs
import io

fn main():
    let name = fs.temp_dir() + "/lumen_lock_example"
    let first = io.open(name, "w")
    let second = io.open(name, "w")
    print(fs.try_flock(first, true), fs.try_flock(second, true))    # true false
    io.close(first)
    print(fs.try_flock(second, true))    # true
    io.close(second)
    fs.remove(name)
```

To replace a file so that a crash or power failure leaves the old or the new content, never half of it, write a new file, wait for the disk with `io.sync`, and rename it. `fs.rename` replaces the target in one step, and `fs.sync_dir` makes the rename itself safe on Linux and macOS. All three return `false` if they fail.

```lumen
import fs
import io

fn save(dir, name, text):
    let target = dir + "/" + name
    let file = io.open(target + ".new", "w")
    if file == 0:
        return false
    let complete = io.write(file, text) == len(text) and io.sync(file)
    io.close(file)
    return complete and fs.rename(target + ".new", target) and fs.sync_dir(dir)

fn main():
    let dir = fs.temp_dir() + "/lumen_save_example"
    fs.mkdir_all(dir)
    print(save(dir, "settings", "first"), save(dir, "settings", "second"))   # true true
    print(fs.read_text(dir + "/settings"))   # second
    fs.remove_all(dir)
```

`examples/database` in the repository keeps its data this way.

A native build buffers `print` output fully when stdout is a pipe or a file, and the interpreter and VM write each line. Call `io.flush_stdout()` after a line that another process waits for, such as the port a server prints.

To serve many clients at once, accept connections with `net.accept` and give each one its own thread. `thread.detach(h)` lets a thread release its resources when it finishes instead of waiting for `thread.join`; do not join a detached handle. A program that calls `thread.spawn` needs the native runtime, so `lumen run` builds it with the LLVM backend into a temporary executable and runs that.

```lumen,no-run: serves forever on port 8080
import http
import net
import thread

fn serve(conn):
    let req = http.server_next(conn)
    while req != nil:
        http.server_respond(conn, 200, {"Connection": "keep-alive"}, f"hello {req['path']}")
        req = http.server_next(conn)
    return 0

fn main():
    let srv = http.server_listen("127.0.0.1", 8080)
    while true:
        # detach: the thread frees its own handle when the client leaves
        thread.detach(thread.spawn(serve, net.accept(srv)))
```

`server_accept` and `server_next` return `nil` and close the connection when a request is not complete and well formed: the client stopped halfway, `Content-Length` is not one plain number, the body exceeds 64 MiB, or a body sent with `Transfer-Encoding: chunked` is damaged or has a `Content-Length` too. After `net.set_timeout(conn, ms)`, the whole request has to arrive within that time plus 1 ms for each 10 bytes of body, so a slow client cannot hold a thread.

To stop cleanly, call `io.signal_trap(number)` for each signal at the start and check `io.signal_poll(number)` in the loop. It returns `true` once for each time the signal arrived. 2 is Ctrl+C, 15 is `kill` on Linux and macOS, and 21 is Ctrl+Break or a closed console on Windows. The [notes service](../../examples/notes/README.md) combines this with `net.poll_many` and a bounded queue of worker threads.

`server_respond` raises an error if a header name or value contains a carriage return or line feed, which would otherwise let the value inject extra headers. Responses carry the standard reason phrase for the status code (for example `403 Forbidden`).

`proc.run` and `proc.shell` return `{"status": int, "stdout": str, "stderr": str, "ok": bool}`. `http.get/post/request` return `{"status": int, "body": str, "headers": map, "ok": bool}` (or `nil` on transport failure).

## Data from outside

Files and network messages can be cut off, damaged or made to do harm. The functions that read a format answer in one of two ways, the same on every engine:

- `json.parse`, `regex.find`, `datetime.parse` and `url.parse(...)["port"]` give `nil` when there is no answer. A `regex` pattern that is not valid raises.
- `encoding.msgpack_decode`, `encoding.xml_parse`, `encoding.toml_parse` and everything that unpacks in `compress` raise an error, which `catch` receives.

```lumen
import bytes
import datetime
import encoding

fn unpack(hex):
    try:
        return encoding.msgpack_decode(bytes.from_hex(hex))
    catch e:
        return e

print(datetime.parse("2026-02-30"))  # nil
print(unpack("93010203"))            # [1, 2, 3]
print(unpack("ddffffffff"))          # encoding.msgpack_decode: truncated
```

`compress.zstd_compress(data, level)` writes a Zstandard frame that stores the
data without making it smaller, so `level` has no effect. Use `gzip` or
`deflate` to make data smaller.

A small file can unpack to one that fills the memory. For data you did not pack yourself, use the functions with a largest size: `inflate_max`, `gunzip_max`, `zlib_decompress_max`, `zstd_decompress_max` and `zip_unpack_max`. They stop as soon as the result would be larger than `max_bytes`. For a zip file the size counts for all its files together.

```lumen
import compress

let packed = compress.gzip("a".repeat(100000))
print(packed.len() < 1000)                       # true
print(compress.gunzip_max(packed, 100000).len())  # 100000
try:
    compress.gunzip_max(packed, 5000)
catch e:
    print(e)  # compress: the data unpacks to more than max_bytes
```

`tar_unpack` and `zip_unpack` give a map from the names in the archive to the contents, as bytes. They read what other programs write: long names in tar files, zip files written as a stream, and a zip behind other data. The name of a folder ends with `/`. A hard link in a tar file has the contents of the file that it names; symbolic links and devices are left out. An archive that is cut off, changed or encrypted is an error, and so is a zip64 archive.

A name in an archive can point outside the folder that you unpack to, for example `../../start.bat`. Check it before you write a file:

```lumen
import compress

fn is_inside(name):
    if name.starts_with("/") or name.contains("\\") or name.contains(":"):
        return false
    return not name.split("/").contains("..")

let archive = compress.zip_pack({"notes/a.txt": "one", "../b.txt": "two"})
let files = compress.zip_unpack(archive)
for name in files.keys():
    print(name, is_inside(name), files[name].len())
# notes/a.txt true 3
# ../b.txt false 3
try:
    compress.zip_unpack(archive[0:50])
catch e:
    print(e)  # compress.zip_unpack: not a zip archive, or cut off
```

MessagePack may be nested 128 deep and XML 256 deep. There is no limit on the size of unpacked data: a small archive can grow to gigabytes, so check where it comes from. Strings hold any bytes, and `regex` matches byte by byte: `.` matches one byte of `é`, not the whole letter.

A `regex` search reads the text at most once, so the time of `find`, `is_match` and `captures` grows with the length of the text, whatever the pattern. `find_all`, `replace_all` and `split` start a new search behind each match: with a pattern such as `a+b|a`, where each search looks ahead to the end, a long text takes much longer. A repeat such as `{1,1000}` goes up to 1,000, and a pattern whose repeats multiply to more than 50,000 steps is not valid. `find`, `is_match` and the others treat a pattern that is not valid as one that matches nothing, so check a pattern from outside with `regex.is_valid` first.

For letters of any language use the general categories of Unicode, alone or in brackets: `\p{L}` letters, `\p{Lu}` capitals, `\p{Ll}` small letters, `\p{M}` marks, `\p{N}` numbers, `\p{Nd}` digits, `\p{P}` punctuation, `\p{S}` symbols, `\p{Z}` spaces. `\P{L}` is everything else. These match whole characters.

```lumen
import regex

print(regex.find_all("[\\p{L}\\d_]+", "Élan, naïve_2 – 中文"))  # ["Élan", "naïve_2", "中文"]
print(regex.is_match("^\\p{Lu}", "Über"))  # true
```

## SQLite with parameters

`sqlite` loads the system SQLite library at run time (`winsqlite3.dll` ships with Windows; `libsqlite3` on Linux and macOS). Pass values through `?` placeholders with `exec_params` and `query_params` instead of building SQL text, so a value can never change the statement. Parameters may be `int`, `float`, `str`, `bool` or `nil`.

```lumen
import sqlite

fn main():
    let db = sqlite.open(":memory:")
    sqlite.exec(db, "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT, score REAL)")
    sqlite.exec_params(db, "INSERT INTO users(name, score) VALUES (?, ?)", ["ann", 9.5])
    for row in sqlite.query_params(db, "SELECT name, score FROM users WHERE score > ?", [5]):
        print(row["name"], row["score"])        # ann 9.5
    if not sqlite.exec(db, "SELEC 1"):
        print(sqlite.error(db))                 # near "SELEC": syntax error
    sqlite.close(db)
```

`exec` and `exec_params` return `false` on failure; `sqlite.error(db)` gives the last error message. `query` and `query_params` raise a catchable error and return a list of maps, one per row.

## The `mem`, `io`, and `cpu` modules (systems & freestanding)

Hosted programs can allocate, resize, and free raw memory through `mem` (`alloc`, `virtual_alloc`, `mmap_ro`, `mmap_rw`, volatile reads/writes, memory fences). See [systems programming, raw memory, and pointers](systems-and-memory.md).

Freestanding targets provide x86 port I/O through `io` (`in8..32`, `out8..32`) and processor instructions through `cpu`. See [bare-metal kernels and Windows drivers](../lumen/drivers-and-kernels.md).

---

## Numeric semantics, in one place

- Integer `/` is integer division: `7 / 2 == 3`. For true division, use floats:
  `7.0 / 2.0 == 3.5`.
- `sum`, `min`, and `max` operate on numeric lists. `sum` stays an integer when every
  element is an integer, otherwise it promotes to float.
- Comparisons and equality cross the int/float line freely (`1 == 1.0` is `true`).
- Strings compare lexicographically by byte, and uppercase sorts before lowercase.
- Integers carry a full signed 64-bit value (`i64`), keeping inline 48-bit values allocation-free in the NaN-boxed fast path and promoting larger values transparently. See [numeric values](values.md).
