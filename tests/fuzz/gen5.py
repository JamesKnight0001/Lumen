"""Value and call semantics: what a call, a copy or a shared reference keeps.

Programs mix structs with methods and nested structs, closures that update
captured variables and live in lists and maps, default arguments, recursion
with more parameters than registers, lists, maps and slices changed while
shared, payload enums, comprehensions, defer/errdefer and integers near the
64-bit bounds. Every variable keeps one type, so programs are valid, and every
function returns all of its live values, so a lost update prints a wrong value.

Loops are bounded, helpers call only functions declared before them, and
recursion counts down its first parameter, so every program terminates. No
container ever holds itself.
"""
import random

# Types: int, float, bool, str, list of int, list of str, list of float, list
# of P, map str -> int, struct P, struct Q (holds two P and a list), payload
# enum E, closure int -> int.
TYPES = ("i", "f", "b", "s", "L", "S", "F", "R", "M", "P", "Q", "E", "C")
SCALARS = ("i", "i", "f", "b", "s")
NOTES = {"i": "int", "f": "float", "b": "bool", "s": "str", "L": "list", "S": "list", "F": "list", "R": "list", "M": "map",
         "P": "P", "Q": "Q", "E": "E"}
WORDS = ("", "a", "kv", "lum", "x y", "Zed")
KEYS = ("a", "b", "c", "k")
EDGES = ("9223372036854775807", "-9223372036854775807", "140737488355327", "140737488355328",
         "-140737488355328", "-140737488355329", "4611686018427387904", "2147483648", "-2147483649")

TYPE_DECLS = """struct P:
    x: int
    y: float
    s: str
    on: bool

struct Q:
    a: P
    b: P
    n: int
    xs: list

enum E:
    A
    B(n: int)
    C(f: float, s: str)
    D(p: P, k: int)

fn check(v):
    if v % 3 == 0:
        raise f"bad {v}"
    return v
"""


# Results that do not fit in 64 bits are errors, so an operator gets numbers
# that are cut to these, or `math.wrapping_*` does the work.
BIG, SMALL = 1000003, 1009


def wrapped(a, op, b):
    name = {"+": "add", "-": "sub", "*": "mul"}[op]
    return f"math.wrapping_{name}({a}, {b})"


class Gen5:
    def __init__(self, seed):
        self.r = random.Random(seed * 7919 + 5)
        self.env = {}       # type -> names in scope
        self.funcs = []     # (name, parameter types, defaults, return type)
        self.methods = []   # (struct, name, parameter types, defaults, return type)
        self.count = 0
        self.calls = False  # whether an expression may call helpers

    def new(self, prefix):
        self.count += 1
        return f"{prefix}{self.count}"

    # Expressions

    def lit(self, t):
        r = self.r
        if t == "i":
            return r.choice(EDGES) if r.random() < 0.08 else str(r.randint(-9, 99))
        if t == "f":
            return f"{r.randint(-9, 40)}.{r.choice(['0', '5', '25', '1', '333'])}"
        if t == "b":
            return r.choice(["true", "false"])
        return f'"{r.choice(WORDS)}"'

    def small(self, d):
        """An index: small and never negative."""
        return f"abs({self.e('i', d + 1)} % 5)"

    def args(self, params, defaults, d):
        n = len(params)
        if defaults:
            n -= self.r.randint(0, defaults)
        return ", ".join(self.e(t, d + 1) for t in params[:n])

    def call(self, t, d):
        """A call that returns `t`, or None."""
        opts = []
        if self.calls and d < 3:
            opts += [(f[0], f[1], f[2]) for f in self.funcs if f[3] == t]
            for s, name, params, defaults, ret in self.methods:
                if ret == t:
                    opts += [(f"{recv}.{name}", params, defaults) for recv in self.places(s)]
        if t == "i":
            opts += [(c, ["i"], 0) for c in self.env.get("C", [])]
        if not opts:
            return None
        name, params, defaults = self.r.choice(opts)
        return f"{name}({self.args(params, defaults, d)})"

    def places(self, t):
        """Names and field paths that hold a `t`."""
        out = list(self.env.get(t, []))
        ps = list(self.env.get("P", []))
        for q in self.env.get("Q", []):
            ps += [f"{q}.a", f"{q}.b"]
            if t == "i":
                out.append(f"{q}.n")
            if t == "L":
                out.append(f"{q}.xs")
        if t == "P":
            return ps
        field = {"i": "x", "f": "y", "s": "s", "b": "on"}.get(t)
        if field:
            out += [f"{p}.{field}" for p in ps]
        return out

    def e(self, t, d=0):
        r = self.r
        names = self.places(t)
        if t in "ifbs" and (d >= 3 or r.random() < 0.15):
            return r.choice(names) if names and r.random() < 0.7 else self.lit(t)
        if names and r.random() < 0.35:
            return r.choice(names)
        if r.random() < 0.3:
            c = self.call(t, d)
            if c:
                return c
        return getattr(self, "e_" + t)(d + 1)

    def e_i(self, d):
        r = self.r
        k = r.randint(0, 11)
        if k <= 3:
            a, b, op = self.e('i', d), self.e('i', d), r.choice('+-*')
            return wrapped(a, op, b) if r.random() < 0.5 else f"(({a} % {BIG}) {op} ({b} % {SMALL}))"
        if k == 4:
            return f"({self.e('i', d)} {r.choice('%/')} {r.randint(2, 9)})"
        if k == 5:
            return f"({self.e('i', d)} {r.choice('&|^')} {self.e('i', d)})"
        if k == 6:
            return f"({self.e('i', d)} {r.choice(['<<', '>>'])} {r.randint(0, 5)})"
        if k == 7:
            return f"len({self.e(r.choice(['s', 'L', 'S', 'F', 'R', 'M']), d)})"
        if k == 8:
            return f"{self.e('M', d)}.get(\"{r.choice(KEYS)}\", {self.e('i', d)})"
        if k == 9:
            return f"({self.e('i', d)} if {self.e('b', d)} else {self.e('i', d)})"
        if k == 10:
            return f"sum([n % {BIG} for n in {self.e('L', d)}])"
        return self.lit("i")

    def e_f(self, d):
        r = self.r
        k = r.randint(0, 5)
        if k <= 1:
            return f"({self.e('f', d)} {r.choice('+-')} {self.e('f', d)})"
        if k == 2:
            return f"({self.e('f', d)} * {r.choice(['0.5', '1.5', '-0.25'])})"
        if k == 3:
            return f"({self.e('f', d)} + {self.e('i', d)} % 100)"
        if k == 4:
            return f"({self.e('f', d)} if {self.e('b', d)} else {self.e('f', d)})"
        return self.lit("f")

    def e_b(self, d):
        r = self.r
        k = r.randint(0, 6)
        if k <= 2:
            t = r.choice("iifs")
            return f"({self.e(t, d)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {self.e(t, d)})"
        if k == 3:
            return f"({self.e('b', d)} {r.choice(['and', 'or'])} {self.e('b', d)})"
        if k == 4:
            return f"(not {self.e('b', d)})"
        if k == 5:
            return f"({self.e('i', d)} in {self.e('L', d)})"
        return f"(\"{r.choice(KEYS)}\" in {self.e('M', d)})"

    def e_s(self, d):
        r = self.r
        k = r.randint(0, 6)
        if k <= 1:
            t = r.choice(TYPES[:11])
            return f"str({self.e(t, d)})[:{r.randint(3, 30)}]"
        if k == 2:
            a, b = r.choice("ifbs"), r.choice("ifbs")
            return f"f\"{{{self.fvar(a)}}}{r.choice([':', '', ' '])}{{{self.fvar(b)}}}\""
        if k == 3:
            return f"({self.e('s', d)} + {self.e('s', d)})[:{r.randint(4, 24)}]"
        if k == 4:
            return f"{self.e('s', d)}.{r.choice(['upper', 'lower'])}()"
        if k == 5:
            return f"\"-\".join({self.e('S', d)})[:{r.randint(4, 24)}]"
        return self.lit("s")

    def fvar(self, t):
        """An f-string hole without quotes or braces inside."""
        names = self.places(t)
        v = self.r.choice(names) if names else self.lit("i")
        if t in "if" and self.r.random() < 0.4:
            return f"{v}{f' % {BIG}' if t == 'i' else ''} {self.r.choice('+-')} {self.r.randint(1, 9)}"
        return v

    def e_L(self, d):
        r = self.r
        k = r.randint(0, 6)
        if k <= 1:
            return "[" + ", ".join(self.e("i", d) for _ in range(r.randint(0, 4))) + "]"
        if k == 2:
            return f"{self.e('L', d)}[{r.randint(-3, 2)}:{r.randint(-1, 5)}]"
        if k == 3:
            return f"{self.e('L', d)}.copy()"
        v = self.new("c")
        self.env.setdefault("i", []).append(v)
        src = r.choice([f"0..{r.randint(1, 6)}", f"{self.e_seq(d)}[:6]"])
        out = f"[{self.e('i', d)} for {v} in {src}"
        if k <= 5:
            out += f" if {self.e('b', d)}"
        self.env["i"].remove(v)
        return out + "]"

    def e_seq(self, d):
        # The source is evaluated before the loop variable exists, so it reads
        # only a variable declared outside.
        names = self.env.get("L", [])
        return self.r.choice(names) if names else "[3, 1, 2]"

    def e_S(self, d):
        r = self.r
        if r.random() < 0.6:
            return "[" + ", ".join(self.e("s", d) for _ in range(r.randint(1, 3))) + "]"
        v = self.new("c")
        self.env.setdefault("i", []).append(v)
        out = f"[{self.e('s', d)} for {v} in 0..{r.randint(1, 4)}]"
        self.env["i"].remove(v)
        return out

    def e_F(self, d):
        r = self.r
        if r.random() < 0.6:
            return "[" + ", ".join(self.e("f", d) for _ in range(r.randint(1, 4))) + "]"
        v = self.new("c")
        names = self.env.get("F", [])
        src = f"{r.choice(names)}[:5]" if names else "[0.5, 2.25]"
        self.env.setdefault("f", []).append(v)
        out = f"[{self.e('f', d)} for {v} in {src} if {self.e('b', d)}]"
        self.env["f"].remove(v)
        return out

    def e_R(self, d):
        if self.r.random() < 0.3:
            return f"{self.e('R', d)}[{self.r.randint(-2, 1)}:]"
        return "[" + ", ".join(self.e("P", d) for _ in range(self.r.randint(1, 3))) + "]"

    def e_M(self, d):
        r = self.r
        keys = r.sample(KEYS, r.randint(0, 3))
        return "{" + ", ".join(f'"{k}": {self.e("i", d)}' for k in keys) + "}"

    def e_P(self, d):
        fields = [("x", "i"), ("y", "f"), ("s", "s"), ("on", "b")]
        self.r.shuffle(fields)
        return "P(" + ", ".join(f"{n}: {self.e(t, d)}" for n, t in fields) + ")"

    def e_Q(self, d):
        return f"Q(a: {self.e('P', d)}, b: {self.e('P', d)}, n: {self.e('i', d)}, xs: {self.e('L', d)})"

    def e_E(self, d):
        k = self.r.randint(0, 3)
        if k == 0:
            return "E.A"
        if k == 1:
            return f"E.B({self.e('i', d)})"
        if k == 2:
            return f"E.C({self.e('f', d)}, {self.e('s', d)})"
        return f"E.D({self.e('P', d)}, {self.e('i', d)})"

    def e_C(self, d):
        v = self.new("c")
        saved, self.calls = self.calls, False
        env = self.env
        # Captures at most two variables: a native closure takes eight
        # captured and explicit values in all.
        self.env = {t: self.r.sample(env[t], 1) for t in self.r.sample(["i", "L", "P", "M"], 1) if env.get(t)}
        self.env.setdefault("i", []).append(v)
        body = self.e("i", 1)
        self.env, self.calls = env, saved
        return f"(fn({v}) = {body})"

    # Statements

    def assign(self, ind):
        r = self.r
        k = r.randint(0, 9)
        if k <= 4:
            t = r.choice(SCALARS)
            names = self.places(t)
            if not names:
                return []
            v = r.choice(names)
            if t == "i" and r.random() < 0.4:
                op, value = r.choice('+-*^'), self.e('i', 1)
                if op != "^" and r.random() < 0.5:
                    return [f"{ind}{v} = {wrapped(v, op, value)}"]
                return [f"{ind}{v} %= {BIG}", f"{ind}{v} {op}= ({value} % {SMALL})"]
            if t == "f" and r.random() < 0.4:
                return [f"{ind}{v} {r.choice(['+=', '-='])} {self.e('f', 1)}"]
            return [f"{ind}{v} = {self.e(t)}"]
        if k == 5:
            t = r.choice(["L", "S", "F", "R", "M", "P", "Q", "E", "C"])
            names = [n for n in self.places(t) if n != "self"]  # not assignable
            if not names:
                return []
            v = r.choice(names)
            return [f"{ind}{v} = {self.e(t)}"]
        if k == 7 and r.random() < 0.5:
            t = r.choice("FSR")
            names = self.places(t)
            if names:
                item = {"F": "f", "S": "s", "R": "P"}[t]
                return [f"{ind}{r.choice(names)}.push({self.e(item)})"]
        if k == 6:
            names = self.places("M")
            if not names:
                return []
            m, key = r.choice(names), r.choice(KEYS)
            if r.random() < 0.3:
                return [f"{ind}if {m}.has(\"{key}\"):", f"{ind}    {m}.remove(\"{key}\")"]
            return [f"{ind}{m}[\"{key}\"] = {self.e('i')}"]
        names = self.places("L")
        if not names:
            return []
        xs = r.choice(names)
        if r.random() < 0.5:
            return [f"{ind}{xs}.push({self.e('i')})"]
        if r.random() < 0.3:
            return [f"{ind}{xs}.extend({self.e('L')}[:3])"]
        # The right side or the index may replace the list, as in
        # `q.xs[0] = q.swap()` where swap sets q.xs, so any index can fault.
        i, err = self.new("i"), self.new("e")
        op = r.choice(["=", "+="])
        if r.random() < 0.3:
            store = f"{xs}[{self.small(1)}] {op} {self.e('i')}"
        else:
            store = f"{xs}[{i}] {op} {self.e('i')}"
        return [f"{ind}let {i} = {self.small(1)}", f"{ind}if {i} < len({xs}):", f"{ind}    try:",
                f"{ind}        {store}", f"{ind}    catch {err}:", f"{ind}        print({err})"]

    def block(self, ind, depth, count):
        """Statements in a nested scope; names declared there stay inside."""
        env = {t: list(v) for t, v in self.env.items()}
        saved = self.calls
        if self.loop:
            self.calls = False
        out = []
        for _ in range(count):
            out += self.stmt(ind, depth)
        self.env, self.calls = env, saved
        return out or [f"{ind}let {self.new('u')} = 0"]

    def reuse_name(self, ind):
        """`let f = f(...)`: later calls still reach the function."""
        opts = [f for f in self.funcs if f[3] != "C" and f[0] not in self.env.get(f[3], [])]
        if not opts:
            return []
        name, params, defaults, ret = self.r.choice(opts)
        out = [f"{ind}let {name} = {name}({self.args(params, defaults, 1)})"]
        self.env.setdefault(ret, []).append(name)
        return out

    def stmt(self, ind, depth):
        r = self.r
        inner = ind + "    "
        if self.calls and r.random() < 0.05:
            out = self.reuse_name(ind)
            if out:
                return out
        k = r.randint(0, 17)
        if k == 16:
            return self.capture(ind)
        if k == 17:
            return self.builtin(ind)
        if k == 14:
            return self.loop_items(ind, depth)
        if k == 15:
            return self.loop_while(ind, depth)
        if k <= 6 or depth >= 3:
            return self.assign(ind)
        if k == 7:
            c = self.e("b")
            out = [f"{ind}if {c}:"] + self.block(inner, depth + 1, 2)
            if r.random() < 0.5:
                out += [f"{ind}else:"] + self.block(inner, depth + 1, 2)
            return out
        if k == 8:
            v = self.new("i")
            src = r.choice([f"0..{r.randint(1, 4)}", f"{self.e('L')}[:4]"])
            self.env.setdefault("i", []).append(v)
            was, self.loop = self.loop, True
            out = [f"{ind}for {v} in {src}:"] + self.block(inner, depth + 1, 2)
            self.loop = was
            self.env["i"].remove(v)
            return out
        if k <= 10:
            return self.match(ind, depth)
        if k == 11:
            c = self.call(r.choice("ifbs"), 1)
            return [f"{ind}{c}"] if c else self.assign(ind)
        if k == 12:
            err = self.new("e")
            return ([f"{ind}try:"] + self.block(inner, depth + 1, 1) + [f"{inner}check({self.e('i')})"]
                    + self.block(inner, depth + 1, 1) + [f"{ind}catch {err}:"] + self.block(inner, depth + 1, 1))
        return self.deferred(ind, depth)

    def capture(self, ind):
        """A closure that updates variables its function goes on using."""
        r = self.r
        inner = ind + "    "
        flat = [(t, v) for t in "ifbsLMP" for v in self.env.get(t, []) if v != "self"]
        # A native closure takes eight captured and explicit values in all.
        env, calls = self.env, self.calls
        self.env, self.calls = {}, False
        for t, v in r.sample(flat, min(r.randint(1, 4), len(flat))):
            self.env.setdefault(t, []).append(v)
        f, a = self.new("f"), self.new("a")
        self.env.setdefault("i", []).append(a)
        out = [f"{ind}let {f} = fn({a}):"]
        for _ in range(r.randint(1, 2)):
            out += self.assign(inner)
        out += [f"{inner}return {self.e('i', 1)}"]
        self.env, self.calls = env, calls
        self.env.setdefault("C", []).append(f)
        return out

    def builtin(self, ind):
        """Destructuring swaps, sort, map, filter and pop."""
        r = self.r
        k = r.randint(0, 4)
        t = r.choice("iifs")
        names = [n for n in self.env.get(t, []) if n != "self"]
        if k == 0 and len(names) > 1:
            a, b = r.sample(names, 2)
            return [f"{ind}let {a}, {b} = [{b}, {a}]"]
        xs = self.places("L")
        if not xs:
            return []
        v = r.choice(xs)
        if k == 1:
            return [f"{ind}{v}.{r.choice(['sort', 'reverse'])}()"]
        if k == 2:
            n = self.new("v")
            return [f"{ind}let {n} = 0", f"{ind}if len({v}) > 0:", f"{ind}    {n} = {v}.pop()",
                    f"{ind}{v}.insert(0, {n})"]
        c = self.new("c")
        self.env.setdefault("i", []).append(c)
        saved, self.calls = self.calls, False
        call = f"map(fn({c}) = {self.e('i', 2)})" if k == 3 else f"filter(fn({c}) = {self.e('b', 2)})"
        self.calls = saved
        self.env["i"].remove(c)
        return [f"{ind}{v} = {r.choice(xs)}[:6].{call}"]

    def loop_items(self, ind, depth):
        """Walk a list of structs, floats or strings; the items stay shared."""
        inner = ind + "    "
        t, item = self.r.choice([("R", "P"), ("F", "f"), ("S", "s")])
        v, src = self.new("q"), self.e(t)
        self.env.setdefault(item, []).append(v)
        was, self.loop = self.loop, True
        out = [f"{ind}for {v} in {src}[:4]:"] + self.block(inner, depth + 1, 2)
        self.loop = was
        self.env[item].remove(v)
        return out

    def loop_while(self, ind, depth):
        """A counted loop that may stop or skip early, past its deferred work."""
        r = self.r
        inner = ind + "    "
        c = self.new("n")
        out = [f"{ind}let {c} = 0", f"{ind}while {c} < {r.randint(1, 5)}:", f"{inner}{c} += 1"]
        was, self.loop = self.loop, True
        if r.random() < 0.3:
            out += self.deferred(inner, depth)
        out += self.block(inner, depth + 1, 2)
        out += [f"{inner}if {self.e('b', 2)}:", f"{inner}    {r.choice(['break', 'continue'])}"]
        out += self.block(inner, depth + 1, 1)
        self.loop = was
        return out

    def deferred(self, ind, depth):
        word = self.r.choice(["defer", "errdefer"])
        saved, self.calls = self.calls, False
        body = self.assign(ind + "    ")
        self.calls = saved
        return [f"{ind}{word}:"] + body if body else []

    def match(self, ind, depth):
        r = self.r
        inner = ind + "    "
        body = inner + "    "
        n, f, s, p, k = (self.new("m") for _ in range(5))
        out = [f"{ind}match {self.e('E')}:", f"{inner}case E.A:"] + self.block(body, depth + 1, 1)

        def arm(head, names):
            env = {t: list(v) for t, v in self.env.items()}
            for t, v in names:
                self.env.setdefault(t, []).append(v)
            guard = f" if {self.e('b', 1)}" if r.random() < 0.3 else ""
            lines = [f"{inner}case {head}{guard}:"] + self.block(body, depth + 1, 2)
            self.env = env
            return lines, bool(guard)

        guarded = False
        for head, names in ((f"E.B({n})", [("i", n)]), (f"E.C({f}, {s})", [("f", f), ("s", s)]),
                            (f"E.D({p}, {k})", [("P", p), ("i", k)])):
            lines, g = arm(head, names)
            out += lines
            guarded = guarded or g
        if guarded:
            out += [f"{inner}case _:"] + self.block(body, depth + 1, 1)
        return out

    # Functions

    def params(self, types, defaults):
        out = []
        for i, t in enumerate(types):
            v = self.new("p")
            self.env.setdefault(t, []).append(v)
            note = f": {NOTES[t]}" if t in NOTES and self.r.random() < 0.3 else ""
            dflt = f" = {self.lit(t)}" if i >= len(types) - defaults else ""
            out.append(v + note + dflt)
        return ", ".join(out)

    def locals(self, ind, types):
        out = []
        for t in types:
            init = self.e(t, 1)
            v = self.new("v")
            self.env.setdefault(t, []).append(v)
            out.append(f"{ind}let {v} = {init}")
        return out

    def live(self):
        """Every live value that prints, as one list."""
        out = [v for t in TYPES if t != "C" for v in self.env.get(t, [])]
        out += [f"{c}({self.r.randint(0, 9)})" for c in self.env.get("C", [])]
        return "[" + ", ".join(out) + "]"

    def helper(self):
        """A function with many mixed parameters, some with defaults."""
        r = self.r
        self.env, self.loop = {}, False
        types = [r.choice(SCALARS + ("L", "P", "M")) for _ in range(r.randint(1, 4))]
        types += [r.choice(SCALARS) for _ in range(r.randint(0, 7))]
        tail = 0
        while tail < len(types) and types[-1 - tail] in "ifbs":
            tail += 1
        defaults = r.randint(0, min(tail, 3))
        ret = r.choice(SCALARS + ("L", "P", "E"))
        name = self.new("h")
        out = [f"fn {name}({self.params(types, defaults)}):"]
        out += self.locals("    ", [r.choice(SCALARS) for _ in range(2)])
        for _ in range(r.randint(1, 3)):
            out += self.stmt("    ", 1)
        if r.random() < 0.4:
            out += [f"    if {self.e('b')}:", f"        return {self.e(ret)}"]
        if r.random() < 0.2:
            out += [f"    check({self.e('i')})"]
        out += [f"    return {self.e(ret)}", ""]
        self.funcs.append((name, types, defaults, ret))
        return out

    def typed(self):
        """Every parameter and the result annotated: natives pass these unboxed."""
        r = self.r
        self.env, self.loop, self.calls = {}, False, True
        types = [r.choice(SCALARS) for _ in range(r.randint(1, 8))]
        ret = r.choice(SCALARS)
        name = self.new("h")
        names = [(self.new("p"), t) for t in types]
        for v, t in names:
            self.env.setdefault(t, []).append(v)
        out = [f"fn {name}({', '.join(f'{v}: {NOTES[t]}' for v, t in names)}) -> {NOTES[ret]}:"]
        out += self.locals("    ", [r.choice(SCALARS) for _ in range(3)])
        for _ in range(r.randint(1, 3)):
            out += self.stmt("    ", 1)
        if r.random() < 0.4:
            out += [f"    if {self.e('b')}:", f"        return {self.e(ret)}"]
        out += [f"    return {self.e(ret)}", ""]
        self.calls = False
        self.funcs.append((name, types, 0, ret))
        return out

    def method(self, s):
        r = self.r
        self.env, self.loop = {s: ["self"]}, False
        types = [r.choice(SCALARS + ("L", "P")) for _ in range(r.randint(0, 5))]
        defaults = 1 if types and types[-1] in "ifbs" and r.random() < 0.4 else 0
        ret = r.choice(SCALARS + (s,))
        name = self.new("t")
        sig = self.params(types, defaults)
        out = [f"    fn {name}(self{', ' + sig if sig else ''}):"]
        for _ in range(r.randint(1, 3)):
            out += self.stmt("        ", 1)
        out += [f"        return {self.e(ret)}", ""]
        return out, (s, name, types, defaults, ret)

    def impls(self):
        out = []
        for s in ("P", "Q"):
            out.append(f"impl {s}:")
            found = []
            for _ in range(self.r.randint(2, 3)):
                lines, m = self.method(s)
                out += lines
                found.append(m)
            self.methods += found
        return out

    def recursion(self):
        """Several locals and parameters stay live across one or two calls."""
        r = self.r
        self.env, self.loop, self.calls = {}, False, False
        types = ["i"] + [r.choice(SCALARS + ("L", "P")) for _ in range(r.randint(3, 9))]
        name = self.new("r")
        out = [f"fn {name}({self.params(types, 0)}):"]
        n = self.env["i"][0]
        self.env["i"].remove(n)     # the countdown is never assigned
        out += [f"    if {n} <= 0:", f"        return [{', '.join(self.e(t) for t in 'ifbs')}]"]
        out += self.locals("    ", [r.choice(SCALARS) for _ in range(3)])
        for _ in range(r.randint(1, 2)):
            got = [self.new("g") for _ in range(4)]
            args = ", ".join([f"{n} - 1"] + [self.e(t, 1) for t in types[1:]])
            out += [f"    let {', '.join(got)} = {name}({args})"]
            for t, v in zip("ifbs", got):
                self.env.setdefault(t, []).append(v)
            out += self.stmt("    ", 2)
        every = [v for t in "ifbs" for v in self.env.get(t, [])]
        out += [f"    print({', '.join([n] + every)})"]
        out += [f"    return [{', '.join(self.e(t) for t in 'ifbs')}]", ""]
        self.env = {}
        args = [", ".join([str(r.randint(1, 3))] + [self.e(t, 2) for t in types[1:]]) for _ in range(2)]
        return out, [f"{name}({a})" for a in args]

    def closures(self):
        """Closures that share captured variables, kept in a list and a map."""
        r = self.r
        self.env, self.loop, self.calls = {}, False, False
        name, other = self.new("k"), r.choice("fs")
        out = [f"fn {name}({self.params(['i', other], 0)}):"]
        out += self.locals("    ", ["i", r.choice("ifbs"), r.choice(["L", "M", "P"])])
        outer = {t: list(v) for t, v in self.env.items()}
        fns = []
        for _ in range(r.randint(2, 3)):
            f, a = self.new("f"), self.new("a")
            flat = [(t, v) for t, vs in outer.items() for v in vs]
            self.env = {}
            for t, v in r.sample(flat, min(3, len(flat))):
                self.env.setdefault(t, []).append(v)
            self.env.setdefault("i", []).append(a)
            out += [f"    let {f} = fn({a}):"]
            for _ in range(2):
                out += self.assign("        ")
            out += [f"        return {self.e('i')}"]
            fns.append(f)
        self.env = outer
        out += self.assign("    ")
        out += [f"    let out = [{', '.join(f'{f}({r.randint(0, 9)})' for f in fns)}]"]
        out += self.assign("    ")
        out += [f"    print({self.live()}, out)"]
        out += [f"    return [[{', '.join(fns)}], {{\"g\": {fns[0]}, \"h\": {fns[-1]}}}]", ""]
        use = [f"    let fs{name}, by{name} = {name}({r.randint(-9, 20)}, {self.lit(other)})",
               f"    for q{name} in fs{name}:", f"        print(q{name}(3), q{name}(4))",
               f"    print(by{name}[\"g\"](5), by{name}[\"h\"](6), fs{name}[0](7))"]
        return out, use, name

    def big(self):
        """Aliases, updates and calls over every type; returns all of it."""
        r = self.r
        self.env, self.loop, self.calls = {}, False, True
        types = [r.choice(SCALARS) for _ in range(r.randint(1, 5))]
        name = self.new("w")
        out = [f"fn {name}({self.params(types, 0)}):"]
        out += self.locals("    ", ["i", "f", "s", "b", "L", "P", "M", "E", "Q", "S", "F", "R"][:r.randint(5, 12)])
        # Second names for values that are already shared.
        for t in r.sample(["L", "M", "P", "Q", "C", "F", "R"], 3):
            out += self.locals("    ", [t])
        for _ in range(r.randint(4, 7)):
            out += self.stmt("    ", 0)
        if r.random() < 0.3:
            out += [f"    if {self.e('b')}:", f"        return {self.live()}"]
        if r.random() < 0.2:
            out += [f"    check({self.e('i')})"]
        out += [f"    return {self.live()}", ""]
        self.env = {}
        self.calls = False
        return out, [f"{name}({self.args(types, 0, 2)})" for _ in range(2)]

    def program(self):
        r = self.r
        lines = TYPE_DECLS.split("\n")
        lines += self.impls()
        self.calls = False
        for _ in range(2):
            lines += self.helper()
        for _ in range(2):
            lines += self.typed()
        calls = []
        for _ in range(2):
            out, c = self.recursion()
            lines += out
            calls += c
        out, use, name = self.closures()
        lines += out
        for _ in range(3):
            out, c = self.big()
            lines += out
            calls += c
        main = []
        for c in calls:
            err = self.new("e")
            main += ["    try:", f"        print({c})", f"    catch {err}:", f"        print(\"error\", {err})"]
        main += use
        if r.random() < 0.25:       # the same calls from top-level code
            lines += [line[4:] for line in main]
        else:
            lines += ["fn main():"] + main + ["", "main()"]
        return "\n".join(lines) + "\n"


if __name__ == "__main__":
    import sys
    print(Gen5(int(sys.argv[1])).program())
