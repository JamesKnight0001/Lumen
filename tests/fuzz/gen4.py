"""Control flow and variable lifetime: loops, try and early exits.

Every function declares its variables first, updates them anywhere (inside
nested loops, branches, try bodies and handlers) and returns all of them. Loop
variables are drawn from the same names, so programs read a loop variable
after its loop, nest loops over one name and raise out of a loop that is
updating an accumulator. Backends keep such values in registers, where a lost
update prints a wrong number instead of failing.
"""
import random

INTS = ("i", "j", "n", "t")
FLOATS = ("x", "y")
MOD = 9973


class Gen4:
    def __init__(self, seed):
        self.r = random.Random(seed * 7919 + 4)

    def ie(self, d=0):
        r = self.r
        k = r.randint(0, 5 if d < 2 else 1)
        if k == 0:
            return str(r.randint(-9, 99))
        if k <= 2:
            return r.choice(INTS)
        if k == 3:
            return f"({self.ie(d + 1)} * {r.randint(-5, 9)})"
        return f"({self.ie(d + 1)} {r.choice('+-')} {self.ie(d + 1)})"

    def fe(self):
        r = self.r
        return r.choice([
            f"{r.choice(FLOATS)} * 0.5 + {r.randint(0, 9)}.25",
            f"{r.choice(FLOATS)} - {r.choice(FLOATS)} * 0.25",
            f"{r.choice(FLOATS)} * 0.5 + {r.choice(INTS)}",
            f"{r.randint(0, 9)}.5",
        ])

    def cond(self):
        r = self.r
        if r.random() < 0.2:
            return f"{r.choice(FLOATS)} {r.choice(['<', '>='])} {r.randint(-9, 40)}.5"
        return f"{self.ie(1)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {self.ie(1)}"

    def assign(self, ind):
        r = self.r
        if r.random() < 0.3:
            return [f"{ind}{r.choice(FLOATS)} = {self.fe()}"]
        v = r.choice(INTS)
        # Accumulators in the shapes backends keep in registers.
        if r.random() < 0.5:
            return [f"{ind}{v} = {v} + {r.choice([r.choice(INTS), str(r.randint(1, 9))])}"]
        return [f"{ind}{v} = ({self.ie()}) % {MOD}"]

    def block(self, ind, depth, loop, count=None):
        out = []
        for _ in range(count or self.r.randint(1, 3)):
            out += self.stmt(ind, depth, loop)
        return out

    def stmt(self, ind, depth, loop):
        r = self.r
        inner = ind + "    "
        k = r.randint(0, 13)
        if k <= 4 or depth >= 3:
            return self.assign(ind)
        if k <= 7:
            v = r.choice(INTS)
            head = r.choice([
                f"0..{r.randint(0, 5)}",
                f"{r.randint(-2, 2)}..{r.randint(-1, 5)}",
                f"range({r.randint(3, 9)}, {r.randint(-3, 2)}, -{r.randint(1, 3)})",
                f"range(0, {r.randint(1, 9)}, {r.randint(1, 3)})",
                f"[{self.ie(1)}, {self.ie(1)}, {self.ie(1)}]",
            ])
            return [f"{ind}for {v} in {head}:"] + self.block(inner, depth + 1, True)
        if k == 8:
            self.whiles += 1
            c = f"w{self.whiles}"
            return ([f"{ind}let {c} = 0", f"{ind}while {c} < {r.randint(1, 5)}:", f"{inner}{c} = {c} + 1"]
                    + self.block(inner, depth + 1, True))
        if k == 9:
            out = [f"{ind}if {self.cond()}:"] + self.block(inner, depth + 1, loop)
            if r.random() < 0.5:
                out += [f"{ind}else:"] + self.block(inner, depth + 1, loop)
            return out
        if k <= 11:
            self.tries += 1
            return ([f"{ind}try:"] + self.block(inner, depth + 1, loop, 2)
                    + self.fail(inner) + self.block(inner, depth + 1, loop, 1)
                    + [f"{ind}catch e{self.tries}:"] + self.block(inner, depth + 1, loop, 1))
        if k == 12 and loop:
            return [f"{ind}if {self.cond()}:", f"{inner}{r.choice(['break', 'continue'])}"]
        return self.assign(ind)

    def fail(self, ind):
        """Raise here or in a callee, depending on run-time values."""
        if self.r.random() < 0.5:
            return [f"{ind}check({self.ie(1)})"]
        return [f"{ind}if {self.cond()}:", f"{ind}    raise \"here\""]

    def program(self):
        r = self.r
        lines = ["fn check(v):", "    if v % 3 == 0:", "        raise \"callee\"", "    return v", ""]
        calls = []
        for f in range(4):
            self.whiles = self.tries = 0
            lines += [f"fn f{f}(a, b):"]
            lines += [f"    let {v} = {r.choice(['a', 'b', str(r.randint(0, 9))])}" for v in INTS]
            lines += [f"    let {v} = {r.randint(0, 9)}.5" for v in FLOATS]
            lines += self.block("    ", 0, False, 4)
            lines += [f"    return [{', '.join(INTS + FLOATS)}]", ""]
            calls += [f"print(f{f}({r.randint(-5, 9)}, {r.randint(0, 20)}))" for _ in range(2)]
        return "\n".join(lines + calls) + "\n"


if __name__ == "__main__":
    import sys
    print(Gen4(int(sys.argv[1])).program())
