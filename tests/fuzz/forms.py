"""Programs that put every documented form inside every other one (TEST-25).

A form is a template with typed holes. An expression template has a precedence,
and a hole says the lowest one that it takes: a form that binds weaker gets
parentheses, as a person would write them. `pairs()` lists each form in each
hole that its type fits, in each kind of function, and `Forms(seed)` nests them
at random. The programs are valid: a compiler that refuses one is wrong.

`layout(text, seed)` writes a program in another way (indentation, comments,
blank lines, line ends, breaks inside brackets) that means the same.
"""
import random
import re

# Precedence, from docs/syntax/values.md.
TERNARY, PIPE, NIL, OR, AND, NOT, EQ, CMP, RANGE, BOR, XOR, BAND, SHIFT, ADD, MUL, UNARY, POW, POST, ATOM = range(19)

# <i14> is a hole for an int that binds at least as strong as 14, <i> takes
# any. <i:q> can also use the int `q`.
EXPRESSIONS = {
    "i": [
        (ATOM, "n"), (ATOM, "k"), (ATOM, "7"), (UNARY, "-3"), (ATOM, "0x1F"), (ATOM, "0b101"), (ATOM, "1_000"),
        (ADD, "<i13> + <i14>"), (ADD, "<i13> - <i14>"), (MUL, "<i14> * <i15>"), (MUL, "<i14> / 3"), (MUL, "<i14> % 7"),
        (MUL, "10 / <i15>"), (UNARY, "-<i15>"), (UNARY, "~<i15>"), (POW, "<i17> ** 2"), (BOR, "<i9> | <i10>"),
        (XOR, "<i10> ^ <i11>"), (BAND, "<i11> & <i12>"), (SHIFT, "<i12> << 2"), (SHIFT, "<i12> >> 1"),
        (ATOM, "(<i>)"), (TERNARY, "<i1> if <b1> else <i>"), (NIL, "maybe(<b>) ?? <i3>"), (PIPE, "<i2> |> add(1, _)"),
        (POST, "len(<L>)"), (POST, "len(<s>)"), (POST, "<L17>.len()"), (POST, "<L17>[0]"), (POST, "<L17>[<i>]"),
        (POST, '<M17>["a"]'), (POST, '<M17>.get("zz", <i>)'), (POST, "<P17>.x"), (POST, "<P17>.shifted(<i>).y"),
        (POST, "add(<i>, <i>)"), (POST, "power(<i>)"), (POST, "power(<i>, 2)"), (POST, "<C17>(<i>)"),
        (POST, "sum(<L>)"), (POST, "min(<i>, <i>)"), (POST, "max(<i>, 3)"), (POST, "abs(<i>)"), (POST, "int(<f>)"),
        (POST, '<s17>.find("a")'), (POST, "[<i>, <i>][1]"), (POST, '{"k": <i>}["k"]'), (POST, "P(<i>, 2).norm()"),
        (POST, "area(<E>)"), (POST, "ident(<i>)"), (POST, "(fn(q) = <i:q>)(<i>)"),
        (POST, "add(b=<i>, a=<i>)"), (POST, "power(<i>, exp=2)"), (POST, "total(<i>, <i>, <i>)"), (POST, "total(*<L>)"),
        (POST, "sum(<i:q> for q in <L1>)"), (POST, "ord(<s17>[0:1] + \"z\")"), (POST, "LIMIT"), (POST, "W().n"),
        (POST, "W(<i>).n"), (POST, "W(call=<C>).call(<i>)"), (POST, "(V(<i>) + V(<i>)).v"), (POST, "V(<i>)[<i>]"),
        (POST, "first((<i>, <s>))"), (POST, "(<i>, <s>)[0]"), (POST, "maybe_p(<b>)?.x ?? <i17>"), (POST, "len(<M>)"),
        (POST, "<L17>.reduce(fn(a, b) = a + b, <i>)"), (POST, "int(\"12\")"), (POST, "(<f>) as int"), (POST, "larger[int](<i>, <i>)"),
        (POST, "V(<i>).double()"), (POST, "len(<L17>[::2])"), (ATOM, "(\n    <i13>\n    + 1\n)"),
        (POST, "add(\n    <i>,\n    <i>,\n)"), (POST, "math.wrapping_mul(<i>, <i>)"),
        (POST, "(fn(q: int) -> int = <i:q>)(<i>)"), (POST, "PRIMES[1]"),
        (POST, '{(<i>, "a"): <i>}.get((<i>, "a"), 0)'), (POST, "sum([a + b * c for a, (b, c) in [(<i>, (<i>, 2))]])"),
        (POST, "Q(inner=<P>).inner.x"), (POST, "SIZES[\"big\"]"),
    ],
    "f": [
        (ATOM, "x"), (ATOM, "1.5"), (ATOM, "2e-1"), (ADD, "<f13> + <f14>"), (ADD, "<f13> - <i14>"), (MUL, "<f14> * <f15>"),
        (MUL, "<f14> / 4"), (UNARY, "-<f15>"), (POST, "float(<i>)"), (POST, "math.sqrt(abs(<f>))"),
        (TERNARY, "<f1> if <b1> else <f>"),
    ],
    "b": [
        (ATOM, "ok"), (ATOM, "true"), (ATOM, "false"), (CMP, "<i8> < <i8>"), (CMP, "<i8> >= <i8>"), (EQ, "<i7> == <i7>"),
        (EQ, "<s7> != <s7>"), (OR, "<b3> or <b4>"), (AND, "<b4> and <b5>"), (NOT, "not <b5>"), (CMP, "<i8> in <L8>"),
        (CMP, "<i8> not in <L8>"), (CMP, '"a" in <M8>'), (CMP, "<s8> in <s8>"), (CMP, "<f8> <= <f8>"),
        (POST, '<s17>.starts_with("a")'), (TERNARY, "<b1> if <b1> else <b>"), (EQ, "maybe(<b>) == nil"),
        (EQ, "<P7>.x == <i7>"), (POST, "<L17>.contains(<i>)"),
        (CMP, "0 < <i8> <= <i8>"), (EQ, "<L7> == <L7>"), (EQ, "<M7> != <M7>"), (CMP, "<L8> < <L8>"), (POST, "<s17>.isalpha()"),
        (POST, "any([<b:q> for q in <L1>])"), (POST, "all(<b:q> for q in <L1>)"), (EQ, "<E7> == <E7>"),
        (EQ, "type(<P>) == \"P\""), (CMP, "V(<i>) < V(<i>)"),
    ],
    "s": [
        (ATOM, "s"), (ATOM, '"ab"'), (ATOM, "'cd'"), (ATOM, 'r"a\\b"'), (ATOM, '"t\\tq\\"# {"'), (ATOM, '"""tri "q" """'),
        (ADD, "<s13> + <s14>"), (POST, "str(<i>)"), (POST, "str(<b>)"), (POST, "<s17>.upper()"), (POST, "<s17>[0:2]"),
        (POST, "<s17>[:<i>]"), (POST, '"-".join(<S>)'), (POST, "chr(65 + abs(<i>) % 20)"), (POST, '"xy".repeat(2)'),
        (ATOM, 'f"{<i>}:{<s>}"'), (ATOM, 'f"{<f>:.2f}|{<i>:>5}|{{}}"'), (ATOM, "f'{<b>} {<L>}'"),
        (TERNARY, "<s1> if <b1> else <s>"), (POST, "type(<i>)"),
        (ATOM, "f\"{n=} { <M>}\""), (MUL, "\"ab\" * 3"), (ATOM, "\"\\x41\\u00e9\""),
        (POST, "<s17>[::-1]"), (POST, "<s17>.replace(<s>, \"_\")"), (POST, "str(<E>)"), (POST, "str(<L>)"), (POST, "json.stringify(<L>)"),
        (POST, "V(<i>).name()"), (ATOM, "\"é😀ş\""), (ATOM, "f\"{<s>:<8}|{<i>:04}|{<i>:x}\""),
    ],
    "L": [
        (ATOM, "xs"), (ATOM, "[]"), (ATOM, "[<i>, <i>]"), (ATOM, "[<i>, <i>,]"), (ATOM, "[<i:q> for q in <L1>]"),
        (ATOM, "[q + 1 for q in <L1> if <b2:q>]"), (ATOM, "[<i:q> for q in 0..4]"), (ATOM, "[a * b for a in [1, 2] for b in <L1>]"),
        (POST, "<L17>.map(<C>)"), (POST, "<L17>.filter(fn(q) = <b:q>)"), (POST, "<L17>[1:]"), (POST, "<L17>[:<i>]"),
        (POST, "<L17>[-2:]"), (POST, "<L17>.copy()"), (POST, "sorted(<L>)"), (POST, "count(abs(<i>) % 4).collect()"),
        (TERNARY, "<L1> if <b1> else <L>"), (POST, "<M17>.values()"), (POST, "ident(<L>)"),
        (ADD, "<L13> + <L14>"), (MUL, "[<i>] * 3"), (POST, "<L17>[::-1]"), (POST, "<L17>[0:4:2]"), (POST, "sorted(<L>, reverse=true)"),
        (POST, "sorted(<L>, key=fn(q) = -q)"), (POST, "[(<i>, 1), (0, <i>)].map(fn(t) = t[0])"), (ATOM, "[\n    <i>,\n    <i>,\n]"),
        (ATOM, "[a + b for a, b in [(1, 2), (3, <i>)]]"), (POST, "reversed(<L>)"),
        (POST, "rest(<i>, <i>, <i>)"),
    ],
    "S": [
        (ATOM, '["a", <s>]'), (POST, '"p,q".split(",")'), (POST, "<M17>.keys()"), (ATOM, "[str(q) for q in <L1>]"),
        (ATOM, "[c for c in <s1>]"),
    ],
    "M": [
        (ATOM, "m"), (ATOM, '{"a": <i>, "b": <i>}'), (ATOM, '{"a": <i>}'), (ATOM, "{str(q): <i:q> for q in <L1>}"), (ATOM, '{\n    "a": <i>,\n    "b": <i>,\n}'), (ATOM, "{a: b for a, b in <M1>.items()}"),
        (POST, "<M17>.copy()"), (TERNARY, "<M1> if <b1> else <M>"),
    ],
    "P": [(ATOM, "p"), (POST, "P(<i>, <i>)"), (POST, "P(x: <i>, y: <i>)"), (POST, "P(y=<i>, x=<i>)"), (POST, "<P17>.shifted(<i>)")],
    "C": [(ATOM, "add1"), (ATOM, "f"), (TERNARY, "fn(q) = <i:q>"), (POST, "adder(<i>)"), (POST, "W(call=<C>).call"), (POST, "twice(<C>)"), (TERNARY, "<C1> if <b1> else <C>")],
    "E": [(POST, "Shape.Dot"), (POST, "Shape.Box(<i>, <i>)"), (TERNARY, "<E1> if <b1> else <E>")],
}

# A line with BLOCK is replaced by statements. `$a` is a new name. The words in
# front say where a statement may stand: loop, returns, yields, awaits.
STATEMENTS = [
    ("", ["print(<i>)"]), ("", ["print(<f>)"]), ("", ["print(<b>)"]), ("", ["print(<s>, <L>)"]), ("", ["print(<M>)"]),
    ("", ["print(<P>)"]), ("", ["print(<S>)"]),
    ("", ["let $a = <i>", "print($a)"]), ("", ["let $a: int = <i>", "print($a + 1)"]), ("", ["let $a: str = <s>", "print($a)"]),
    ("", ["let $a: list = <L>", "print($a)"]), ("", ["let $a, $b = [<i>, <s>]", "print($a, $b)"]),
    ("", ["n = <i>"]), ("", ["n += <i>"]), ("", ["k -= <i>"]), ("", ["n *= 3"]), ("", ["x = <f>"]), ("", ["ok = <b>"]),
    ("", ["s = (<s>)[0:40]"]), ("", ["xs = <L>"]), ("", ["m = <M>"]), ("", ["p = <P>"]), ("", ["f = <C>"]),
    ("", ["xs.push(<i>)"]), ("", ["xs[0] = <i>"]), ("", ["xs[0] += <i>"]), ("", ['m["a"] = <i>']), ("", ['m["a"] += <i>']),
    ("", ["p.x = <i>"]), ("", ["p.y -= <i>"]), ("", ["pass"]), ("", ["assert(<b1> or true)"]), ("", ["add(<i>, <i>)"]),
    ("", ["let $a = 1; print($a)"]),
    ("", ["let $a, $b = <i>, <i>", "$a, $b = $b, $a", "print($a, $b)"]), ("", ["let $a, *$b = <L> + [1]", "print($a, $b)"]),
    ("", ["n, k = k, <i>"]), ("", ["xs[0], xs[1] = xs[1], <i>"]), ("", ["let $a: list[int] = <L>", "print($a)"]),
    ("", ["let $a: int? = <i>", "print($a ?? 0)"]), ("", ["const $a = 3", "print($a)"]), ("", ["let $a: map[str, int] = <M>", "print($a)"]),
    ("", ["if <b>: n += 1"]), ("", ["if <b>: n += 1", "else: k += 1"]), ("", ["for $a in <L>: n += 1"]),
    ("", ["if <b>:", "    BLOCK", "else if <b>:", "    BLOCK"]),
    ("", ["match <i>:", "    case LIMIT: print(1)", "    case 1 | 2: print(2)", "    case $a: print($a)"]),
    ("", ["try: print(<i>)", "catch $a: print($a)"]), ("", ["try:", "    raise Fault(<i>)", "catch $a:", "    print(type($a), $a.code)"]),
    ("", ["assert(<b1> or true, <s>)"]), ("", ["for $a, $b in zip(<L>, <S>):", "    BLOCK loop", "    print($a, $b)"]),
    ("", ["for $a in range(3, -1, -1):", "    BLOCK loop"]),
    ("", ["for $a, $b in [(1, <i>)]:", "    print($a, $b)"]),
    ("", ["print(sorted((<M>).items()))"]), ("", ["print(", "    <i>,", "    <s>,", ")"]),
    ("", ["let $a = [fn():", "    BLOCK returns", "    return <i>", "][0]", "print($a())"]),
    ("", ["print(apply(fn(q):", "    BLOCK returns", "    return <i:q>", ", <i>))"]),
    ("", ["let ($a, $b), $c = (<i>, <s>), <i>", "print($a, $b, $c)"]),
    ("", ["for $a, ($b, $c) in enumerate([(<i>, <s>)]):", "    BLOCK loop", "    print($a, $b, $c)"]),
    ("", ["let $a = {}", "$a[(<i>, <s>)] = <i>", "$a[<L>] = 1", "print(len($a), <L> in $a)"]),
    ("", ["match <L>:", "    case []: print(0)", "    case [$a]: print($a)", "    case [LIMIT, *$b]: print($b)",
          "    case [$a, *$b] if <b>:", "        BLOCK", "        print($a, $b)", "    case _: pass"]),
    ("", ["match (<i>, <s>):", "    case [1 | 2 | 3, $a]: print($a)", "    case [$a, $b]:", "        BLOCK", "        print($a, $b)"]),
    ("", ["match <L>:", "    case [_, [$a, _], *_]: print($a)", "    case [$a, *_]: print($a)", "    case _:", "        BLOCK"]),
    ("", ["let $a = fn(q: int, z: str) -> str = z + str(q)", "print($a(<i>, <s>))"]),
    ("", ["fn $a(q, z=<i>):", "    BLOCK returns", "    return q + z", "print($a(<i>), $a(<i>, z=2))"]),
    ("", ["match <i>:", "    case 1 | 2 if <b>: print(1)", "    case $a if <b>: print($a)", "    case _: pass"]),
    ("", ["let $a = fn(q: int) -> int:", "    BLOCK returns", "    return <i:q>", "print($a(<i>))"]),
    ("", ["if <b>:", "    BLOCK"]),
    ("", ["if <b>:", "    BLOCK", "else:", "    BLOCK"]),
    ("", ["if <b>:", "    BLOCK", "elif <b>:", "    BLOCK", "elif <b>:", "    BLOCK", "else:", "    BLOCK"]),
    ("", ["let $a = 0", "while $a < 3 and (<b>):", "    $a += 1", "    BLOCK loop"]),
    ("", ["let $a = 0", "while true:", "    $a += 1", "    if $a > 2:", "        break", "    BLOCK loop"]),
    ("", ["for $a in 0..3:", "    BLOCK loop", "    n += $a"]),
    ("", ["for $a in 3..0:", "    BLOCK loop"]),
    ("", ["for $a in range(0, 6, 2):", "    BLOCK loop", "    print($a)"]),
    ("", ["for $a in (<L>)[:3]:", "    BLOCK loop", "    print($a)"]),
    ("", ["for $a, $b in (<L>)[:3].enumerate():", "    BLOCK loop", "    print($a, $b)"]),
    ("", ["for $a, $b in (<M>).items():", "    BLOCK loop", "    print($a, $b)"]),
    ("", ["for $a in (<s>)[:3]:", "    BLOCK loop", "    print($a)"]),
    ("", ["for $a in count(3):", "    BLOCK loop", "    print($a)"]),
    ("", ["match <i>:", "    case 1:", "        BLOCK", "    case 2, 7:", "        BLOCK", "    case $a if $a > 5:", "        BLOCK",
          "    case _:", "        BLOCK"]),
    ("", ["match <s>:", '    case "ab": print("one")', '    case _: print("other")']),
    ("", ["match <E>:", "    case Shape.Dot:", "        BLOCK", "    case Shape.Box($a, $b) if $a > 3:", "        print($b)",
          "    case Shape.Box(_, _):", "        BLOCK"]),
    ("", ["try:", "    BLOCK", "catch $a:", "    print($a)", "    BLOCK"]),
    ("", ["try:", "    BLOCK", "finally:", "    BLOCK"]),
    ("", ["try:", "    BLOCK", "    raise <s>", "catch $a:", "    print($a)", "finally:", "    BLOCK"]),
    ("", ["if <b>:", "    raise <s>"]),
    ("", ["let $a = fn(q):", "    BLOCK returns", "    return <i:q>", "print($a(<i>))"]),
    ("", ["let $a = fn():", "    n += 1", "    return n", "$a()"]),
    ("", ["fn $a(q):", "    let k = q", "    OWN", "    return <i:q>", "print($a(<i>))"]),
    ("", ["unsafe:", "    BLOCK"]),
    ("loop", ["break"]), ("loop", ["continue"]), ("loop", ["if <b>:", "    continue"]), ("loop", ["if <b>:", "    break"]),
    ("returns", ["return <i>"]), ("returns", ["if <b>:", "    return <i>"]),
    ("function", ["defer print(<s>)"]), ("function", ["errdefer print(<i>)"]),
    ("yields", ["yield <i>"]), ("yields", ["for $a in 0..2:", "    yield $a + <i>"]), ("awaits", ["n = await later(<i>)"]),
    ("awaits", ["print(await async.gather([later(<i>), later(2)]))"]),
]

HEADER = """import async
import json
import math

const LIMIT = 7
const PRIMES = [2, 3, 5]
const SIZES = {"small": 1, "big": LIMIT * 2}

struct P:
    x: int
    y: int

impl P:
    fn shifted(self, d):
        return P(self.x + d, self.y - d)
    fn norm(self) = self.x * 2 + self.y

enum Shape:
    Dot
    Box(w: int, h: int)

fn area(e):
    match e:
        case Shape.Dot: return 0
        case Shape.Box(w, h): return w + h

struct W:
    n: int = 3
    call: any = nil

struct Q:
    n: int = 1
    inner: P = P(1, 2)

struct Fault:
    code: int

trait Named:
    fn name(self) -> str: return "named"

struct V:
    v: int

impl Named for V:
    fn double(self) = self.v * 2

impl V:
    fn __add__(self, other): return V(self.v + other.v)
    fn __lt__(self, other): return self.v < other.v
    fn __getitem__(self, i): return self.v * 10 + i

fn larger[T](a: T, b: T) -> T: return a if a > b else b
fn total(*all):
    let t = 0
    for one in all: t += one
    return t
fn rest(a, *more): return more
fn first(t): return t[0]
fn maybe_p(yes): return P(1, 2) if yes else nil
fn twice(g): return fn(a) = g(g(a))
fn apply(g, a): return g(a)
fn add(a, b): return a + b
fn add1(a) = a + 1
fn ident(a): return a
fn adder(a): return fn(b) = a + b
fn maybe(yes):
    return 5 if yes else nil

fn power(base, exp=3):
    let r = 1
    for _ in 0..exp:
        r = r * (base % 100)
    return r

fn count(n):
    let i = 0
    while i < n:
        yield i
        i += 1

async fn later(a):
    await async.yield_now()
    return a
"""
LOCALS = """let n = 4
let k = 9
let x = 2.5
let ok = true
let s = "abc"
let xs = [5, 1, 3]
let m = {"a": 1, "b": 2}
let p = P(1, 2)
let f = fn(q) = q * 2""".split("\n")
SHOW = "print(n, k, x, ok, s, xs, m, p, f(3))"

# kind: what a statement may do there, the head, the end, and the call.
KINDS = {
    "function": ("function returns", ["fn case_@():"], ["return n"], "print(case_@())"),
    "typed": ("function returns", ["fn case_@(z: int = 3) -> int:"], ["return n + z"], "print(case_@())"),
    "method": ("function returns", ["struct T@:", "    v: int", "impl T@:", "    fn run(self, z):"], ["return n + self.v"],
               "print(T@(1).run(2))"),
    "closure": ("returns", ["fn case_@():", "    let c = fn(z):"], ["return n"], "case_@()"),
    "generator": ("yields", ["fn case_@():"], ["yield n"], "print(case_@().collect())"),
    "async": ("function returns awaits", ["async fn case_@():"], ["return n"], "print(await case_@())"),
}

HOLE = re.compile(r"<([ifbsLSMPCE])(\d*)(?::(\w))?>")


def holes():
    """(where, type, template index, hole index) for each hole of each form."""
    for kind, forms in EXPRESSIONS.items():
        for at, (_, text) in enumerate(forms):
            for h, hole in enumerate(HOLE.finditer(text)):
                yield kind, at, h, hole[1]
    for at, (_, lines) in enumerate(STATEMENTS):
        for h, hole in enumerate(HOLE.finditer("\n".join(lines))):
            yield "statement", at, h, hole[1]


class Forms:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.names = 0

    # An expression of `kind` that binds at least as strong as `least`.
    # `plan` fixes the forms of the outermost holes: {hole: (precedence, text)}.
    def fill(self, text, depth, names=(), plan=None):
        at = -1

        def one(hole):
            nonlocal at
            at += 1
            kind, least, extra = hole[1], int(hole[2] or 0), names + ((hole[3],) if hole[3] else ())
            chosen = plan.get(at) if plan else None
            made = self.expression(kind, least, depth - 1, extra, chosen)
            # `{{` in an f-string is a brace of the text.
            return " " + made if made[0] == "{" and text[:hole.start()].endswith("{") else made

        return HOLE.sub(one, text)

    def expression(self, kind, least=0, depth=0, names=(), chosen=None):
        forms = EXPRESSIONS[kind]
        if chosen is None and depth <= 0:
            simple = [form for form in forms if not HOLE.search(form[1])] or [forms[0]]
            chosen = self.r.choice(simple)
            if kind == "i" and names and self.r.random() < 0.6:
                chosen = (ATOM, self.r.choice(names))
        precedence, text = chosen or self.r.choice(forms)
        text = self.fill(text, depth, names)
        return f"({text})" if precedence < least else text

    def fresh(self, lines):
        new = {}

        def name(match):
            if match[0] not in new:
                self.names += 1
                new[match[0]] = f"v{self.names}"
            return new[match[0]]

        return [re.sub(r"\$[abc]\b", name, line) for line in lines]

    def allowed(self, may):
        return [s for s in STATEMENTS if set(s[0].split()) <= may]

    def statement(self, may, depth, chosen=None, plan=None, block=None):
        """The lines of one statement. `block` goes into the block number `block[0]`."""
        _, lines = chosen or self.r.choice(self.allowed(may) if depth > 0 else
                                           [s for s in self.allowed(may) if not any("BLOCK" in line for line in s[1])])
        text = self.fill("\n".join(self.fresh(lines)), 2 if depth > 0 else 1, plan=plan)
        out, blocks = [], 0
        for line in text.split("\n"):
            body = line.strip().split(" ")
            indent = line[:len(line) - len(line.lstrip())]
            if body[0] == "OWN":     # a function of its own: other variables, no loop
                inner = self.block({"function", "returns"} | (may & {"awaits"} and set()), depth - 1)
                out += [indent + one for one in LOCALS[:1] + LOCALS[2:] + inner]
            elif body[0] == "BLOCK":
                inside = may | {"loop"} if "loop" in body else may
                if "returns" in body:   # a closure
                    inside = {"returns"}
                lines = block[1] if block and blocks == block[0] else self.block(inside, depth - 1)
                out += [indent + one for one in lines]
                blocks += 1
            else:
                out.append(line)
        return out

    def block(self, may, depth):
        out = []
        for _ in range(self.r.choice((1, 1, 2, 3)) if depth > 0 else 1):
            out += self.statement(may, depth)
            if out[-1].split(" ")[0] in ("break", "continue", "return", "raise"):
                break
        return out

    def case(self, number, body=None, kind=None):
        """(definition, call) of one function with the statements `body(may)`."""
        kind = kind or self.r.choice(list(KINDS))
        may, head, end, call = KINDS[kind]
        may = set(may.split())
        lines = body(may) if body else [line for _ in range(self.r.randint(1, 3)) for line in self.statement(may, 3)]
        indent = " " * (len(head[-1]) - len(head[-1].lstrip()) + 4)
        text = head + [indent + line for line in LOCALS + lines + [SHOW] + end]
        if kind == "closure":
            text += ["    print(c(1))"]
        return "\n".join(text).replace("@", str(number)), call.replace("@", str(number))


def pairs():
    """A function `body(forms, may)` and the words it needs, for each pair of forms."""
    def expression_in_expression(outer, at, h, inner):
        def body(forms, may):
            precedence, text = EXPRESSIONS[outer][at]
            filled = forms.fill(text, 1, plan={h: inner})
            return [f"print(({filled})(4))" if outer == "C" else f"print({filled})"]
        return body

    def expression_in_statement(at, h, inner):
        return lambda forms, may: forms.statement(may, 0, STATEMENTS[at], {h: inner})

    def statement_in_statement(at, b, inner):
        def body(forms, may):
            words = STATEMENTS[at][1]
            line = [line for line in words if "BLOCK" in line][b]
            inside = may | {"loop"} if "loop" in line else {"returns"} if "returns" in line else may
            return forms.statement(may, 1, STATEMENTS[at], None, (b, forms.statement(inside, 0, STATEMENTS[inner])))
        return body

    for where, at, h, kind in holes():
        for inner in EXPRESSIONS[kind]:
            if where == "statement":
                needs = set(STATEMENTS[at][0].split())
                if "loop" in needs:   # it stands in a loop in the pairs of statements
                    continue
                yield needs, expression_in_statement(at, h, inner)
            else:
                yield set(), expression_in_expression(where, at, h, inner)
    for at, (needs, lines) in enumerate(STATEMENTS):
        for b, line in enumerate(line for line in lines if "BLOCK" in line):
            gives = {"loop"} if "loop" in line else set()
            closure = "returns" in line
            for inner, (wants, _) in enumerate(STATEMENTS):
                wants = set(wants.split())
                if closure and wants - {"returns"}:
                    continue
                wants = set(needs.split()) | (set() if closure else wants - gives)
                if any(wants <= set(may.split()) for may, *_ in KINDS.values()):
                    yield wants, statement_in_statement(at, b, inner)


def program(cases):
    """One program that runs each case after the other."""
    main = ["async fn main():"]
    for number, (_, call) in enumerate(cases):
        main += [f'    print("case", {number})', "    try:", f"        {call}", "    catch e:", '        print("error:", e)']
    return HEADER + "\n" + "\n\n".join(text for text, _ in cases) + "\n\n" + "\n".join(main) + "\n"


# --- layout -----------------------------------------------------------------

TOKEN = re.compile(r'[rf]?"""(?:\\.|[^\\])*?"""|[rf]?"(?:\\.|[^"\\{]|\{(?:[^{}]|\{[^{}]*\})*\}|\{)*"|[rf]?\'(?:\\.|[^\'\\])*\'|\w+|\s+|\*\*|<<|>>|\|>|\?\?|\.\.|[-+*/%<>=!]=|.')
COMMENTS = ("# note", "#", "# it's \"open\" ( [ {", "# fn if: else", "#\u00a0h\u00e9llo \u201cq\u201d \U0001f642")


def layout(text, seed):
    """`text` in another layout with the same meaning, as bytes."""
    r = random.Random(seed)
    unit = r.choice(("    ", "  ", "\t", "   ", " ", "        "))
    comments, blanks, breaks, spaces = (r.random() < 0.6 for _ in range(4))
    out, inside = [], False
    for line in text.split("\n"):
        body = line.lstrip(" ")
        # A string cannot have a comment, also where its `{...}` goes over lines.
        if inside or re.search(r"f[\"'].*[(\[{]$", body):
            inside = not re.search(r"[\"']\W*$", body) if inside else True
            out.append(unit * ((len(line) - len(body)) // 4) + body)
            continue
        indent = unit * ((len(line) - len(body)) // 4)
        if not body:
            out.append(r.choice(("", "", "  ", "\t")))
            continue
        if blanks and r.random() < 0.15:
            out.append(r.choice(("", " ", "   ", "\t", unit * 3)))
        if comments and r.random() < 0.15:
            out.append(r.choice(("", indent, unit * r.randint(0, 5))) + r.choice(COMMENTS))
        # Breaks inside brackets, but not in the ones of a string.
        # A line that starts a block stays whole: the block stands to its right.
        if (breaks or spaces) and "f'" not in body and 'f"' not in body and not body.endswith(":"):
            depth, parts = 0, []
            for token in TOKEN.findall(body):
                closes = token in (")", "]", "}")
                depth -= closes
                if breaks and depth > 0 and token == "," and r.random() < 0.3:
                    tail = f"  {r.choice(COMMENTS)}" if r.random() < 0.3 else ""
                    parts.append("," + tail + "\n" + r.choice(("", indent, unit * r.randint(0, 6))))
                elif breaks and token in ("(", "[", "{") and r.random() < 0.15:
                    parts.append(token + "\n" + unit * r.randint(0, 6))
                elif breaks and closes and r.random() < 0.15:
                    parts.append("\n" + unit * r.randint(0, 6) + token)
                elif spaces and token in ("+", "*", ",") and r.random() < 0.3:
                    parts.append(token + r.choice((" ", "  ")))
                else:
                    parts.append(token)
                depth += token in ("(", "[", "{")
            body = "".join(parts)
        tail = r.choice(("", "", "", " ", "   ", "\t"))
        if comments and r.random() < 0.15:
            tail += "  " + r.choice(COMMENTS)
        out.append(indent + body + tail)
    text = "\n".join(out)
    if r.random() < 0.3:
        text = text.rstrip("\n")
    if r.random() < 0.4:
        text = text.replace("\n", "\r\n")
    return (b"\xef\xbb\xbf" if r.random() < 0.3 else b"") + text.encode("utf-8")
