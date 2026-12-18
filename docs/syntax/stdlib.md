# The standard library

Call global builtins directly and methods on their receiver. Use the module
name for library functions.

```lumen
import math
let sides = [3, 4]
print(len(sides), sides.contains(3))     # 2 true
print(math.hypot(sides[0], sides[1]))    # 5.0
```

## Global builtins

| Function | Does | Example -> result |
|----------|------|------------------|
| `print(...)` | print values (space-separated) and a newline | `print(1, "x")` -> `1 x` |
| `len(x)` | byte length of a string, or number of list elements or map entries | `len([1,2,3])` -> `3` |
| `str(v)` | value -> its string form | `str(3.5)` -> `"3.5"` |
| `int(v)` | truncate a float toward zero or parse integer text | `int(3.9)` -> `3` |
| `float(v)` | convert an integer or parse numeric text | `float(2)` -> `2.0` |
| `abs(n)` | absolute value (int or float) | `abs(-7)` -> `7` |
| `min(list)` | smallest numeric element | `min([3,1,4])` -> `1` |
| `max(list)` | largest numeric element | `max([3,1,4])` -> `4` |
| `sum(list)` | sum (int if all ints, else float) | `sum([1,2,3])` -> `6` |
| `range(n)` | list of `0..n` | `range(4)` -> `[0,1,2,3]` |
| `range(lo,hi)` | list of `lo..hi` | `range(2,5)` -> `[2,3,4]` |
| `type(v)` | runtime type name as a string | `type(3.5)` -> `"f64"` |
| `assert(cond)` | require `true`, raising a catchable error for `false`, `nil`, or an invalid condition | `assert(3 > 0)` |
| `ord(c)` | first byte of a string as a code | `ord("A")` -> `65` |
| `chr(n)` | create a string from a code (ASCII range is portable) | `chr(65)` -> `"A"` |
| `is_digit(c)` | test the first byte for an ASCII digit | `is_digit("7")` -> `true` |
| `is_alpha(c)` | test the first byte for an ASCII letter | `is_alpha("x")` -> `true` |
| `is_space(c)` | test the first byte for ASCII whitespace | `is_space(" ")` -> `true` |
| `input(prompt?)` | read a line, strip its newline, and return `nil` at EOF | `input("name? ")` -> `"Ada"` when the user enters Ada |
| `round(x)` | round to the nearest integer | `round(3.6)` -> `4` |
| `sizeof(T)` | compile-time byte size of a scalar, pointer, `[T; N]`, or `repr(C)` struct | `sizeof(i64)` -> `8` |
| `alignof(T)` | compile-time byte alignment of a scalar, pointer, `[T; N]`, or `repr(C)` struct | `alignof(f32)` -> `4` |
| `offsetof(S, f)` | compile-time byte offset of field `f` in `repr(C)` struct `S` | `offsetof(Vec2, y)` -> `8` |
| `drop(x)` | compatibility hint for a managed value | `drop([1, 2])` |

## String methods

| Method | Does | Example -> result |
|--------|------|------------------|
| `s.len()` | length in UTF-8 bytes | `"hi".len()` -> `2` |
| `s.upper()` | uppercase copy | `"hi".upper()` -> `"HI"` |
| `s.lower()` | lowercase copy | `"HI".lower()` -> `"hi"` |
| `s.title()` | title-case each word | `"hi there".title()` -> `"Hi There"` |
| `s.contains(sub)` | substring test | `"hello".contains("ell")` -> `true` |
| `s.find(sub)` | byte index of first match, or `-1` | `"hello".find("ll")` -> `2` |
| `s.replace(old,new)` | replace every occurrence | `"a,b".replace(",",";")` -> `"a;b"` |
| `s.starts_with(p)` | prefix test | `"hello".starts_with("he")` -> `true` |
| `s.ends_with(p)` | suffix test | `"hello".ends_with("lo")` -> `true` |
| `s.lstrip()` | strip leading whitespace | `"  hi".lstrip()` -> `"hi"` |
| `s.rstrip()` | strip trailing whitespace | `"hi  ".rstrip()` -> `"hi"` |
| `s.trim()` | strip both ends | `"  hi  ".trim()` -> `"hi"` |
| `s.split(sep)` | split into a list | `"a,b".split(",")` -> `["a","b"]` |
| `s.repeat(n)` | concatenate `s` n times | `"ab".repeat(3)` -> `"ababab"` |
| `s.join(list)` | join a list of strings with `s` as glue | `",".join(["a","b"])` -> `"a,b"` |
| `s.capitalize()` | first char up, rest down | `"hELLO".capitalize()` -> `"Hello"` |
| `s.swapcase()` | invert the case of each letter | `"Hi".swapcase()` -> `"hI"` |
| `s.count(sub)` | non-overlapping occurrences | `"banana".count("a")` -> `3` |
| `s.rfind(sub)` | byte index of last match, or `-1` | `"hello".rfind("l")` -> `3` |
| `s.ljust(w)` | pad with spaces to width `w` (left-align) | `"hi".ljust(5)` -> `"hi   "` |
| `s.rjust(w)` | pad with spaces to width `w` (right-align) | `"hi".rjust(5)` -> `"   hi"` |
| `s.center(w)` | pad both sides to width `w` | `"hi".center(6)` -> `"  hi  "` |
| `s.zfill(w)` | pad with leading zeros to width `w` | `"42".zfill(5)` -> `"00042"` |

f-strings interpolate any expression: `f"sum is {a + b}"`. For slicing and the
`ord`/`chr` pair, see [strings](strings.md).

## List methods

| Method | Does | Example -> result |
|--------|------|------------------|
| `xs.len()` | number of elements | `[1,2,3].len()` -> `3` |
| `xs.push(v)` | append in place | `xs.push(4)` |
| `xs.pop()` | remove + return the last | `xs.pop()` -> last element |
| `xs.insert(i,v)` | insert at index `i` in place | `xs.insert(0,9)` |
| `xs.contains(v)` | membership test | `[1,2].contains(2)` -> `true` |
| `xs.index(v)` | index of first match, or `-1` | `[10,20,30].index(20)` -> `1` |
| `xs.count(v)` | how many equal `v` | `[1,2,2,3].count(2)` -> `2` |
| `xs.map(f)` | new list of `f(x)` | `[1,2,3].map(fn(x) = x * 2)` -> `[2,4,6]` |
| `xs.filter(p)` | new list keeping items for which `p(x)` succeeds | `[1,2,3,4].filter(fn(x) = x % 2 == 0)` -> `[2,4]` |
| `xs.join(sep)` | join string elements | `["a","b"].join("-")` -> `"a-b"` |
| `xs.sort()` | sort numbers numerically or strings by byte order, in place | `xs.sort()` |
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
| Integer results | `gcd(a,b)`, `lcm(a,b)`, `factorial(n)` (zero for negative `n`) |

Call `math.pi()`, `math.e()`, `math.tau()`, and `math.inf()` with empty
parentheses to obtain their values.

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
| `os.cwd()` | current directory, or `nil` |
| `os.time()` / `os.clock()` / `os.getpid()` | integers (epoch seconds / ms / pid) |
| `os.sep()` / `os.platform()` | `"\\"`-or-`"/"` / `"windows"`,`"linux"`,`"macos"` |
| `os.system(cmd)` | run via the shell, return exit code (int) |
| `os.exec(cmd)` | run via the shell, return captured stdout (string, `nil` on failure) |
| `os.exit(code)` | terminate immediately (never returns) |
| `os.args()` | command-line arguments (program name first) |

`os.args()` describes the running process. Under `lumen run`, its
arguments include the CLI and the script. A native executable receives
its own command line.

## The `rand` module (`import rand`)

The generator uses SplitMix64. Set a seed to repeat a sequence.

```lumen
import rand
rand.seed(42)
print(rand.int(1, 6))   # a dice roll - same every run for this seed
print(rand.float())     # 0.0 <= x < 1.0
```

`rand.seed(n)`, `rand.int(lo, hi)` (inclusive), and `rand.float()` (`[0.0, 1.0)`).
For a time-dependent seed, import `os` and call `rand.seed(os.time())`.

## The `time` module (`import time`)

```lumen
import time
print(time.format(0))   # "1970-01-01 00:00:00"  (UTC, deterministic)
time.sleep(100)         # pause 100 ms
```

`time.now()` (epoch milliseconds, int), `time.format(secs)` (UTC
`"YYYY-MM-DD HH:MM:SS"`), `time.sleep(ms)`.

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

`json.stringify(v)` (lists->arrays, maps->objects, `nil`->`null`, functions/structs
->`null`) and `json.parse(s)` (objects->maps, arrays->lists, or `nil` if invalid).

## The `net` module (`import net`)

The `net` module provides TCP and UDP sockets on Windows through Winsock.
The same API is available on Linux through POSIX sockets.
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

Use `cffi` to construct C buffers, pass out-parameters, call COM methods,
and register callbacks. See [calling foreign code](../lumen/ffi.md).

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
| `cffi.str_ptr(s)` | a Lumen string's `char*`, as an int (to store in a struct field) |
| `cffi.guid(s)` | parse `"xxxxxxxx-xxxx-…"` into a 16-byte cbuf in Windows GUID layout |
| `cffi.vcall(obj, slot, args, ret_kind)` | call COM method `slot` on `obj` through its vtable |
| `cffi.callback(fn)` | turn a Lumen `fn` into a C function pointer (compiled programs only) |
| `cffi.callback_error()` | consume the first Lumen error captured in a native callback; `nil` if none |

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

## Modern built-in modules (`path`, `fs`, `bits`, `bytes`, `crypto`, `regex`, `proc`, `http`)

| Module | Functions |
|---|---|
| `path` | `join(a,b)`, `dirname(p)`, `basename(p)`, `stem(p)`, `ext(p)`, `normalize(p)`, `is_abs(p)`, `with_ext(p, ext)`, `abs(p)` |
| `fs` | `read_text`, `write_text`, `append_text`, `read_bytes`, `write_bytes`, `exists`, `is_file`, `is_dir`, `size`, `mkdir_all`, `remove`, `remove_all`, `copy`, `rename`, `list`, `walk`, `temp_dir` |
| `bits` | `popcount`, `clz32`, `ctz32`, `rotl32`, `rotr32`, `bswap32`, `bit_len`, `get`, `set`, `clear`, `toggle` |
| `bytes` | `from_str`, `to_str`, `to_hex`, `from_hex`, `b64_encode`, `b64_decode`, `b64_decode_bytes`, `pack_u32_le`, `pack_u32_be`, `unpack_u32_le`, `unpack_u32_be` |
| `crypto` | `sha256`, `hmac_sha256`, `fnv1a`, `crc32`, `random_bytes`, `random_hex`, `ct_eq` |
| `regex` | Linear-time Thompson NFA: `is_valid`, `is_match`, `find`, `find_all`, `replace`, `replace_all`, `split` |
| `proc` | `run(cmd, args)`, `shell(cmd)`, `output(cmd, args)`, `which(name)` |
| `http` | `url_encode`, `url_decode`, `get(url)`, `post(url, body, content_type)`, `request(method, url, headers, body)` |

`proc.run` and `proc.shell` return `{"status": int, "stdout": str, "stderr": str, "ok": bool}`. `http.get/post/request` return `{"status": int, "body": str, "headers": map, "ok": bool}` (or `nil` on transport failure).

## The `mem`, `io`, and `cpu` modules (systems & freestanding)

Hosted programs can allocate, resize, and free raw memory through `mem`.
It also provides typed reads and writes, byte copying and comparison,
volatile access, and a memory fence. See [systems programming, raw memory, and pointers](systems-and-memory.md).

Freestanding targets provide x86 port I/O through `io` and processor
instructions through `cpu`. See [bare-metal kernels and Windows drivers](../lumen/drivers-and-kernels.md).

---

## Numeric semantics, in one place

- Integer `/` is integer division: `7 / 2 == 3`. For true division, use floats:
  `7.0 / 2.0 == 3.5`.
- `sum`, `min`, and `max` operate on numeric lists. `sum` stays an integer when every
  element is an integer, otherwise it promotes to float.
- Comparisons and equality cross the int/float line freely (`1 == 1.0` is `true`).
- Strings compare lexicographically by byte, and uppercase sorts before lowercase.
- Integers are [48-bit and wrap on overflow](values.md#integers-are-48-bit).
