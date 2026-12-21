# Tracked copy of plan/workbench/investigations/language-gaps/fuzz/gen2.py (TEST-05).
"""Library-semantics generator: random sequences of string, list, map,
float-format, struct and error operations, each printing its result."""
import random

WORDS = ["ab", "", "a,b,,c", "Hello World", "  pad  ", "é,ü", "x-y-z", "aaa", "Mixed Case 9", "42"]
FLOATS = ["0.1 + 0.2", "1.0 / 3.0", "1e20", "1e-7", "-0.0", "1e16", "123456789.125", "2.5e-3",
          "100.0", "0.5", "1e15 + 0.3", "-1.5e300 * 10.0", "3.0 * 1e-320", "float(2 ** 53)", "1e21", "1e22"]

class Gen2:
    def __init__(self, seed):
        self.r = random.Random(seed)

    def q(self, s):
        return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'

    def sop(self):
        r = self.r
        w, x = self.q(r.choice(WORDS)), self.q(r.choice([",", "a", "b", "-", " ", "é", "zz", ""]))
        n = r.randint(-3, 12)
        lo, hi = r.randint(-6, 8), r.randint(-6, 8)
        return r.choice([
            f"{w}.upper()", f"{w}.lower()", f"{w}.capitalize()", f"{w}.title()", f"{w}.swapcase()",
            f"{w}.trim()", f"{w}.center({n})", f"{w}.ljust({n})", f"{w}.rjust({n})", f"{w}.zfill({n})",
            f"{w}.repeat({abs(n) % 4})", f"{w}.replace({x}, \"#\")", f"{w}.find({x})", f"{w}.rfind({x})",
            f"{w}.count({x})" if x != '""' else f"len({w})", f"{w}.contains({x})", f"{w}.starts_with({x})",
            f"{w}.ends_with({x})", f"{w}.split({x})" if x != '""' else f"{w}.split(\",\")",
            f"{x}.join({w}.split(\",\"))", f"{w}[{lo}:{hi}]", f"{w}[{lo}:]", f"{w}[:{hi}]", f"len({w})",
            f"{w} == {x}", f"{w} < {x}", f"{w} + {x}",
        ])

    def lop(self, lst):
        r = self.r
        v = r.randint(-3, 5)
        lo, hi = r.randint(-5, 6), r.randint(-5, 6)
        return r.choice([
            f"{lst}.sort()", f"{lst}.reverse()", f"{lst}.push({v})", f"{lst}.insert(len({lst}) // {r.randint(1, 3)}, {v})",
            f"print({lst}.index({v}))", f"print({lst}.count({v}))", f"print({lst}.contains({v}))",
            f"print({lst}[{lo}:{hi}])", f"print({lst}.map(fn(x) = x * 2 - 1))",
            f"print({lst}.filter(fn(x) = x % 2 == 0))", f"print([y * y for y in {lst} if y > 0])",
            f"if len({lst}) > 0:\n        print({lst}.pop())", f"print({lst}.copy())",
            f"{lst}.extend([{v}, {v + 1}])", f"if {lst}.contains({v}):\n        {lst}.remove({v})",
            f"print(len({lst}), {lst})", f"print([str(y) for y in {lst}].join(\",\"))",
        ])

    def mop(self):
        r = self.r
        k = self.q(r.choice(["a", "b", "c", "é", "", "10"]))
        return r.choice([
            f"m[{k}] = {r.randint(-5, 5)}", f"print(m.get({k}))", f"print(m.get({k}, -1))",
            f"print(m.has({k}))", f"print(m.keys())", f"print(m.values())", f"print(m)",
            f"if m.has({k}):\n        print(m.remove({k}))",
            "for kk, vv in m.items():\n        print(kk, vv)", "for kk in m:\n        print(kk)",
            f"m[{k}] = m.get({k}, 0) + 1", "print(len(m))",
        ])

    def program(self):
        r = self.r
        lines = [
            "struct P:", "    x: int", "    name: str", "",
            "impl P:", "    fn bump(self, d):", "        self.x = self.x + d", "        return self.x", "",
            "fn risky(n):", "    if n % 3 == 0:", "        raise f\"bad {n}\"", "    return n * 2", "",
            "fn fib(n):", "    if n < 2:", "        return n", "    return fib(n - 1) + fib(n - 2)", "",
            "fn main():",
            f"    let xs = [{', '.join(str(r.randint(-4, 6)) for _ in range(r.randint(0, 6)))}]",
            "    let m = {}",
            f"    let p = P({r.randint(-5, 5)}, {self.q(r.choice(WORDS))})",
        ]
        for _ in range(r.randint(10, 25)):
            k = r.randint(0, 9)
            if k <= 2:
                lines.append(f"    print({self.sop()})")
            elif k <= 4:
                lines.append("    " + self.lop("xs"))
            elif k <= 6:
                lines.append("    " + self.mop())
            elif k == 7:
                lines.append(f"    print({r.choice(FLOATS)})")
                lines.append(f"    print(str({r.choice(FLOATS)}), f\"{{{r.choice(FLOATS)}}}\")")
            elif k == 8:
                lines += [f"    print(p.bump({r.randint(-3, 3)}), p.x, p.name, p)"]
            else:
                n = r.randint(0, 7)
                lines += ["    try:", f"        print(risky({n}))", "    catch e:", "        print(\"caught\", e)",
                          f"    print(fib({r.randint(0, 15)}))"]
        lines.append("    print(xs, m)")
        return "\n".join(lines) + "\n"

if __name__ == "__main__":
    import sys
    print(Gen2(int(sys.argv[1])).program())
