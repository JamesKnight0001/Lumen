# Library reference

Every function of every module, by module. `import` a module before you use it. [The standard library](stdlib.md) explains the modules with longer examples, and lists the global functions and the methods of strings, lists and maps.

A name that the module does not have is an error before the program runs. For the
name of another language the error says what to write: `json.loads` is
`json.parse`, `fs.mkdir` is `fs.mkdir_all`, and `import random` is `import rand`.

`lumen doc json.pretty` prints one row of this page in the terminal, and `lumen doc json` a whole module.

In these tables, *bytes* means a list of numbers from 0 to 255 as a result. As an argument it can also be a string. `path` is always text. "Raises" means an error that `catch` receives.

## json

Text is read and written up to 512 lists and maps inside each other. Deeper text is not valid, and a deeper value raises, also one that contains itself.

| Function | What it does | Example |
| --- | --- | --- |
| `json.parse(text)` | The value in a JSON text: objects become maps, arrays lists. An integer above 9223372036854775807 becomes a float. `nil` if the text is not valid, and for `null`. | `json.parse("[1, 2.5]")` -> `[1, 2.5]` |
| `json.parse_result(text)` | A map: `ok`, `value` if it is valid, and `error` with the reason if it is not. | `json.parse_result("[1,")["ok"]` -> `false` |
| `json.stringify(value)` | The shortest JSON text for a value, with map entries in their order. | `json.stringify({"b": 1, "a": nil})` -> `{"b":1,"a":null}` |
| `json.pretty(value, indent)` | JSON text with line breaks and `indent` spaces for each level, at most 16. | `json.pretty([1], 2).split("\n")` -> `["[", "  1", "]"]` |

## regex

A search reads the text once, whatever the pattern. A pattern that is not valid raises an error that says what is wrong with it; check one from outside with `is_valid`. Compiled patterns are numbers that stay valid until `regex.free`.

| Function | What it does | Example |
| --- | --- | --- |
| `regex.is_valid(pattern)` | Whether the pattern can be used. | `regex.is_valid("a(b")` -> `false` |
| `regex.is_match(pattern, text)` | Whether the pattern matches anywhere in the text. | `regex.is_match("^[a-z]+$", "abc")` -> `true` |
| `regex.find(pattern, text)` | The first match, or `nil`. | `regex.find("[0-9]+", "a12b3")` -> `12` |
| `regex.find_all(pattern, text)` | A list of all matches that do not overlap. | `regex.find_all("[0-9]+", "a12b3")` -> `["12", "3"]` |
| `regex.captures(pattern, text)` | The first match and its groups as a list, or `nil`. | `regex.captures("(\\w+)@(\\w+)", "to me@home")` -> `["me@home", "me", "home"]` |
| `regex.replace(pattern, text, with)` | The text with the first match replaced. | `regex.replace("[0-9]", "a1b2", "_")` -> `a_b2` |
| `regex.replace_all(pattern, text, with)` | The text with every match replaced. | `regex.replace_all("[0-9]", "a1b2", "_")` -> `a_b_` |
| `regex.split(pattern, text)` | The parts of the text between the matches. | `regex.split(",\\s*", "a, b,c")` -> `["a", "b", "c"]` |
| `regex.compile(pattern)` | A compiled pattern, to use many times. Raises if the pattern is not valid. | `regex.match_compiled(regex.compile("b+"), "abbc")` -> `true` |
| `regex.compile_flags(pattern, flags)` | The same with flags: `i` ignores case, `m` lets `^` and `$` match at each line, `s` lets `.` match a line break. | `regex.find_compiled(regex.compile_flags("B+", "i"), "abbc")` -> `bb` |
| `regex.match_compiled(compiled, text)` | Like `is_match`. | `regex.match_compiled(regex.compile("x"), "abc")` -> `false` |
| `regex.find_compiled(compiled, text)` | Like `find`. | `regex.find_compiled(regex.compile("x"), "abc")` -> `nil` |
| `regex.captures_compiled(compiled, text)` | Like `captures`. | `regex.captures_compiled(regex.compile("(a)(b)"), "ab")` -> `["ab", "a", "b"]` |
| `regex.replace_compiled(compiled, text, with)` | Like `replace_all`. | `regex.replace_compiled(regex.compile("a"), "banana", "o")` -> `bonono` |
| `regex.free(compiled)` | Releases a compiled pattern. | |

## encoding

| Function | What it does | Example |
| --- | --- | --- |
| `encoding.codepoint(text)` | The code point of the first character. Raises if the text is empty or does not start with a UTF-8 character. | `encoding.codepoint("€")` -> `8364` |
| `encoding.from_codepoint(code)` | The character with that code point, as UTF-8 text. Raises for a number that is no code point. | `encoding.from_codepoint(233)` -> `é` |
| `encoding.b64url_encode(bytes)` | Base64 text for URLs and file names, without `=` at the end. | `encoding.b64url_encode("hi?>")` -> `aGk_Pg` |
| `encoding.b64url_decode(text)` | The bytes in such a text. Raises if it is not valid. | `encoding.b64url_decode("aGk")` -> `[104, 105]` |
| `encoding.csv_parse(text)` | Rows of CSV as lists of text. The [`csv`](#csv) module has more options. | `encoding.csv_parse("a,b\n1,2")` -> `[["a", "b"], ["1", "2"]]` |
| `encoding.csv_stringify(rows)` | CSV text of a list of rows. | `encoding.csv_stringify([["a", "b,c"]]).trim()` -> `a,"b,c"` |
| `encoding.toml_parse(text)` | A map from TOML text. Raises if it is not valid. The [`toml`](#toml) module can also write TOML. | `encoding.toml_parse("a = 1")` -> `{"a": 1}` |
| `encoding.yaml_parse(text)` | The value in simple YAML: nested maps, lists, numbers, text, `true`, `false` and `null`. Anchors, tags and text over several lines are not supported. | `encoding.yaml_parse("a: 1\nb:\n  - x\n  - y")` -> `{"a": 1, "b": ["x", "y"]}` |
| `encoding.xml_parse(text)` | The root element as a map with `tag`, `attrs`, `children` and `text`. Raises if it is not valid. | `encoding.xml_parse("<a b='1'>hi</a>")["attrs"]` -> `{"b": "1"}` |
| `encoding.msgpack_encode(value)` | MessagePack bytes of a value. | `encoding.msgpack_encode([1, "a"])` -> `[146, 1, 161, 97]` |
| `encoding.msgpack_decode(bytes)` | The value in MessagePack bytes. Raises if they are cut off or damaged. | `encoding.msgpack_decode([146, 1, 161, 97])` -> `[1, "a"]` |

## compress

Every function takes bytes and returns bytes. The ones that unpack raise if the data is damaged. A small file can unpack to one that fills the memory, so use a function with `max_bytes` for data from outside: it raises as soon as the result would be larger.

| Function | What it does | Example |
| --- | --- | --- |
| `compress.gzip(bytes)` | Data in the gzip format. | `compress.gzip("a".repeat(1000)).len() < 100` -> `true` |
| `compress.gunzip(bytes)` | The data in a gzip file. | `bytes.to_str(compress.gunzip(compress.gzip("hi")))` -> `hi` |
| `compress.gunzip_max(bytes, max_bytes)` | The same with a largest size. | `compress.gunzip_max(compress.gzip("hi"), 10)` -> `[104, 105]` |
| `compress.deflate(bytes)` | Raw deflate data, without a header. | `compress.inflate(compress.deflate("hi"))` -> `[104, 105]` |
| `compress.inflate(bytes)` | The data in raw deflate data. | `compress.inflate(compress.deflate([1, 2]))` -> `[1, 2]` |
| `compress.inflate_max(bytes, max_bytes)` | The same with a largest size. | `compress.inflate_max(compress.deflate([1, 2]), 2)` -> `[1, 2]` |
| `compress.zlib_compress(bytes)` | Data in the zlib format, as PNG and HTTP `deflate` use it. | `compress.zlib_compress("hi")[0]` -> `120` |
| `compress.zlib_decompress(bytes)` | The data in zlib data. | `compress.zlib_decompress(compress.zlib_compress([7]))` -> `[7]` |
| `compress.zlib_decompress_max(bytes, max_bytes)` | The same with a largest size. | `compress.zlib_decompress_max(compress.zlib_compress([7]), 1)` -> `[7]` |
| `compress.zstd_compress(bytes, level)` | Data in the Zstandard format. It stores the bytes without making them smaller, at any `level`. | `compress.zstd_decompress(compress.zstd_compress([7, 7], 3))` -> `[7, 7]` |
| `compress.zstd_decompress(bytes)` | The data in Zstandard data. | `compress.zstd_decompress(compress.zstd_compress("a", 1))` -> `[97]` |
| `compress.zstd_decompress_max(bytes, max_bytes)` | The same with a largest size. | `compress.zstd_decompress_max(compress.zstd_compress("a", 1), 9)` -> `[97]` |
| `compress.zstd_available()` | Always `true`: Zstandard is built in. | `compress.zstd_available()` -> `true` |
| `compress.tar_pack(files)` | A tar archive of a map from file names to contents. | `compress.tar_pack({"a.txt": "hi"}).len() % 512` -> `0` |
| `compress.tar_unpack(bytes)` | A map from the names in a tar archive to the contents as bytes. Raises for data that is damaged or not a tar archive. | `compress.tar_unpack(compress.tar_pack({"a.txt": "hi"}))` -> `{"a.txt": [104, 105]}` |
| `compress.zip_pack(files)` | A zip archive of a map from file names to contents. | `compress.zip_pack({"a.txt": "hi"})[0]` -> `80` |
| `compress.zip_unpack(bytes)` | A map from the names in a zip archive to the contents as bytes. Raises for data that is damaged or not a zip archive. | `compress.zip_unpack(compress.zip_pack({"a.txt": "hi"}))` -> `{"a.txt": [104, 105]}` |
| `compress.zip_unpack_max(bytes, max_bytes)` | The same with a largest size for all files together. | `compress.zip_unpack_max(compress.zip_pack({"a": "hi"}), 2)` -> `{"a": [104, 105]}` |

## crypto

Digests are text in hexadecimal. Keys, messages and other results are bytes. The two ciphers check that nothing was changed: `aad` is data that is protected but not encrypted, `""` if there is none. Never use a nonce twice with one key.

| Function | What it does | Example |
| --- | --- | --- |
| `crypto.sha256(bytes)` | The SHA-256 digest. | `crypto.sha256("abc")[:16]` -> `ba7816bf8f01cfea` |
| `crypto.sha1(bytes)` | The SHA-1 digest, for protocols that ask for it such as WebSocket. It is not safe for signatures or passwords. | `crypto.sha1("abc")[:16]` -> `a9993e364706816a` |
| `crypto.sha512(bytes)` | The SHA-512 digest. | `crypto.sha512("abc")[:16]` -> `ddaf35a193617aba` |
| `crypto.blake3(bytes)` | The BLAKE3 digest, with 32 bytes. | `crypto.blake3("abc")[:16]` -> `6437b3ac38465133` |
| `crypto.hmac_sha256(key, message)` | A code that proves who wrote the message and that it did not change. | `crypto.hmac_sha256("key", "message")[:16]` -> `6e9ef29b75fffc5b` |
| `crypto.hkdf_sha256(key, salt, info, length)` | `length` bytes of new key material from a key. `length` is at most 8160. | `crypto.hkdf_sha256("key", "salt", "", 4).len()` -> `4` |
| `crypto.pbkdf2_sha256(password, salt, rounds, length)` | A key from a password. Prefer `argon2id`. `length` is at most 1048576, and `rounds` times the number of 32-byte blocks in `length` at most 20000000. | `bytes.to_hex(crypto.pbkdf2_sha256("password", "salt", 1, 8))` -> `120fb6cffcf8b32c` |
| `crypto.argon2id(password, salt, memory_kib, rounds, length)` | A key from a password that is slow and needs memory, against guessing. Use it to store passwords. `memory_kib` is at most 2097152 (2 GiB), and `memory_kib` times `rounds` at most 8388608. | `crypto.argon2id("password", "saltsalt", 64, 1, 16).len()` -> `16` |
| `crypto.aes_gcm_encrypt(key, nonce, message, aad)` | The message encrypted with AES-GCM, and 16 bytes that prove it. The key has 16, 24 or 32 bytes, the nonce 12; other lengths raise. | `crypto.aes_gcm_encrypt("k".repeat(32), "n".repeat(12), "hi", "").len()` -> `18` |
| `crypto.aes_gcm_decrypt(key, nonce, encrypted, aad)` | The message, or `nil` if anything was changed, the key is wrong or `encrypted` is too short. | `crypto.aes_gcm_decrypt("k".repeat(32), "n".repeat(12), crypto.aes_gcm_encrypt("k".repeat(32), "n".repeat(12), "hi", ""), "")` -> `[104, 105]` |
| `crypto.chacha20_poly1305_encrypt(key, nonce, message, aad)` | The same with ChaCha20-Poly1305. The key has 32 bytes, the nonce 12; other lengths raise. | `crypto.chacha20_poly1305_encrypt("k".repeat(32), "n".repeat(12), "hi", "").len()` -> `18` |
| `crypto.chacha20_poly1305_decrypt(key, nonce, encrypted, aad)` | The message, or `nil` if it cannot be checked, as for `aes_gcm_decrypt`. | `crypto.chacha20_poly1305_decrypt("k".repeat(32), "n".repeat(12), "wrong".repeat(5), "")` -> `nil` |
| `crypto.x25519_keypair()` | A map with a new `public` and `secret` key, to agree on a shared key. | `crypto.x25519_keypair()["public"].len()` -> `32` |
| `crypto.x25519_shared(secret, public)` | The key that both sides get from their own secret and the other's public key. | `crypto.x25519_shared("s".repeat(32), "p".repeat(32)).len()` -> `32` |
| `crypto.ed25519_keypair()` | A map with a new `public` and `secret` key for signatures. | `crypto.ed25519_keypair()["secret"].len()` -> `64` |
| `crypto.ed25519_sign(secret, message)` | A signature of 64 bytes. | `crypto.ed25519_sign(crypto.ed25519_keypair()["secret"], "hi").len()` -> `64` |
| `crypto.ed25519_verify(public, message, signature)` | Whether the signature belongs to the message and the key. | `crypto.ed25519_verify("p".repeat(32), "hi", "s".repeat(64))` -> `false` |
| `crypto.random_bytes(count)` | Random bytes from the operating system, fit for keys. `count` is at most 16777216. | `crypto.random_bytes(12).len()` -> `12` |
| `crypto.random_hex(count)` | `count` such bytes as hexadecimal text. | `crypto.random_hex(8).len()` -> `16` |
| `crypto.ct_eq(a, b)` | Whether two secrets are equal, in a time that does not tell where they differ. | `crypto.ct_eq("abc", "abd")` -> `false` |
| `crypto.crc32(bytes)` | The CRC-32 check sum. Not for security. | `crypto.crc32("123456789")` -> `3421780262` |
| `crypto.fnv1a(bytes)` | The 32-bit FNV-1a hash. Not for security. | `crypto.fnv1a("a")` -> `3826002220` |
| `crypto.zeroize(bytes)` | Overwrites a list or a `cffi.cbuf` with zeros. | |

## datetime

A time is the number of seconds since 1970-01-01 00:00:00 UTC. All functions use UTC.

| Function | What it does | Example |
| --- | --- | --- |
| `datetime.now_utc()` | The time now, in seconds. | `datetime.now_utc() > 1700000000` -> `true` |
| `datetime.now_ms()` | The time now, in milliseconds. | `datetime.now_ms() > 1700000000000` -> `true` |
| `datetime.monotonic_ns()` | Nanoseconds from a clock that never goes back, to measure how long something takes. | `datetime.monotonic_ns() >= 0` -> `true` |
| `datetime.format(time, format)` | A time as text. `%Y %m %d %H %M %S` stand for its parts, `%a %A` for the weekday, `%b %B` for the month name, `%j` for the day of the year, `%I %p` for the 12-hour clock and `%z %Z` for UTC. Names are English. `"iso"` gives the ISO 8601 form. | `datetime.format(0, "%d.%m.%Y %H:%M")` -> `01.01.1970 00:00` |
| `datetime.parse(text, format)` | The time in a text, or `nil`. Without `format` the text is `2026-02-28`, `2026-02-28 12:30:00` or `2026-02-28T12:30:00+01:00`. With it the text has to fit the codes of `datetime.format`; a missing part counts as in 1970-01-01 00:00 UTC. | `datetime.parse("Tue, 15 Nov 1994 08:12:31 GMT", "%a, %d %b %Y %H:%M:%S %Z")` -> `784887151` |
| `datetime.parts(time)` | A map with `year`, `month`, `day`, `hour`, `minute`, `second` and `weekday`, where Sunday is 0. | `datetime.parts(0)["weekday"]` -> `4` |
| `datetime.from_parts(year, month, day, hour, minute, second)` | The time of a date. Raises if the seconds do not fit in an int. | `datetime.from_parts(1970, 1, 2, 0, 0, 1)` -> `86401` |
| `datetime.tz_offset()` | Seconds to add to UTC for the local standard time. | `datetime.tz_offset() % 60` -> `0` |

## time

| Function | What it does | Example |
| --- | --- | --- |
| `time.now()` | Milliseconds since 1970-01-01 UTC. | `time.now() > 1700000000000` -> `true` |
| `time.format(seconds)` | A time as `YYYY-MM-DD HH:MM:SS` in UTC. | `time.format(0)` -> `1970-01-01 00:00:00` |
| `time.sleep(ms)` | Waits for that many milliseconds. | |

## rand

These numbers are for games and simulations. Use `crypto.random_bytes` for keys and passwords.

| Function | What it does | Example |
| --- | --- | --- |
| `rand.seed(n)` | Starts the sequence that belongs to `n`, the same on every run. | |
| `rand.int(low, high)` | A whole number from `low` to `high`, both included. | `rand.int(3, 3)` -> `3` |
| `rand.float()` | A number from 0.0 up to, but not including, 1.0. | `rand.float() < 1.0` -> `true` |

## uuid

| Function | What it does | Example |
| --- | --- | --- |
| `uuid.v4()` | A random UUID. | `uuid.v4().len()` -> `36` |
| `uuid.v7()` | A UUID that starts with the time, so that later ones sort behind earlier ones. | `uuid.is_valid(uuid.v7())` -> `true` |
| `uuid.is_valid(text)` | Whether the text has the form of a UUID. | `uuid.is_valid("123")` -> `false` |

## log

Messages go to the error output, as `[INFO] text`.

| Function | What it does | Example |
| --- | --- | --- |
| `log.set_level(level)` | Drops messages below a level: 0 debug, 1 info (at the start), 2 warnings, 3 errors. | |
| `log.debug(text)` | A message for the author of the program. | |
| `log.info(text)` | A normal message. | |
| `log.warn(text)` | Something that needs attention. | |
| `log.error(text)` | Something that failed. | |

## cli

| Function | What it does | Example |
| --- | --- | --- |
| `cli.parse(args, spec)` | Splits command-line words, such as `os.user_args()`, into a map with `flags`, `options` and `positionals`. `spec` is a map: `flags` lists the names without a value, `defaults` maps option names to values. `--` ends the options. A word that is not a string counts as its text. | `cli.parse(["-v", "--out", "x", "in"], {"flags": ["v"]})` -> `{"flags": {"v": true}, "options": {"out": "x"}, "positionals": ["in"]}` |
| `cli.args()` | The raw command line, the same as `os.args()`. | |

## math

Arguments are ints or floats. Every result is a float, also for whole numbers, except `gcd`, `lcm` and `factorial`. Angles are in radians. A result that no number can express is `NaN` or `inf`, not an error. A value that is not a number raises. The last digit of a result can differ between Windows and Linux.

| Function | What it does | Example |
| --- | --- | --- |
| `math.pi()` | The number pi. | `math.pi()` -> `3.141592653589793` |
| `math.e()` | The number e. | `math.e()` -> `2.718281828459045` |
| `math.tau()` | Two times pi. | `math.tau()` -> `6.283185307179586` |
| `math.inf()` | Positive infinity. | `-math.inf()` -> `-inf` |
| `math.nan()` | The value that is not a number. It equals nothing, not even itself. | `math.isnan(math.nan())` -> `true` |
| `math.abs(x)` | The value without its sign. | `math.abs(-3)` -> `3.0` |
| `math.sign(x)` | `1.0`, `-1.0`, or `0.0` for zero and `NaN`. | `math.sign(-4)` -> `-1.0` |
| `math.copysign(x, y)` | `x` with the sign of `y`. | `math.copysign(3, -0.0)` -> `-3.0` |
| `math.floor(x)` | The largest whole number that is not more than `x`. | `math.floor(-2.5)` -> `-3.0` |
| `math.ceil(x)` | The smallest whole number that is not less than `x`. | `math.ceil(2.1)` -> `3.0` |
| `math.round(x)` | The nearest whole number. A half goes away from zero. | `math.round(-2.5)` -> `-3.0` |
| `math.trunc(x)` | `x` without its fraction. | `math.trunc(-2.7)` -> `-2.0` |
| `math.min(a, b)` | The smaller of two numbers. | `math.min(3, 2)` -> `2.0` |
| `math.max(a, b)` | The larger of two numbers. | `math.max(3, 2)` -> `3.0` |
| `math.fmod(x, y)` | The remainder of `x / y`, with the sign of `x`. | `math.fmod(-7, 3)` -> `-1.0` |
| `math.sqrt(x)` | The square root. `NaN` for a negative number. | `math.sqrt(16)` -> `4.0` |
| `math.cbrt(x)` | The cube root. | `math.cbrt(27)` -> `3.0` |
| `math.pow(x, y)` | `x` to the power `y`. | `math.pow(2, 10)` -> `1024.0` |
| `math.hypot(x, y)` | `sqrt(x*x + y*y)`, without overflow in between. | `math.hypot(3, 4)` -> `5.0` |
| `math.exp(x)` | e to the power `x`. | `math.exp(0)` -> `1.0` |
| `math.expm1(x)` | `exp(x) - 1`, accurate for small `x`. | `math.expm1(0)` -> `0.0` |
| `math.log(x)` | The natural logarithm. `-inf` for zero, `NaN` for a negative number. | `math.log(math.e())` -> `1.0` |
| `math.log1p(x)` | `log(1 + x)`, accurate for small `x`. | `math.log1p(0)` -> `0.0` |
| `math.log2(x)` | The logarithm to base 2. | `math.log2(8)` -> `3.0` |
| `math.log10(x)` | The logarithm to base 10. | `math.log10(1000)` -> `3.0` |
| `math.sin(x)` | The sine. | `math.sin(0)` -> `0.0` |
| `math.cos(x)` | The cosine. | `math.cos(0)` -> `1.0` |
| `math.tan(x)` | The tangent. | `math.tan(0)` -> `0.0` |
| `math.asin(x)` | The angle whose sine is `x`, for `x` from -1 to 1. | `math.asin(1)` -> `1.5707963267948966` |
| `math.acos(x)` | The angle whose cosine is `x`, for `x` from -1 to 1. | `math.acos(1)` -> `0.0` |
| `math.atan(x)` | The angle whose tangent is `x`. | `math.atan(1)` -> `0.7853981633974483` |
| `math.atan2(y, x)` | The angle of the point `(x, y)`, from -pi to pi. | `math.atan2(1, 1)` -> `0.7853981633974483` |
| `math.sinh(x)` | The hyperbolic sine. | `math.sinh(0)` -> `0.0` |
| `math.cosh(x)` | The hyperbolic cosine. | `math.cosh(0)` -> `1.0` |
| `math.tanh(x)` | The hyperbolic tangent. | `math.tanh(0)` -> `0.0` |
| `math.deg(x)` | Radians as degrees. | `math.deg(math.pi())` -> `180.0` |
| `math.rad(x)` | Degrees as radians. | `math.rad(180)` -> `3.141592653589793` |
| `math.isnan(x)` | Whether `x` is `NaN`. | `math.isnan(math.sqrt(-1))` -> `true` |
| `math.isinf(x)` | Whether `x` is positive or negative infinity. | `math.isinf(math.inf())` -> `true` |
| `math.isfinite(x)` | Whether `x` is neither infinite nor `NaN`. | `math.isfinite(1)` -> `true` |
| `math.erf(x)` | The error function. | `math.erf(0)` -> `0.0` |
| `math.erfc(x)` | `1 - erf(x)`. | `math.erfc(0)` -> `1.0` |
| `math.tgamma(x)` | The gamma function. | |
| `math.lgamma(x)` | The natural logarithm of the absolute value of the gamma function. | |
| `math.gcd(a, b)` | The greatest common divisor, never negative. Fractions are cut off first. | `math.gcd(-12, 18)` -> `6` |
| `math.lcm(a, b)` | The least common multiple, never negative; 0 if either is 0. Fractions are cut off first. A result that does not fit in an int raises an error. | `math.lcm(4, 6)` -> `12` |
| `math.wrapping_add(a, b)` | `a + b` of two ints, wrapped around to 64 bits instead of an overflow error. | `math.wrapping_add(9223372036854775807, 1)` -> `-9223372036854775808` |
| `math.wrapping_sub(a, b)` | `a - b`, wrapped around to 64 bits. | `math.wrapping_sub(2, 3)` -> `-1` |
| `math.wrapping_mul(a, b)` | `a * b`, wrapped around to 64 bits. | `math.wrapping_mul(9223372036854775807, 2)` -> `-2` |
| `math.factorial(n)` | `n!` as an int, for `n` from 0 to 20. `0` for a negative number. Raises above 20, because the result does not fit in an int. | `math.factorial(5)` -> `120` |
| `math.complex(re, im)` | A complex number, which is the list `[re, im]`. | `math.complex(1, 2)` -> `[1.0, 2.0]` |
| `math.c_add(a, b)` | The sum of two complex numbers. Raises if one is not a list of two numbers. | `math.c_add([1, 2], [3, 4])` -> `[4.0, 6.0]` |
| `math.c_sub(a, b)` | The difference `a - b`. | `math.c_sub([1, 2], [3, 4])` -> `[-2.0, -2.0]` |
| `math.c_mul(a, b)` | The product. | `math.c_mul([1, 2], [3, 4])` -> `[-5.0, 10.0]` |
| `math.c_div(a, b)` | The quotient `a / b`. Both parts are `NaN` or infinite if `b` is zero. | `math.c_div([2, 4], [2, 0])` -> `[1.0, 2.0]` |
| `math.c_abs(a)` | The distance of the complex number from zero. | `math.c_abs([3, 4])` -> `5.0` |
| `math.mean(list)` | The average of a list of numbers. `0.0` for an empty list. | `math.mean([1, 2, 6])` -> `3.0` |
| `math.median(list)` | The middle value, or the average of the two middle ones. `0.0` for an empty list. | `math.median([3, 1, 2, 10])` -> `2.5` |
| `math.variance(list)` | The population variance: the sum of squared differences from the mean, divided by the number of values. `0.0` for an empty list. | `math.variance([1, 2, 3, 4])` -> `1.25` |
| `math.stdev(list)` | The population standard deviation, the square root of `variance`. | `math.stdev([2, 4, 4, 4, 5, 5, 7, 9])` -> `2.0` |

## os

The process and simple file work. The functions that change something answer `false` when the system refuses, and the ones that read something answer `nil`. For more about files see [fs](#fs).

| Function | What it does | Example |
| --- | --- | --- |
| `os.read(path)` | The content of a file as a string, or `nil` if it cannot be read. | |
| `os.write(path, data)` | Creates or replaces a file with a string. Returns whether it worked. | |
| `os.append(path, data)` | Adds to the end of a file, and creates it if needed. Returns whether it worked. | |
| `os.exists(path)` | Whether something exists at the path. | |
| `os.is_file(path)` | Whether the path is a file. | |
| `os.is_dir(path)` | Whether the path is a directory. | |
| `os.remove(path)` | Deletes a file. Returns whether it worked. | |
| `os.rmdir(path)` | Deletes an empty directory. Returns whether it worked. | |
| `os.rename(from, to)` | Renames or moves a file or directory. Returns whether it worked. | |
| `os.mkdir(path)` | Creates one directory; its parent must exist. Returns `false` if it could not, also when it already exists. | |
| `os.listdir(path)` | The names in a directory, sorted, without `.` and `..`. `nil` if the directory cannot be read. | |
| `os.cwd()` | The current directory, or `nil`. | |
| `os.chdir(path)` | Changes the current directory. Returns whether it worked. | |
| `os.homedir()` | The home directory of the user, or `""` if the system names none. | |
| `os.getenv(name)` | The value of an environment variable, or `nil`. | `os.getenv("LUMEN_NO_SUCH_VARIABLE")` -> `nil` |
| `os.setenv(name, value)` | Sets an environment variable for this process and the programs it starts. `false` for an empty name, or a name with `=`. | |
| `os.environ()` | All environment variables as a map. | |
| `os.time()` | The time in whole seconds since 1970-01-01 UTC. | |
| `os.clock()` | Milliseconds since the first call of `os.clock` in this run. It never goes back, so use it to measure durations. | |
| `os.getpid()` | The id of the process. | |
| `os.platform()` | `"windows"`, `"macos"` or `"linux"`. | |
| `os.sep()` | The path separator of the system: `\` on Windows, `/` elsewhere. | |
| `os.system(command)` | Runs a command with the shell of the system (`cmd` or `sh`), with the terminal of the program. Returns the exit code. | |
| `os.exec(command)` | Runs a command with the shell and returns what it wrote to standard output as a string, or `nil` if it could not start. The text is unchanged, so on Windows its lines usually end with `\r\n`. Never put text from outside into the command; see [proc](#proc). | |
| `os.exit(code)` | Ends the program with this exit code. A value that is not an int counts as 0. | |
| `os.user_args()` | The words given to the program after its own name, as a list of strings. | |
| `os.args()` | The whole command line of the running process. Under `lumen run` that is the command line of `lumen`, so use `user_args` for the arguments of a program. | |

## path

Text work on paths; nothing here reads the disk except `abs`, which asks for the current directory. `\` counts like `/`, and results use `/`.

| Function | What it does | Example |
| --- | --- | --- |
| `path.join(a, b)` | Two or more parts as one normalized path. If `b` is absolute, the result is `b`.  More parts may follow: `path.join(a, b, c)`. | `path.join("src/", "../lib/a.lm")` -> `lib/a.lm` |
| `path.dirname(path)` | The part before the last separator, or `""`. | `path.dirname("a/b/c.txt")` -> `a/b` |
| `path.basename(path)` | The last part of the path. | `path.basename("a/b/c.txt")` -> `c.txt` |
| `path.stem(path)` | The last part without its extension. | `path.stem("a/b.tar.gz")` -> `b.tar` |
| `path.ext(path)` | The extension with its dot, or `""`. A name that starts with a dot has none. | `path.ext("a/b.tar.gz")` -> `.gz` |
| `path.with_ext(path, ext)` | The path with another extension, given with or without its dot. `""` removes the extension. | `path.with_ext("a/b.txt", "md")` -> `a/b.md` |
| `path.normalize(path)` | The path without `.`, empty and resolvable `..` parts. An empty result is `.`. | `path.normalize("a//./b/../c")` -> `a/c` |
| `path.is_abs(path)` | Whether the path starts with a separator or a drive such as `C:/`. | `path.is_abs("docs/a.md")` -> `false` |
| `path.abs(path)` | The path as an absolute, normalized path, from the current directory. | |

## fs

Files and directories. A function that changes something returns `true` or `false`; one that reads returns `nil` when it cannot. To read a file in parts, use [io](#io).

| Function | What it does | Example |
| --- | --- | --- |
| `fs.read_text(path)` | The content of a file as a string, or `nil`. The bytes are not checked for UTF-8. | |
| `fs.read_bytes(path)` | The content of a file as bytes, or `nil`. | |
| `fs.write_text(path, data)` | Creates or replaces a file with a string. `write_bytes` also takes bytes. | |
| `fs.write_bytes(path, bytes)` | Creates or replaces a file with bytes or a string. | |
| `fs.append_text(path, data)` | Adds to the end of a file, and creates it if needed. | |
| `fs.embed_text(path)` | The content of a UTF-8 file, read while the program is compiled. `path` is a string literal, relative to the source file. See [packed files](../lumen/running.md#pack-files-into-the-program). | |
| `fs.embed_bytes(path)` | The same for any file, as bytes. | |
| `fs.exists(path)` | Whether something exists at the path. | |
| `fs.is_file(path)` | Whether the path is a file. | |
| `fs.is_dir(path)` | Whether the path is a directory. | |
| `fs.size(path)` | The size of a file in bytes, or `-1` if the path is not a file. | |
| `fs.stat(path)` | A map with `size`, `is_file`, `is_dir`, `is_symlink`, `mtime` (seconds since 1970) and `mode`, or `nil`. A link is not followed. On Windows `mode` only tells whether the file is read-only. | |
| `fs.mkdir_all(path)` | Creates a directory and the missing ones above it. `true` if it already exists. | |
| `fs.remove(path)` | Deletes a file or an empty directory. | |
| `fs.remove_all(path)` | Deletes a file, or a directory with everything in it. | |
| `fs.copy(from, to)` | Copies one file and replaces the target. | |
| `fs.rename(from, to)` | Renames or moves a file or directory. | |
| `fs.list(path)` | The names in a directory, sorted, or `nil`. | |
| `fs.walk(path)` | The paths of all files below a directory, relative to it, sorted, with `/`. Directories themselves are not listed. `nil` if `path` cannot be read. | |
| `fs.glob(pattern)` | The paths that match a pattern, sorted. `*` and `?` work in the last part only. | |
| `fs.temp_dir()` | The directory for temporary files. | |
| `fs.mkstemp(prefix)` | Creates a new empty file in the temporary directory, with a name that starts with `prefix`, and returns its path, or `nil`. | |
| `fs.symlink(target, link)` | Creates a symbolic link at `link` that points to `target`. Windows may refuse without developer mode. | |
| `fs.readlink(path)` | The target of a symbolic link, or `nil` if the path is not a link. | |
| `fs.chmod(path, mode)` | Sets the permission bits, such as `420` (octal 644). On Windows it only sets or clears read-only, from the write bit of the owner. | |
| `fs.sync_dir(path)` | Makes new and renamed names in a directory survive a power failure. Windows cannot do this, so there it only answers whether the directory exists. | |
| `fs.flock(file, exclusive)` | Locks a file opened with `io.open`, and waits until it can. Other processes can share a lock that is not exclusive. Raises for a handle that is not open. | |
| `fs.try_flock(file, exclusive)` | Like `flock`, but returns `false` at once if the lock is taken. | |
| `fs.funlock(file)` | Releases the lock. | |

## io

Files that are read and written in parts, the terminal and signals. `io.open` gives a handle, a number above zero, which stays open until `io.close`. The functions that take a handle raise if it is not open.

| Function | What it does | Example |
| --- | --- | --- |
| `io.open(path, mode)` | Opens a file and returns its handle, or `0` if the file cannot be opened. `mode` is `"r"` read, `"r+"` read and write, `"w"` create or empty and write, `"w+"` the same and read, `"a"` add to the end, `"a+"` the same and read. A `b` in the mode changes nothing. Another mode raises. | |
| `io.read(file, n)` | Up to `n` bytes as a string. `""` at the end of the file, and for `n` below 1. | |
| `io.read_bytes(file, n)` | Up to `n` bytes as a list, empty at the end of the file. | |
| `io.read_line(file)` | The next line with its line break, or `nil` at the end of the file. | |
| `io.read_all(file)` | The rest of the file as a string. | |
| `io.write(file, data)` | Writes a string or bytes. Returns the number of bytes, or `0` if the write failed. | |
| `io.seek(file, offset, whence)` | Moves the position: `whence` 0 counts from the start, 1 from the current position, 2 from the end. Returns whether it worked. | |
| `io.tell(file)` | The current position in bytes. | |
| `io.flush(file)` | Hands buffered output to the system. | |
| `io.sync(file)` | Waits until the disk has everything written to the file. Returns whether it worked. | |
| `io.close(file)` | Closes the file. A handle that is not open is ignored. | |
| `io.print(text)` | Writes a string to standard output, without a line break. A native program writes it out at the next line break, `io.flush_stdout()` or at its end. | |
| `io.eprint(value)` | Writes to standard error, without a line break. | |
| `io.eprintln(value)` | Writes a line to standard error. | |
| `io.flush_stdout()` | Writes out what `print` has buffered. | |
| `io.stdin_read(n)` | Waits for input and returns up to `n` bytes of standard input as a string, `""` at its end. | |
| `io.isatty(fd)` | Whether 0 (input), 1 (output) or 2 (error) is a terminal. `false` for another number. | `io.isatty(7)` -> `false` |
| `io.signal_trap(signal)` | Records a signal in place of its usual effect, such as `2` for Ctrl+C. Returns whether the system allows it. Numbers outside 1 to 63 give `false`. | |
| `io.signal_poll(signal)` | Whether the trapped signal has arrived since the last call. | |

## bytes

Binary data. Where a function takes bytes, a string or a list of numbers will do; a list value counts by its lowest 8 bits. Results are lists of numbers from 0 to 255. A *buffer* is a number that stands for a growing block of bytes, for data built in steps; release it with `bytes.buf_free`. A buffer function raises for a handle that is not a buffer.

| Function | What it does | Example |
| --- | --- | --- |
| `bytes.from_str(text)` | The UTF-8 bytes of a string. | `bytes.from_str("Hi")` -> `[72, 105]` |
| `bytes.to_str(bytes)` | The bytes as a string. They are not checked for UTF-8. | `bytes.to_str([72, 105])` -> `Hi` |
| `bytes.to_hex(bytes)` | Two lowercase hex digits for each byte. | `bytes.to_hex("Hi")` -> `4869` |
| `bytes.from_hex(text)` | The bytes of hex text, or `nil` if it is not valid. | `bytes.from_hex("4869")` -> `[72, 105]` |
| `bytes.b64_encode(bytes)` | Standard base64 text with `=` padding. | `bytes.b64_encode("Hi")` -> `SGk=` |
| `bytes.b64_decode(text)` | The decoded data as a string, or `nil` if the text is not base64. Spaces and line breaks are skipped. | `bytes.b64_decode("SGk=")` -> `Hi` |
| `bytes.b64_decode_bytes(text)` | Like `b64_decode`, but the result is bytes. | `bytes.b64_decode_bytes("SGk=")` -> `[72, 105]` |
| `bytes.pack_u32_le(n)` | The 4 bytes of `n` with the low byte first. Only the low 32 bits of `n` are used. | `bytes.pack_u32_le(1)` -> `[1, 0, 0, 0]` |
| `bytes.pack_u32_be(n)` | The same with the high byte first. | `bytes.pack_u32_be(1)` -> `[0, 0, 0, 1]` |
| `bytes.unpack_u32_le(bytes, offset)` | The number in the 4 bytes at `offset`, low byte first. `nil` if 4 bytes are not there. | `bytes.unpack_u32_le([1, 0, 0, 0], 0)` -> `1` |
| `bytes.unpack_u32_be(bytes, offset)` | The same with the high byte first. | `bytes.unpack_u32_be([0, 0, 1, 0], 0)` -> `256` |
| `bytes.buf_new()` | A new empty buffer. | |
| `bytes.buf_from(bytes)` | A new buffer with a copy of the bytes. | |
| `bytes.buf_push(buffer, byte)` | Adds one byte. Of a larger number it takes the lowest 8 bits. | |
| `bytes.buf_push_bytes(buffer, bytes)` | Adds bytes or a string. | |
| `bytes.buf_get(buffer, index)` | The byte at `index`, from 0. Raises if the index is out of range. | |
| `bytes.buf_set(buffer, index, byte)` | Replaces the byte at `index`. Raises if the index is out of range. Of a larger number it takes the lowest 8 bits. | |
| `bytes.buf_len(buffer)` | The number of bytes. | |
| `bytes.buf_to_bytes(buffer)` | A copy of the content as a list. | |
| `bytes.buf_to_str(buffer)` | A copy of the content as a string. | |
| `bytes.buf_clear(buffer)` | Empties the buffer. | |
| `bytes.buf_free(buffer)` | Releases the buffer. | |

## bits

Bit work on ints and the bit patterns of floats. A float where an int is expected is cut toward zero. The names with `32` use the lowest 32 bits of their argument and return a number from 0 to 4294967295.

| Function | What it does | Example |
| --- | --- | --- |
| `bits.popcount(n)` | The number of 1 bits among the 64. | `bits.popcount(7)` -> `3` |
| `bits.bit_len(n)` | The number of bits needed to write `n`, 0 for zero and 64 for a negative number. | `bits.bit_len(5)` -> `3` |
| `bits.get(n, i)` | Whether bit `i` is 1. `false` if `i` is not from 0 to 63. | `bits.get(5, 2)` -> `true` |
| `bits.set(n, i)` | `n` with bit `i` set to 1; `n` if `i` is not from 0 to 63. | `bits.set(5, 1)` -> `7` |
| `bits.clear(n, i)` | `n` with bit `i` set to 0; `n` if `i` is not from 0 to 63. | `bits.clear(5, 0)` -> `4` |
| `bits.toggle(n, i)` | `n` with bit `i` flipped; `n` if `i` is not from 0 to 63. | `bits.toggle(5, 0)` -> `4` |
| `bits.clz32(n)` | The number of 0 bits above the highest 1 bit of the low 32, `32` for zero. | `bits.clz32(1)` -> `31` |
| `bits.ctz32(n)` | The number of 0 bits below the lowest 1 bit, `32` for zero. | `bits.ctz32(8)` -> `3` |
| `bits.rotl32(n, count)` | The 32 bits rotated left. Only the low 5 bits of `count` count. | `bits.rotl32(2147483648, 1)` -> `1` |
| `bits.rotr32(n, count)` | The 32 bits rotated right. | `bits.rotr32(1, 1)` -> `2147483648` |
| `bits.bswap32(n)` | The 4 bytes in the opposite order. | `bits.bswap32(1)` -> `16777216` |
| `bits.f64_to_u64(x)` | The 64 bits of a float as an int, which is negative if the float is. | `bits.f64_to_u64(1.0)` -> `4607182418800017408` |
| `bits.u64_to_f64(n)` | The float with these bits. | `bits.u64_to_f64(4607182418800017408)` -> `1.0` |
| `bits.f64_hi32(x)` | The upper 32 bits of a float. | `bits.f64_hi32(1.0)` -> `1072693248` |
| `bits.f64_lo32(x)` | The lower 32 bits of a float. | `bits.f64_lo32(1.0)` -> `0` |
| `bits.f64_from_parts(high, low)` | The float with these upper and lower 32 bits. | `bits.f64_from_parts(1072693248, 0)` -> `1.0` |
| `bits.f32_to_u32(x)` | The bits of `x` rounded to a 32-bit float. | `bits.f32_to_u32(1.0)` -> `1065353216` |
| `bits.u32_to_f32(n)` | The 32-bit float with these bits. | `bits.u32_to_f32(1065353216)` -> `1.0` |
| `bits.f32_to_f16(x)` | The bits of `x` rounded to a 16-bit (half precision) float. | `bits.f32_to_f16(1.0)` -> `15360` |
| `bits.f16_to_f32(n)` | The value of a 16-bit float, given by its bits. | `bits.f16_to_f32(15360)` -> `1.0` |
| `bits.f32_to_bf16(x)` | The bits of `x` as a bfloat16. | `bits.f32_to_bf16(1.0)` -> `16256` |
| `bits.bf16_to_f32(n)` | The value of a bfloat16, given by its bits. | `bits.bf16_to_f32(16256)` -> `1.0` |

## proc

Other programs. `args` is a list, one element for each argument, and no shell reads it. So text from outside is safe in `run`, `output` and `spawn`, and not in `shell`. A *result* is a map with `status` (the exit code, `-1` if there is none), `stdout`, `stderr` and `ok` (whether `status` is 0). A program that cannot start gives status `-1` and the reason in `stderr`.

| Function | What it does | Example |
| --- | --- | --- |
| `proc.run(program, args)` | Runs a program, waits for it and returns a result. | |
| `proc.output(program, args)` | What the program wrote to standard output, or `nil` if it did not end with 0. | |
| `proc.shell(command)` | Runs a command line with `cmd` or `/bin/sh` and returns a result. | |
| `proc.which(name)` | The path of the program that `name` runs, found in `PATH`, or `nil`. | `proc.which("lumen-no-such-program")` -> `nil` |
| `proc.spawn(program, args)` | Starts a program with pipes and returns a handle, or `0` if it cannot start. The other functions raise for a handle that is not open. | |
| `proc.write_stdin(process, data)` | Writes a string or bytes to the input of the program. Returns the number of bytes written. | |
| `proc.close_stdin(process)` | Ends the input of the program. | |
| `proc.read_stdout(process, n)` | Waits for output and returns up to `n` bytes as a string, `""` when there is no more. | |
| `proc.read_stderr(process, n)` | The same for the error output. | |
| `proc.try_wait(process)` | The exit code, or `-1` while the program runs. It does not wait. | |
| `proc.wait(process)` | Waits for the program, returns its exit code and closes the handle. | |
| `proc.kill(process)` | Stops the program. Returns whether it worked. Call `wait` afterwards to close the handle. | |

## http

A client for `http` and `https`, and a small server. The client waits up to 30 seconds. `get`, `post` and `request` return `nil` when no response arrives, and otherwise a map with `status`, `body`, `headers` and `ok` (whether `status` is from 200 to 299).

| Function | What it does | Example |
| --- | --- | --- |
| `http.get(url)` | Sends a GET request. | |
| `http.post(url, body, content_type)` | Sends a POST request. `""` as `content_type` sends none. | |
| `http.request(method, url, headers, body)` | Sends a request with any method. `headers` is a map or `nil`. | |
| `http.request_ex(method, url, headers, body, timeout_ms)` | Like `request` with your own timeout; 0 or less keeps 30 seconds. It always returns a map: with a response, `ok` is `true` whatever the status, and `headers_all` maps each name to a list; without one, `ok` is `false` and `error` says why. | |
| `http.url_encode(text)` | The text for a part of a URL: letters, digits and `-_.~` stay, every other byte becomes `%XX`. | `http.url_encode("a b&c")` -> `a%20b%26c` |
| `http.url_decode(text)` | The reverse; `+` becomes a space. A `%` without two hex digits after it stays. | `http.url_decode("a%20b+c")` -> `a b c` |
| `http.server_listen(host, port)` | Opens a server and returns its socket, or a number below 0 if it cannot, as `net.listen` does. | |
| `http.server_accept(server)` | Waits for a connection and reads its request: a map with `conn`, `method`, `path` (with the query), `version`, `headers` (names in lowercase) and `body`. `nil` if the connection fails or the request is bad or too large. | |
| `http.server_next(conn)` | The next request on a connection that was kept open, or `nil` when there is none, which closes it. | |
| `http.server_respond(conn, status, headers, body)` | Sends a response and closes the connection, unless `headers` has `Connection: keep-alive`. Adds `Content-Length`. Raises if a header holds a line break. Returns whether it was sent. | |
| `http.server_close(server)` | Closes the server. | |

## net

TCP, UDP, Unix and TLS sockets. A socket is an int. Functions report failure in their result and do not raise: most give `-1`, and `net.errno()` then has the code of the system. An empty `host` in `listen` or `udp` means all addresses of the machine. `listen`, `connect` and `udp` use IPv4; the names with `6` use IPv6. [The standard library](stdlib.md#the-net-module-import-net) has complete programs.

| Function | What it does | Example |
| --- | --- | --- |
| `net.listen(host, port)` | A TCP server socket, or `-1`. Port `0` takes a free port; see `local_port`. | |
| `net.accept(server)` | Waits for a connection and returns its socket, or `-1`. | |
| `net.connect(host, port)` | A TCP connection, or `-1`. | |
| `net.udp(host, port)` | A UDP socket, or `-1`. With `""` and `0` it is not bound to a port. | |
| `net.send(socket, data)` | Sends a string. Returns the number of bytes sent, which can be less than all, or `-1`. | |
| `net.recv(socket, max_bytes)` | Waits for data and returns up to `max_bytes` as a string: `""` when the other side has closed, `nil` on an error or a timeout. | |
| `net.sendto(socket, data, host, port)` | Sends one UDP datagram. Returns the number of bytes, or `-1`. | |
| `net.recvfrom(socket, max_bytes)` | Waits for one datagram and returns a map with `data`, `host` and `port`, or `nil`. | |
| `net.close(socket)` | Closes a socket. | |
| `net.shutdown(socket, how)` | Ends one direction of a connection: `0` receiving, `1` sending, `2` both. Returns `0` or `-1`. | |
| `net.set_timeout(socket, ms)` | How long `recv` and `send` wait, in milliseconds; `0` for no limit. Returns `0` or `-1`. | |
| `net.set_blocking(socket, blocking)` | `false` makes calls return at once instead of waiting. Returns `0` or `-1`. | |
| `net.set_opt(socket, name, value)` | Sets `"reuseaddr"`, `"keepalive"`, `"broadcast"`, `"sndbuf"`, `"rcvbuf"` or `"nodelay"` to an int. Returns `0`, or `-1` also for another name. | |
| `net.poll(socket, ms)` | Waits up to `ms` milliseconds, below 0 without limit. The result adds 1 if the socket can be read and 2 if it can be written; `0` at the timeout, `-1` on an error. | |
| `net.poll_many(sockets, ms)` | Waits until one of a list of sockets can be read or has closed, and returns those. An empty list at the timeout; below 0 waits without limit. | |
| `net.resolve(host)` | The first IPv4 address of a name as text, or `nil`. | |
| `net.dns_lookup(host)` | All IPv4 and IPv6 addresses of a name as a list, empty if it is not found. | |
| `net.local_port(socket)` | The port the socket is bound to, or `-1`. | |
| `net.peer_addr(socket)` | A map with the `host` and `port` of the other side of a connection, or `nil`. | |
| `net.errno()` | The error code of the last socket call that failed, as the system numbers it. | |
| `net.tcp_listen6(host, port)` | A TCP server socket for IPv6, or `-1`. | |
| `net.tcp_connect6(host, port)` | A TCP connection over IPv6, or `-1`. | |
| `net.udp_bind6(host, port)` | A UDP socket bound to an IPv6 address, or `-1`. | |
| `net.unix_listen(path)` | A server socket at a path of the file system, or `-1`. A file already at the path is removed. The path has 1 to 106 bytes and no `\0`; any other gives `-1`. | |
| `net.unix_connect(path)` | A connection to such a socket, or `-1`. | |
| `net.tls_connect(host, port)` | A TLS connection, or `-1`. The certificate and the name of the server are checked; [private authorities](#ws) can be trusted too on Linux. The result is a TLS handle, which only the `tls_` functions accept. | |
| `net.tls_send(tls, data)` | Sends a string over TLS. Returns the number of bytes, or `-1`. | |
| `net.tls_recv(tls, max_bytes)` | Up to `max_bytes` of data as a string, `""` when the connection has ended or failed. | |
| `net.tls_close(tls)` | Closes a TLS connection. | |

## set

A set is a map whose keys are the members, so `for x in s` goes through them in the order they were added. The functions raise for a value that is not a set.

| Function | What it does | Example |
| --- | --- | --- |
| `set.new()` | A new empty set. | `set.len(set.new())` -> `0` |
| `set.from_list(list)` | A set of the values of a list. | `set.to_list(set.from_list([1, 2, 2]))` -> `[1, 2]` |
| `set.add(set, value)` | Adds a value. | |
| `set.has(set, value)` | Whether the value is a member. | `set.has(set.from_list([1]), 1)` -> `true` |
| `set.remove(set, value)` | Removes a value. Returns whether it was there. | `set.remove(set.new(), 1)` -> `false` |
| `set.len(set)` | The number of members. | `set.len(set.from_list(["a", "a"]))` -> `1` |
| `set.to_list(set)` | The members as a list, in the order they were added. | `set.to_list(set.from_list([3, 1]))` -> `[3, 1]` |
| `set.union(a, b)` | A new set with the members of both. | `set.to_list(set.union(set.from_list([1]), set.from_list([2])))` -> `[1, 2]` |
| `set.intersect(a, b)` | A new set with the members that are in both. | `set.to_list(set.intersect(set.from_list([1, 2]), set.from_list([2])))` -> `[2]` |
| `set.diff(a, b)` | A new set with the members of `a` that are not in `b`. | `set.to_list(set.diff(set.from_list([1, 2]), set.from_list([2])))` -> `[1]` |
| `set.clear(set)` | Removes all members. | |

## deque

A queue that is open at both ends. `deque.new` gives a handle, a number; release it with `deque.free`. A function raises for a handle that is not a deque.

| Function | What it does | Example |
| --- | --- | --- |
| `deque.new()` | A new empty deque. | |
| `deque.push_front(deque, value)` | Adds a value at the front. | |
| `deque.push_back(deque, value)` | Adds a value at the back. | |
| `deque.pop_front(deque)` | Removes and returns the front value, `nil` if the deque is empty. | `deque.pop_front(deque.new())` -> `nil` |
| `deque.pop_back(deque)` | Removes and returns the back value, `nil` if empty. | `deque.pop_back(deque.new())` -> `nil` |
| `deque.peek_front(deque)` | The front value without removing it, `nil` if empty. | `deque.peek_front(deque.new())` -> `nil` |
| `deque.peek_back(deque)` | The back value without removing it, `nil` if empty. | `deque.peek_back(deque.new())` -> `nil` |
| `deque.len(deque)` | The number of values. | `deque.len(deque.new())` -> `0` |
| `deque.to_list(deque)` | The values from front to back, as a new list. | `deque.to_list(deque.new())` -> `[]` |
| `deque.clear(deque)` | Removes all values. | |
| `deque.free(deque)` | Releases the deque. | |

## heap

A priority queue that gives the smallest value first, in the order of `sort`: numbers, strings, lists of these, such as `[distance, node]`, or structs with `__lt__`. Values that have no order among each other raise. Release a heap with `heap.free`.

| Function | What it does | Example |
| --- | --- | --- |
| `heap.new()` | A new empty heap. | |
| `heap.push(heap, value)` | Adds a value. | |
| `heap.pop(heap)` | Removes and returns the smallest value, `nil` if the heap is empty. | `heap.pop(heap.new())` -> `nil` |
| `heap.peek(heap)` | The smallest value without removing it, `nil` if empty. | `heap.peek(heap.new())` -> `nil` |
| `heap.len(heap)` | The number of values. | `heap.len(heap.new())` -> `0` |
| `heap.to_list(heap)` | All values in order, smallest first. The heap does not change. | `heap.to_list(heap.new())` -> `[]` |
| `heap.free(heap)` | Releases the heap. | |

## url

| Function | What it does | Example |
| --- | --- | --- |
| `url.parse(url)` | A map with `scheme` (in lowercase), `userinfo`, `host`, `port` (an int or `nil`), `path`, `query` and `fragment`. A missing part is `""`. Nothing is decoded. | `url.parse("HTTP://a.com:81/x?q=1")["port"]` -> `81` |
| `url.build(parts)` | The URL from such a map; parts that are missing are left out. Nothing is encoded. | `url.build({"scheme": "https", "host": "a.com", "path": "x"})` -> `https://a.com/x` |
| `url.encode(text)` | Like `http.url_encode`. Empty if `text` is not a string. | `url.encode("a b")` -> `a%20b` |
| `url.decode(text)` | Like `http.url_decode`. | `url.decode("a%20b")` -> `a b` |
| `url.query_parse(query)` | A map from each name of a query string to the list of its values, decoded. A leading `?` is skipped. | `url.query_parse("?a=1&a=2")` -> `{"a": ["1", "2"]}` |
| `url.query_build(params)` | A query string from a map. A list value gives one pair for each element. Raises if `params` is not a map. | `url.query_build({"a": ["1", "2"], "b": "x y"})` -> `a=1&a=2&b=x%20y` |

## ws

A WebSocket client and server. A connection is an int. A client can use TLS with a `wss://` address; the server side has no TLS.

| Function | What it does | Example |
| --- | --- | --- |
| `ws.connect(url)` | Connects to a `ws://` address, or with TLS to a `wss://` address, and returns the connection, or `-1`. Without a port it uses 80, or 443 with TLS. Raises if the certificate of the server is wrong or the TLS handshake fails. | |
| `ws.accept(server)` | Waits on a socket of `net.listen` for a client, answers the handshake and returns the connection, or `-1`. | |
| `ws.send_text(conn, text)` | Sends a text message. Returns whether it worked. | |
| `ws.send_binary(conn, bytes)` | Sends a binary message. Returns whether it worked. | |
| `ws.recv(conn)` | Waits for the next message and returns a map with `type` (`"text"`, `"binary"`, `"close"`, `"ping"` or `"pong"`) and `data`, which is a list for `"binary"` and a string otherwise. `nil` when the connection fails. | |
| `ws.close(conn)` | Closes the connection. | |

`ws.connect` always checks the certificate of a `wss://` server: an authority that the computer trusts has to have signed it, it has to be valid today, and it has to be for the host in the address. The error says which of these is wrong. There is no way to turn the check off.

```lumen,no-run: needs a server on the network
import ws

try:
    let chat = ws.connect("wss://chat.example.com/room")
    if chat > 0:
        ws.send_text(chat, "hello")
        print(ws.recv(chat))
        ws.close(chat)
    else:
        print("nobody answers")
catch e:
    print(e)    # such as: ws.connect: the certificate of chat.example.com has expired or is not valid yet; ...
```

For a server of your own, whose certificate a private authority signed, set the environment variable `SSL_CERT_FILE` to a PEM file with the certificate of that authority before the program starts. `ws.connect` then trusts it, and on Linux `net.tls_connect` does too. On Windows `ws.connect` also goes on trusting the authorities of the system, and `net.tls_connect` trusts only those. On Linux the file takes the place of the system's own, as for every program that uses OpenSSL.

## sqlite

SQLite, from the library of the system, loaded when first used. Put values into a statement with `?` and the `_params` functions, never into the SQL text. See [SQLite with parameters](stdlib.md#sqlite-with-parameters).

| Function | What it does | Example |
| --- | --- | --- |
| `sqlite.available()` | Whether the SQLite library can be loaded. | |
| `sqlite.open(path)` | Opens or creates a database and returns its handle, or `-1`. `":memory:"` is a database in memory. | |
| `sqlite.exec(db, sql)` | Runs one or more statements. Returns whether they worked. | |
| `sqlite.exec_params(db, sql, params)` | Runs one statement with the list `params` in place of its `?`. A parameter is an int, float, string, bool or `nil`. Returns whether it worked. | |
| `sqlite.query(db, sql)` | The rows of one statement, as a list of maps from column name to value. Text and blobs come as strings, SQL `NULL` as `nil`. Raises if the statement cannot be prepared or a row cannot be computed. | |
| `sqlite.query_params(db, sql, params)` | The same with parameters. | |
| `sqlite.error(db)` | The message of the last error of the database. | |
| `sqlite.close(db)` | Closes the database. | |

## bigint

Whole numbers of any size, as strings of decimal digits with `-` for a negative number. A text that is not such a number, such as `"12abc"` or `"1e5"`, raises an error that shows it.

| Function | What it does | Example |
| --- | --- | --- |
| `bigint.from_int(n)` | An int as a bigint string. | `bigint.from_int(-3)` -> `-3` |
| `bigint.to_int(a)` | The value as an int. Raises if it does not fit. | `bigint.to_int("42")` -> `42` |
| `bigint.from_hex(text)` | The number in hex text, with or without `0x`, as decimal digits. | `bigint.from_hex("0xff")` -> `255` |
| `bigint.to_hex(a)` | The number in lowercase hex, without `0x`. | `bigint.to_hex("-255")` -> `-ff` |
| `bigint.add(a, b)` | The sum. | `bigint.add("9223372036854775807", "1")` -> `9223372036854775808` |
| `bigint.sub(a, b)` | `a - b`. | `bigint.sub("1", "5")` -> `-4` |
| `bigint.mul(a, b)` | The product. | `bigint.mul("4294967296", "4294967296")` -> `18446744073709551616` |
| `bigint.div(a, b)` | The quotient, cut off towards zero. Raises for `b` zero. | `bigint.div("-7", "2")` -> `-3` |
| `bigint.mod(a, b)` | The remainder, with the sign of `a`. Raises for `b` zero. | `bigint.mod("-7", "2")` -> `-1` |
| `bigint.pow(a, exponent)` | `a` to an int power. A negative exponent gives `0`. The number of digits of `a` times the exponent is at most 1000000, unless `a` is `-1`, `0` or `1`. | `bigint.pow("2", 70)` -> `1180591620717411303424` |
| `bigint.cmp(a, b)` | `-1`, `0` or `1` as `a` is less than, equal to or more than `b`. | `bigint.cmp("2", "10")` -> `-1` |
| `bigint.abs(a)` | The number without its sign. | `bigint.abs("-5")` -> `5` |
| `bigint.neg(a)` | The number with the other sign. | `bigint.neg("5")` -> `-5` |

## decimal

Exact decimal numbers, as strings such as `"-12.50"`, for money and other sums that floats get wrong. Results have no trailing zeros. A text that is not such a number, such as `"12abc"` or `"1e5"`, raises an error that shows it.

| Function | What it does | Example |
| --- | --- | --- |
| `decimal.add(a, b)` | The exact sum. | `decimal.add("0.1", "0.2")` -> `0.3` |
| `decimal.sub(a, b)` | `a - b`. | `decimal.sub("1", "0.9")` -> `0.1` |
| `decimal.mul(a, b)` | The exact product. | `decimal.mul("1.5", "2.0")` -> `3` |
| `decimal.div(a, b)` | The quotient with up to 28 places, cut off. Raises for `b` zero. | `decimal.div("1", "3")` -> `0.3333333333333333333333333333` |
| `decimal.div_scale(a, b, places)` | The quotient with up to `places` places, cut off, not rounded. `places` is at most 1000000. | `decimal.div_scale("2", "3", 2)` -> `0.66` |
| `decimal.round(a, places)` | Rounded to at most `places` places. A half goes away from zero. | `decimal.round("-2.345", 2)` -> `-2.35` |
| `decimal.cmp(a, b)` | `-1`, `0` or `1` as `a` is less than, equal to or more than `b`. | `decimal.cmp("1.0", "1")` -> `0` |
| `decimal.abs(a)` | The number without its sign. | `decimal.abs("-1.50")` -> `1.5` |
| `decimal.neg(a)` | The number with the other sign. | `decimal.neg("2")` -> `-2` |
| `decimal.to_float(a)` | The nearest float. | `decimal.to_float("2.5")` -> `2.5` |

## thread

Threads of the system, in native programs. The interpreter and the VM have none: `spawn`, `join` and `detach` raise there. A value can go from one thread to another; see [memory](../lumen/memory.md).

| Function | What it does | Example |
| --- | --- | --- |
| `thread.spawn(function, arg)` | Starts `function(arg)` on a new thread and returns a handle. Leave `arg` out for a function without parameters. | |
| `thread.join(handle)` | Waits for the thread and returns what the function returned. The handle is then used up. | |
| `thread.detach(handle)` | Lets the thread run on its own and releases the handle. Do not join it afterwards. | |
| `thread.cpu_count()` | The number of processors. | |
| `thread.current_id()` | A number that identifies the current thread. | |
| `thread.yield()` | Lets another thread run. | |
| `thread.sleep_ms(ms)` | Waits for `ms` milliseconds. 0 or less does not wait. | `thread.sleep_ms(1)` -> `nil` |

## parallel

A pool of threads that splits a range of ints, in native programs. `parallel for i in lo..hi:` is the usual way to use it.

| Function | What it does | Example |
| --- | --- | --- |
| `parallel.num_threads()` | The number of threads of the pool. | |
| `parallel.set_threads(n)` | Sets the number of threads, from 1 to 64, and returns it. | |
| `parallel.for_range(start, end, worker, context)` | Calls `worker(lo, hi, context)`, or `worker(lo, hi)`, for parts that cover `start` to `end - 1`, and waits for all of them. If workers raise errors, a `try` around the call catches the error of the first part, after all parts are done. Without a `try` the error ends the program at once. | |

## sync

Locks, barriers and channels for threads, in native programs. Each `_new` gives a handle, which is released with the matching `_free`. A function raises for a number that is not the handle of its kind, such as one that was freed. The handle `0` does nothing.

| Function | What it does | Example |
| --- | --- | --- |
| `sync.mutex_new()` | A new lock. | |
| `sync.mutex_lock(mutex)` | Waits until no other thread holds the lock, then takes it. | |
| `sync.mutex_unlock(mutex)` | Releases the lock. Call it from the thread that holds it. | |
| `sync.mutex_free(mutex)` | Releases the handle of a lock that nobody holds. | |
| `sync.spinlock_new()` | A new spin lock, for very short waits. | |
| `sync.spinlock_lock(spinlock)` | Takes the lock. A thread that waits keeps its processor busy. | |
| `sync.spinlock_unlock(spinlock)` | Releases the lock. | |
| `sync.spinlock_free(spinlock)` | Releases the handle. | |
| `sync.barrier_new(count)` | A barrier for `count` threads, at least 1. | |
| `sync.barrier_wait(barrier)` | Waits until `count` threads have arrived. | |
| `sync.barrier_free(barrier)` | Releases the handle. | |
| `sync.channel_new(capacity)` | A queue between threads that holds up to `capacity` values, at least 1 and at most 16777216. | |
| `sync.channel_send(channel, value)` | Adds a value and waits while the channel is full. Returns `false` if the channel is closed. | |
| `sync.channel_recv(channel)` | Takes the oldest value and waits while the channel is empty. `nil` when it is closed and empty. | |
| `sync.channel_try_recv(channel)` | The oldest value, or `nil` at once if there is none. | |
| `sync.channel_close(channel)` | Ends sending. Values already in the channel can still be received. | |
| `sync.channel_free(channel)` | Releases the channel, when no thread uses it any more. | |

## atomic

Operations on raw memory that no other thread can interrupt, and memory fences. `address` is an address from [mem](#mem) or an arena, aligned to the size of the value. The null address raises; any other address is not checked. `u32` is 4 bytes and `u64` and `i64` are 8. All operations are sequentially consistent.

| Function | What it does | Example |
| --- | --- | --- |
| `atomic.fence()` | A full memory fence. | |
| `atomic.fence_seq_cst()` | The same as `fence`. | |
| `atomic.fence_acquire()` | An acquire fence. | |
| `atomic.fence_release()` | A release fence. | |
| `atomic.load_u32(address)` | The value at the address. | |
| `atomic.store_u32(address, value)` | Stores a value. | |
| `atomic.add_u32(address, value)` | Adds and returns the value from before. | |
| `atomic.fetch_add_u32(address, value)` | The same as `add_u32`. | |
| `atomic.sub_u32(address, value)` | Subtracts and returns the value from before. | |
| `atomic.fetch_sub_u32(address, value)` | The same as `sub_u32`. | |
| `atomic.xchg_u32(address, value)` | Stores a value and returns the one from before. | |
| `atomic.cas_u32(address, expected, value)` | Stores `value` only if the address holds `expected`. Returns whether it did. | |
| `atomic.load_u64(address)` | The value at the address. | |
| `atomic.store_u64(address, value)` | Stores a value. | |
| `atomic.add_u64(address, value)` | Adds and returns the value from before. | |
| `atomic.fetch_add_u64(address, value)` | The same as `add_u64`. | |
| `atomic.sub_u64(address, value)` | Subtracts and returns the value from before. | |
| `atomic.fetch_sub_u64(address, value)` | The same as `sub_u64`. | |
| `atomic.xchg_u64(address, value)` | Stores a value and returns the one from before. | |
| `atomic.cas_u64(address, expected, value)` | Stores `value` only if the address holds `expected`. Returns whether it did. | |
| `atomic.load_i64(address)` | The value at the address. | |
| `atomic.store_i64(address, value)` | Stores a value. | |
| `atomic.fetch_add_i64(address, value)` | Adds and returns the value from before. | |
| `atomic.fetch_sub_i64(address, value)` | Subtracts and returns the value from before. | |
| `atomic.cas_i64(address, expected, value)` | Stores `value` only if the address holds `expected`. Returns whether it did. | |

## arena

A block of raw memory that is handed out from the front and released all at once. An arena is a handle; a function raises for a number that is not one.

| Function | What it does | Example |
| --- | --- | --- |
| `arena.new(capacity)` | An arena of `capacity` bytes; 64 if `capacity` is 0 or less. Raises if there is no memory. | |
| `arena.alloc(arena, size)` | The address of the next `size` bytes, aligned to 16, or `0` if they do not fit or `size` is 0 or less. | |
| `arena.used(arena)` | The number of bytes handed out. | |
| `arena.reset(arena)` | Makes the whole arena free again. Addresses from before must not be used. | |
| `arena.free(arena)` | Releases the arena. | |

## gc

| Function | What it does | Example |
| --- | --- | --- |
| `gc.collect()` | Runs the collector now. | |
| `gc.pause()` | Stops the collector from running until `resume`. Calls can be nested. | |
| `gc.resume()` | Ends one `pause`. | |
| `gc.live()` | The number of objects that the collector knows to be alive. | |

## cffi

Buffers and pointers for calling C libraries. A *cbuf* is a buffer of a fixed size that a C function can write into. Offsets are in bytes, fields are little-endian, and an access outside the buffer raises. Raw addresses are not checked: a wrong one crashes the program. See [the standard library](stdlib.md#the-cffi-module-import-cffi) and [calling foreign code](../lumen/ffi.md).

| Function | What it does | Example |
| --- | --- | --- |
| `cffi.cbuf(size)` | A new buffer of `size` zero bytes. Raises for a negative size. | `cffi.len(cffi.cbuf(8))` -> `8` |
| `cffi.len(buffer)` | The size of the buffer in bytes. | `cffi.len(cffi.cbuf(0))` -> `0` |
| `cffi.addr(buffer)` | The address of its data, as an int. | |
| `cffi.utf16_buf(text)` | A buffer with the text as UTF-16 and a final zero, for Windows functions. Raises if the text holds a zero character. | `cffi.len(cffi.utf16_buf("hi"))` -> `6` |
| `cffi.utf16_read(buffer)` | The text in such a buffer, up to the first zero. Raises if there is none or the UTF-16 is not valid. | `cffi.utf16_read(cffi.utf16_buf("hi"))` -> `hi` |
| `cffi.set_i8(buffer, offset, value)` | Writes a signed 8-bit integer; only the low 8 bits are kept. | |
| `cffi.set_i16(buffer, offset, value)` | Writes a signed 16-bit integer; only the low 16 bits are kept. | |
| `cffi.set_i32(buffer, offset, value)` | Writes a signed 32-bit integer; only the low 32 bits are kept. | |
| `cffi.set_i64(buffer, offset, value)` | Writes a signed 64-bit integer; only the low 64 bits are kept. | |
| `cffi.set_ptr(buffer, offset, value)` | Writes a 64-bit pointer or handle. | |
| `cffi.set_f32(buffer, offset, value)` | Writes a 32-bit float. | |
| `cffi.set_f64(buffer, offset, value)` | Writes a 64-bit float. | |
| `cffi.get_i8(buffer, offset)` | Reads a signed 8-bit integer. | `cffi.get_i8(cffi.cbuf(8), 0)` -> `0` |
| `cffi.get_i16(buffer, offset)` | Reads a signed 16-bit integer. | `cffi.get_i16(cffi.cbuf(8), 0)` -> `0` |
| `cffi.get_i32(buffer, offset)` | Reads a signed 32-bit integer. | `cffi.get_i32(cffi.cbuf(8), 0)` -> `0` |
| `cffi.get_i64(buffer, offset)` | Reads a signed 64-bit integer. | `cffi.get_i64(cffi.cbuf(8), 0)` -> `0` |
| `cffi.get_ptr(buffer, offset)` | Reads a 64-bit pointer. | `cffi.get_ptr(cffi.cbuf(8), 0)` -> `0` |
| `cffi.get_f32(buffer, offset)` | Reads a 32-bit float. | `cffi.get_f32(cffi.cbuf(4), 0)` -> `0.0` |
| `cffi.get_f64(buffer, offset)` | Reads a 64-bit float. | `cffi.get_f64(cffi.cbuf(8), 0)` -> `0.0` |
| `cffi.peek_i16(address)` | Reads a 16-bit integer at a raw address. | |
| `cffi.peek_i32(address)` | Reads a 32-bit integer at a raw address. | |
| `cffi.peek_i64(address)` | Reads a 64-bit integer at a raw address. | |
| `cffi.poke_i32(address, value)` | Writes a 32-bit integer at a raw address. | |
| `cffi.poke_i64(address, value)` | Writes a 64-bit integer at a raw address. | |
| `cffi.str_ptr(text)` | The address of the bytes of a string, with a zero after them, valid while the string is in use. `0` for a value that is not a string. | |
| `cffi.cstr_read(address)` | The zero-terminated string at an address; `""` for address 0. | `cffi.cstr_read(0)` -> `` |
| `cffi.bytes_read(address, length)` | `length` bytes from an address as a string; `""` for address 0 or a length below 1. | |
| `cffi.guid(text)` | A 16-byte buffer with a GUID such as `"00000000-0000-0000-C000-000000000046"`, in the layout of Windows. | `cffi.len(cffi.guid("00000000-0000-0000-C000-000000000046"))` -> `16` |
| `cffi.vcall(object, slot, args, ret_kind)` | Calls method number `slot` of a COM object. `args` is a buffer of 8-byte words or `nil`; `ret_kind` is 0 for an int or pointer result and 1 for a float. | |
| `cffi.dlopen(path)` | Loads a shared library and returns its handle, or `0`. | |
| `cffi.dlsym(library, name)` | The address of an exported function, or `0`. | |
| `cffi.dlclose(library)` | Closes the library. Its handle and addresses must not be used afterwards. | |
| `cffi.dlerror()` | The message of the last failure of the loader. | |
| `cffi.last_error()` | The error code of the system after the last foreign call. | |
| `cffi.call_raw(address, args, ret_kind)` | Calls a function at an address with a list of up to 16 ints. `ret_kind` is 0 for a word, 1 for `f64`, 2 for `f32` and 3 for no result. Float arguments raise; use an `extern` declaration for them. | |
| `cffi.callback(function, signature)` | An address that C code can call, which runs `function`. The signature may be left out, and then all arguments and the result are 64-bit words. See [callbacks](../lumen/ffi.md#callbacks). | |
| `cffi.callback_f64(function)` | A callback with float arguments, in compiled programs only. | |
| `cffi.callback_free(address)` | Releases a callback. Remove it from the library first. | |
| `cffi.callback_stats(address)` | A map with `active`, `in_flight`, `rejected_calls` and `rejection_reason`, on the thread that made the callback. | |
| `cffi.callback_error()` | The message of the first error that a callback raised, or `nil`. It is cleared by reading. | |
| `cffi.callback_error_clear()` | Forgets that error. | |

## mem

Raw memory. An address is an int; `0` is the null address. Reading or writing at the null address raises. Nothing else checks that an address is valid: a wrong one corrupts data or crashes the program. See [systems and memory](systems-and-memory.md).

| Function | What it does | Example |
| --- | --- | --- |
| `mem.alloc(size)` | A block of `size` bytes, with unknown content. `0` for a size of 0 or less. | `mem.alloc(0)` -> `0` |
| `mem.realloc(address, size)` | Changes the size of a block and returns its new address. A size of 0 or less frees it and gives `0`. | |
| `mem.free(address)` | Releases a block from `alloc` or `realloc`. | |
| `mem.alloc_aligned(size, align)` | A block whose address is a multiple of `align`, a power of two. Raises for another `align`. | |
| `mem.free_aligned(address)` | Releases a block from `alloc_aligned`. | |
| `mem.null()` | The address 0. | `mem.null()` -> `0` |
| `mem.ptr_add(address, offset)` | The address `offset` bytes further on. | `mem.ptr_add(100, -4)` -> `96` |
| `mem.ptr_sub(a, b)` | The distance `a - b` in bytes. | `mem.ptr_sub(100, 96)` -> `4` |
| `mem.copy(to, from, size)` | Copies `size` bytes. The two areas may overlap. | |
| `mem.set(address, byte, size)` | Fills `size` bytes with a byte. | |
| `mem.zero(address, size)` | Fills `size` bytes with zero. | |
| `mem.cmp(a, b, size)` | Compares `size` bytes: `-1`, `0` or `1`. | |
| `mem.fence()` | A full memory fence. | |
| `mem.read_i8(address)` | Reads a signed 8-bit integer. | |
| `mem.write_i8(address, value)` | Writes a 8-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_u8(address)` | Reads a unsigned 8-bit integer. | |
| `mem.write_u8(address, value)` | Writes a 8-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_i16(address)` | Reads a signed 16-bit integer. | |
| `mem.write_i16(address, value)` | Writes a 16-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_u16(address)` | Reads a unsigned 16-bit integer. | |
| `mem.write_u16(address, value)` | Writes a 16-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_i32(address)` | Reads a signed 32-bit integer. | |
| `mem.write_i32(address, value)` | Writes a 32-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_u32(address)` | Reads a unsigned 32-bit integer. | |
| `mem.write_u32(address, value)` | Writes a 32-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_i64(address)` | Reads a signed 64-bit integer. | |
| `mem.write_i64(address, value)` | Writes a 64-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_u64(address)` | Reads a unsigned 64-bit integer. A value above the int range reads as a negative int. | |
| `mem.write_u64(address, value)` | Writes a 64-bit integer; the higher bits of `value` are dropped. | |
| `mem.read_f32(address)` | Reads a 32-bit float. | |
| `mem.read_f64(address)` | Reads a 64-bit float. | |
| `mem.read_ptr(address)` | Reads an address. | |
| `mem.write_f32(address, value)` | Writes a 32-bit float. | |
| `mem.write_f64(address, value)` | Writes a 64-bit float. | |
| `mem.write_ptr(address, value)` | Writes an address. | |
| `mem.vread_u8(address)` | Like `read_u8`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_u8(address, value)` | Like `write_u8`, as a volatile access. | |
| `mem.vread_u16(address)` | Like `read_u16`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_u16(address, value)` | Like `write_u16`, as a volatile access. | |
| `mem.vread_u32(address)` | Like `read_u32`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_u32(address, value)` | Like `write_u32`, as a volatile access. | |
| `mem.vread_u64(address)` | Like `read_u64`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_u64(address, value)` | Like `write_u64`, as a volatile access. | |
| `mem.vread_i32(address)` | Like `read_i32`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_i32(address, value)` | Like `write_i32`, as a volatile access. | |
| `mem.vread_i64(address)` | Like `read_i64`, as a volatile access, which the compiler does not remove or merge. For device registers. | |
| `mem.vwrite_i64(address, value)` | Like `write_i64`, as a volatile access. | |
| `mem.virtual_alloc(size, protection)` | Pages from the system. `protection` is 1 read, 2 read and write, 4 read and run, 6 all; another number means 2. Raises if the system refuses. | |
| `mem.virtual_free(address, size)` | Releases such pages. | |
| `mem.protect(address, size, protection)` | Changes the protection of pages. Returns whether it worked. | |
| `mem.mmap_ro(path)` | Maps a file into memory for reading and returns the address, or `0`, also for an empty file. | |
| `mem.mmap_rw(path, size)` | Maps a file of `size` bytes for reading and writing, and creates it if needed. `0` if it cannot, or for a size of 0 or less. | |
| `mem.mmap_size(address)` | The size of a mapping. | |
| `mem.munmap(address)` | Ends a mapping. | |

## simd

Loops over arrays of floats in raw memory, written to use the vector units of the processor. The arguments `a`, `b`, `x`, `y` and `out` are addresses, and `n` is a number of elements. The `f32` names use 4-byte floats. A null address raises when there is something to read or write; other addresses are not checked.

| Function | What it does | Example |
| --- | --- | --- |
| `simd.dot_f32(a, b, n)` | The sum of `a[i] * b[i]`. | |
| `simd.dot_f64(a, b, n)` | The same for 8-byte floats. | |
| `simd.sum_f32(a, n)` | The sum of the elements. | |
| `simd.axpy_f32(alpha, x, y, n)` | Adds `alpha * x[i]` to each `y[i]`. | |
| `simd.add_f32(a, b, out, n)` | Writes `a[i] + b[i]` to `out`. | |
| `simd.mul_f32(a, b, out, n)` | Writes `a[i] * b[i]` to `out`. | |
| `simd.relu_f32(x, out, n)` | Writes `x[i]`, or 0 where it is not above 0, to `out`. | |
| `simd.gemm_f32(m, n, k, a, b, c)` | The matrix product `c = a * b`, row by row: `a` is `m` by `k`, `b` is `k` by `n` and `c` is `m` by `n`. | |

## tensor

Arrays of numbers for numeric work. There are two kinds, and their functions do not mix. A *tensor* is a matrix of 32-bit floats. An *N-D tensor*, with the `nd_` functions, has any number of dimensions, a type and gradients. Both are handles, numbers that stay valid until `free` or `nd_free`; a tensor function raises for a handle that is not valid, for shapes that do not fit, for a value that is not a number, for a tensor larger than the memory of the machine, and when there is not enough free memory for a tensor.

Each element of a tensor and of an `f32` N-D tensor takes 4 bytes. An N-D tensor of any other type takes 8 bytes per element, and so does a gradient. An operation needs the memory of its result as well, and `nd_backward` the memory of the gradients.

| Function | What it does | Example |
| --- | --- | --- |
| `tensor.zeros(rows, cols)` | A new matrix of zeros. | `tensor.to_list(tensor.zeros(1, 2))` -> `[0.0, 0.0]` |
| `tensor.ones(rows, cols)` | A new matrix of ones. | `tensor.to_list(tensor.ones(1, 2))` -> `[1.0, 1.0]` |
| `tensor.full(rows, cols, value)` | A new matrix filled with one value. | `tensor.to_list(tensor.full(1, 2, 3))` -> `[3.0, 3.0]` |
| `tensor.from_list(rows, cols, values)` | A matrix from a list, row by row. Raises unless the list has `rows * cols` elements. | `tensor.sum(tensor.from_list(2, 1, [1, 2]))` -> `3.0` |
| `tensor.to_list(t)` | The elements as a list, row by row. | `tensor.to_list(tensor.ones(2, 1))` -> `[1.0, 1.0]` |
| `tensor.free(t)` | Releases the matrix. | |
| `tensor.rows(t)` | The number of rows. | `tensor.rows(tensor.ones(2, 3))` -> `2` |
| `tensor.cols(t)` | The number of columns. | `tensor.cols(tensor.ones(2, 3))` -> `3` |
| `tensor.numel(t)` | The number of elements. | `tensor.numel(tensor.ones(2, 3))` -> `6` |
| `tensor.data_ptr(t)` | The address of the elements, for [simd](#simd) and foreign code. | |
| `tensor.get(t, row, col)` | One element. Raises outside the matrix. | `tensor.get(tensor.full(2, 2, 5), 1, 1)` -> `5.0` |
| `tensor.set(t, row, col, value)` | Changes one element. | |
| `tensor.add(a, b)` | A new matrix with the sums of the elements. The shapes must be equal. | `tensor.to_list(tensor.add(tensor.ones(1, 1), tensor.ones(1, 1)))` -> `[2.0]` |
| `tensor.sub(a, b)` | The differences. | `tensor.to_list(tensor.sub(tensor.ones(1, 1), tensor.ones(1, 1)))` -> `[0.0]` |
| `tensor.mul(a, b)` | The products, element by element. | `tensor.to_list(tensor.mul(tensor.full(1, 1, 3), tensor.full(1, 1, 4)))` -> `[12.0]` |
| `tensor.scale(t, factor)` | A new matrix with each element times `factor`. | `tensor.to_list(tensor.scale(tensor.ones(1, 1), 4))` -> `[4.0]` |
| `tensor.matmul(a, b)` | The matrix product. The columns of `a` must be as many as the rows of `b`. | `tensor.to_list(tensor.matmul(tensor.ones(1, 2), tensor.ones(2, 1)))` -> `[2.0]` |
| `tensor.transpose(t)` | A new matrix with rows and columns exchanged. | `tensor.rows(tensor.transpose(tensor.ones(2, 3)))` -> `3` |
| `tensor.relu(t)` | Each element, or 0 where it is below 0. | `tensor.to_list(tensor.relu(tensor.full(1, 1, -2)))` -> `[0.0]` |
| `tensor.sigmoid(t)` | `1 / (1 + e^-x)` of each element. | `tensor.to_list(tensor.sigmoid(tensor.zeros(1, 1)))` -> `[0.5]` |
| `tensor.softmax(t)` | Each row turned into positive numbers with the sum 1. | `tensor.to_list(tensor.softmax(tensor.zeros(1, 2)))` -> `[0.5, 0.5]` |
| `tensor.sum(t)` | The sum of all elements. | `tensor.sum(tensor.ones(2, 3))` -> `6.0` |
| `tensor.mean(t)` | The average, `0.0` for an empty matrix. | `tensor.mean(tensor.full(2, 2, 3))` -> `3.0` |
| `tensor.dot(a, b)` | The sum of the products of the elements. Both need the same number of elements. | `tensor.dot(tensor.ones(1, 3), tensor.ones(1, 3))` -> `3.0` |
| `tensor.argmax(t)` | The position of the first largest element, counted row by row. | `tensor.argmax(tensor.from_list(1, 3, [1, 9, 2]))` -> `1` |

In the N-D functions, `shape` is a list of ints and `dtype` is `"f32"`, `"f64"`, `"f16"`, `"bf16"`, `"i32"` or `"i64"`. A result is a new N-D tensor. A number that is too large for an `i32` becomes the nearest `i32`. The integers of an `i64` tensor go from -9007199254740991 to 9007199254740991, and larger ones raise.

| Function | What it does | Example |
| --- | --- | --- |
| `tensor.nd_zeros(shape, dtype)` | Zeros. | `tensor.nd_to_list(tensor.nd_zeros([2], "i32"))` -> `[0, 0]` |
| `tensor.nd_ones(shape, dtype)` | Ones. | `tensor.nd_to_list(tensor.nd_ones([2], "f64"))` -> `[1.0, 1.0]` |
| `tensor.nd_from_list(shape, dtype, values)` | A tensor from a flat list, the last dimension varying fastest. Raises if the count does not fit the shape. | `tensor.nd_to_list(tensor.nd_from_list([2], "i64", [3, 4]))` -> `[3, 4]` |
| `tensor.nd_shape(t)` | The shape as a list. | `tensor.nd_shape(tensor.nd_zeros([2, 3], "f32"))` -> `[2, 3]` |
| `tensor.nd_ndim(t)` | The number of dimensions. | `tensor.nd_ndim(tensor.nd_zeros([2, 3], "f32"))` -> `2` |
| `tensor.nd_dtype(t)` | The type name. | `tensor.nd_dtype(tensor.nd_zeros([1], "bf16"))` -> `bf16` |
| `tensor.nd_numel(t)` | The number of elements. | `tensor.nd_numel(tensor.nd_zeros([2, 3], "f32"))` -> `6` |
| `tensor.nd_to_list(t)` | The elements as a flat list: ints for the int types, floats otherwise. | `tensor.nd_to_list(tensor.nd_ones([1], "i32"))` -> `[1]` |
| `tensor.nd_free(t)` | Releases the tensor. | |
| `tensor.nd_reshape(t, shape)` | The same elements in another shape of the same size. | `tensor.nd_shape(tensor.nd_reshape(tensor.nd_ones([2, 3], "f32"), [6]))` -> `[6]` |
| `tensor.nd_transpose(t, axes)` | The dimensions in the order `axes`, a list with each dimension once. | `tensor.nd_shape(tensor.nd_transpose(tensor.nd_ones([2, 3], "f32"), [1, 0]))` -> `[3, 2]` |
| `tensor.nd_slice(t, dim, start, end)` | The part from `start` to `end - 1` along one dimension. The bounds are cut to the size. | `tensor.nd_shape(tensor.nd_slice(tensor.nd_ones([4, 2], "f32"), 0, 1, 3))` -> `[2, 2]` |
| `tensor.nd_cast(t, dtype)` | The elements as another type. | `tensor.nd_dtype(tensor.nd_cast(tensor.nd_ones([1], "f32"), "i32"))` -> `i32` |
| `tensor.nd_add(a, b)` | Sums, element by element. Shapes broadcast: a dimension of size 1, or a missing one in front, is repeated. | `tensor.nd_to_list(tensor.nd_add(tensor.nd_ones([2], "f32"), tensor.nd_ones([1], "f32")))` -> `[2.0, 2.0]` |
| `tensor.nd_sub(a, b)` | Differences, with broadcasting. | `tensor.nd_to_list(tensor.nd_sub(tensor.nd_ones([1], "f32"), tensor.nd_ones([1], "f32")))` -> `[0.0]` |
| `tensor.nd_mul(a, b)` | Products, with broadcasting. | `tensor.nd_to_list(tensor.nd_mul(tensor.nd_ones([1], "i32"), tensor.nd_ones([1], "i32")))` -> `[1]` |
| `tensor.nd_div(a, b)` | Quotients, with broadcasting. | `tensor.nd_to_list(tensor.nd_div(tensor.nd_ones([1], "f32"), tensor.nd_ones([1], "f32")))` -> `[1.0]` |
| `tensor.nd_exp(t)` | e to the power of each element. | `tensor.nd_to_list(tensor.nd_exp(tensor.nd_zeros([1], "f32")))` -> `[1.0]` |
| `tensor.nd_log(t)` | The natural logarithm of each element. | `tensor.nd_to_list(tensor.nd_log(tensor.nd_ones([1], "f32")))` -> `[0.0]` |
| `tensor.nd_relu(t)` | Each element, or 0 where it is below 0. | `tensor.nd_to_list(tensor.nd_relu(tensor.nd_from_list([2], "f32", [-1, 2])))` -> `[0.0, 2.0]` |
| `tensor.nd_softmax(t)` | Softmax along the last dimension. | `tensor.nd_to_list(tensor.nd_softmax(tensor.nd_zeros([2], "f32")))` -> `[0.5, 0.5]` |
| `tensor.nd_sum(t)` | The sum of all elements, as an N-D tensor. | `tensor.nd_to_list(tensor.nd_sum(tensor.nd_ones([2, 2], "f32")))` -> `[4.0]` |
| `tensor.nd_mean(t)` | The average, as an N-D tensor. | `tensor.nd_to_list(tensor.nd_mean(tensor.nd_ones([2, 2], "f32")))` -> `[1.0]` |
| `tensor.nd_matmul(a, b)` | The matrix product over the last two dimensions; both need at least two. | `tensor.nd_shape(tensor.nd_matmul(tensor.nd_ones([2, 3], "f32"), tensor.nd_ones([3, 4], "f32")))` -> `[2, 4]` |
| `tensor.nd_set_requires_grad(t, flag)` | Says whether `nd_backward` computes a gradient for this tensor. Set it before the tensor is used. | |
| `tensor.nd_requires_grad(t)` | Whether it does. Results of such tensors do too. | `tensor.nd_requires_grad(tensor.nd_ones([1], "f32"))` -> `false` |
| `tensor.nd_backward(loss)` | Computes the gradients of the tensors that `loss` was made from. Raises if one of them is freed, so free them afterwards. | |
| `tensor.nd_grad(t)` | The gradient as a new tensor, or `nil` if there is none. | `tensor.nd_grad(tensor.nd_ones([1], "f32"))` -> `nil` |
| `tensor.nd_zero_grad(t)` | Forgets the gradient. Call it between training steps. | |

## gpu

NVIDIA GPUs through CUDA, in native programs. The interpreter and the VM have no GPU: there `available` is `false` and the other functions do nothing and give `false`, `0` or an empty value. A native program without the driver or without a GPU behaves the same way, so check `available` first. `gpu.last_error` says why a call failed. A *buffer* is a handle for memory on the GPU, a *host address* is memory of the program, and sizes are in bytes.

| Function | What it does | Example |
| --- | --- | --- |
| `gpu.available()` | Whether a GPU and its driver can be used. | |
| `gpu.device_count()` | The number of GPUs. | |
| `gpu.device_name(id)` | The name of a GPU, counted from 0. | |
| `gpu.init(id)` | Makes a GPU the current one. Returns whether it worked. | |
| `gpu.set_device(id)` | The same as `init`. | |
| `gpu.alloc(size)` | A new buffer, or `0`. | |
| `gpu.alloc_managed(size)` | A buffer of managed memory, which the program and the GPU can both address, or `0`. | |
| `gpu.free(buffer)` | Releases a buffer. | |
| `gpu.buf_ptr(buffer)` | The address of a buffer on the device, or `0`. | |
| `gpu.copy_h2d(buffer, host_address, size)` | Copies from the program to the GPU. Returns whether it worked. | |
| `gpu.copy_d2h(host_address, buffer, size)` | Copies from the GPU to the program. | |
| `gpu.memset(buffer, byte, size)` | Fills a buffer with a byte. | |
| `gpu.arg_clear()` | Empties the argument list of the next launch. | |
| `gpu.arg_buf(buffer)` | Adds a buffer to the arguments. | |
| `gpu.arg_i32(value)` | Adds a 32-bit int. | |
| `gpu.arg_i64(value)` | Adds a 64-bit int. | |
| `gpu.arg_f32(value)` | Adds a 32-bit float. | |
| `gpu.arg_f64(value)` | Adds a 64-bit float. | |
| `gpu.launch(kernel, grid_x, grid_y, grid_z, block_x, block_y, block_z)` | Starts the kernel with this name with the collected arguments, on a grid of blocks of threads. Returns whether it started. | |
| `gpu.set_shared_mem(size)` | The dynamic shared memory of each block for later launches. | |
| `gpu.sync()` | Waits until the GPU has finished. | |
| `gpu.load_ptx(ptx)` | Loads PTX text as a module and returns its handle, or `0`. | |
| `gpu.set_module(module)` | Makes later launches look for kernels in this module; `0` for the program's own. | |
| `gpu.unload_module(module)` | Releases a loaded module. | |
| `gpu.alloc_pinned(size)` | Memory of the program that does not move, for fast copies. Returns its host address. | |
| `gpu.free_pinned(host_address)` | Releases it. | |
| `gpu.copy_h2d_async(buffer, host_address, size)` | Like `copy_h2d`, without waiting, on the current stream. | |
| `gpu.copy_d2h_async(host_address, buffer, size)` | Like `copy_d2h`, without waiting. | |
| `gpu.copy_d2d_async(to_buffer, from_buffer, size)` | Copies between buffers, without waiting. | |
| `gpu.stream_create()` | A new stream, an ordered queue of work. | |
| `gpu.set_stream(stream)` | Puts later launches and copies on this stream; `0` for the default. | |
| `gpu.stream_sync(stream)` | Waits for the work of a stream. | |
| `gpu.stream_destroy(stream)` | Releases a stream. | |
| `gpu.event_create()` | A new event, a mark in a stream. | |
| `gpu.event_record(event)` | Puts the mark at the end of the current stream. | |
| `gpu.event_sync(event)` | Waits until the work before the mark is done. | |
| `gpu.event_elapsed_ms(start, end)` | The milliseconds between two recorded events. | |
| `gpu.event_destroy(event)` | Releases an event. | |
| `gpu.graph_begin()` | Starts to record work on a stream into a graph. | |
| `gpu.graph_end()` | Ends the recording and returns the graph, or `0`. | |
| `gpu.graph_launch(graph)` | Runs the recorded work again. | |
| `gpu.graph_destroy(graph)` | Releases a graph. | |
| `gpu.last_error()` | The message of the last CUDA call that failed, or `""`. | |

## csv

Written in Lumen, so it is the same on every engine. See [the standard library](stdlib.md#the-csv-module-import-csv). `delimiter` is one character, and a text argument that is not a string raises.

| Function | What it does | Example |
| --- | --- | --- |
| `csv.parse(text, delimiter = ",")` | A list of rows, each a list of strings. Raises for a quoted field without its closing quote. | `csv.parse("a,b\n1,2")` -> `[["a", "b"], ["1", "2"]]` |
| `csv.parse_records(text, delimiter = ",")` | One map for each row, keyed by the first row. A short row gets `""` for its missing fields, extra fields are dropped and blank lines skipped. | `csv.parse_records("n\n1")` -> `[{"n": "1"}]` |
| `csv.stringify(rows, delimiter = ",")` | The text for a list of rows, with quotes only where a field needs them. `nil` writes an empty field. | `csv.stringify([["a", "b c"]]).trim()` -> `a,b c` |
| `csv.stringify_records(records, fields, delimiter = ",")` | A header line of `fields`, then one line for each map. A missing key writes an empty field. | `csv.stringify_records([{"n": 1}], ["n"]).split("\n")` -> `["n", "1"]` |

## toml

[TOML](https://toml.io) 1.0, written in Lumen. See [the standard library](stdlib.md#the-toml-module-import-toml).

| Function | What it does | Example |
| --- | --- | --- |
| `toml.parse(text)` | The document as a map; tables become maps and arrays lists. A date or time stays the text of the file. Raises with the line of a mistake. | `toml.parse("a = 1")` -> `{"a": 1}` |
| `toml.stringify(table)` | The TOML text of a map, with plain values before tables. Raises for `nil`, functions and structs. | `toml.stringify({"port": 80}).trim()` -> `port = 80` |
