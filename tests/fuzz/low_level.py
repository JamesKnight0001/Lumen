"""Random arithmetic of `@nogc` functions, the same on every engine (SYS-26).

    python tests/fuzz/low_level.py                         # 40 files of 25 functions
    python tests/fuzz/low_level.py --files 4000 --seed 9   # a bug hunt

Low-level code computes with the types of the machine: `u8` to `u64`, `i8` to
`i64`, `f32` and `f64`. LLVM has these types, and the interpreters follow them
by a pass of their own, so each checks the other. A function mixes the types in
expressions, variables, struct fields, arrays, statics, branches, loops and
calls, and gets the numbers at the edges of its types.

The ASM back end has no `@nogc` functions. In every fourth file the functions are
`extern "C"` instead, which have the same numbers and which it does have. The
last line prints
`RESULT: <passed> passed, <failed> failed`, in functions.
"""
import argparse
import concurrent.futures
import os
import random
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import run_forms  # noqa: E402

INTS = ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"]
FLOATS = ["f32", "f64"]
NUMBERS = INTS + FLOATS
EDGES = [0, 1, 2, 3, 7, 10, 63, 64, 100, 127, 128, 200, 255, 256, 1000, 32767, 32768, 65535, 65536, 2**31 - 1, 2**31,
         2**32 - 1, 2**32, 2**53 + 1, 2**63 - 1]
PARTS = {"a": "u8", "b": "i32", "c": "u64", "d": "f32", "e": "i16"}


class Function:
    """One random function, with the calls that check it."""

    def __init__(self, rng, name, others):
        self.rng, self.name, self.others = rng, name, others
        self.params = [(f"p{i}", rng.choice(NUMBERS + ["bool"])) for i in range(rng.randint(1, 4))]
        self.ret = rng.choice(NUMBERS + ["bool"])
        self.vars = dict(self.params)
        self.fixed = {n for n, _ in self.params}
        self.count = 0
        self.lines = []
        self.budget = rng.randint(3, 9)
        while self.budget > 0:
            self.statement(1)
        self.lines.append("    return " + self.value(self.ret, 3))

    def text(self, for_c):
        params = ", ".join(f"{n}: {t}" for n, t in self.params)
        start = 'extern "C" fn' if for_c else "@nogc\nfn"
        return "\n".join([f"{start} {self.name}({params}) -> {self.ret}:"] + self.lines)

    def pick(self, kinds):
        names = [n for n, t in self.vars.items() if t in kinds]
        return self.rng.choice(names) if names else None

    def literal(self, float_too=True):
        rng = self.rng
        if float_too and rng.random() < 0.2:
            return rng.choice(["0.5", "1.5", "2.0", "0.1", "1e10", "3.25", "255.9"]) + rng.choice(["", "", "f32", "f64"])
        n = rng.choice(EDGES) if rng.random() < 0.5 else rng.randint(0, 20)
        ty = rng.choice(INTS)
        bits = int(ty[1:]) - (ty[0] == "i")
        suffix = ty if rng.random() < 0.25 and n < 2**bits else ""
        return (hex(n) if rng.random() < 0.2 else str(n)) + suffix

    def number(self, depth, whole=False):
        """An expression of any number type, or of an integer type."""
        rng = self.rng
        kinds = INTS if whole else NUMBERS
        if depth <= 0 or rng.random() < 0.15:
            name = self.pick(kinds)
            return name if name and rng.random() < 0.75 else self.literal(not whole)
        roll = rng.random()
        if roll < 0.45:
            op = rng.choice(["+", "-", "*", "/", "//", "%"])
            return f"({self.number(depth - 1, whole)} {op} {self.number(depth - 1, whole)})"
        if roll < 0.6:
            op = rng.choice(["&", "|", "^", "<<", ">>"])
            if whole:
                return f"({self.number(depth - 1, True)} {op} {self.number(depth - 1, True)})"
        if roll < 0.75:
            return f"(({self.number(depth - 1)}) as {rng.choice(kinds)})"
        if roll < 0.8:
            return f"(-{self.number(depth - 1, whole)})"
        if roll < 0.84:
            return f"(~{self.number(depth - 1, True)})"
        if roll < 0.9:
            if whole:
                return f"{rng.choice(['min', 'max'])}({self.number(depth - 1, True)}, {self.number(depth - 1, True)})"
            return f"{rng.choice(['min', 'max'])}({self.number(depth - 1)}, {self.number(depth - 1)})"
        if roll < 0.92:
            name = rng.choice(["sqrt", "floor", "ceil", "round", "trunc", "abs", "pow", "copysign", "min", "max"])
            args = [self.number(depth - 1, whole) for _ in range(1 + (name in ("pow", "copysign", "min", "max")))]
            made = f"math.{name}({', '.join(args)})"
            return f"({made} as {rng.choice(INTS)})" if whole else made
        if roll < 0.95:
            return f"({self.number(depth - 1, whole)} if {self.condition(depth - 1)} else {self.number(depth - 1, whole)})"
        known = [f for f in self.others if f.ret in kinds]
        if known:
            f = rng.choice(known)
            return f"{f.name}({', '.join(self.value(t, depth - 1) for _, t in f.params)})"
        return self.number(depth - 1, whole)

    def condition(self, depth):
        rng = self.rng
        name = self.pick(["bool"])
        if name and rng.random() < 0.2:
            return name
        if depth > 0 and rng.random() < 0.2:
            return f"({self.condition(depth - 1)} {rng.choice(['and', 'or'])} {self.condition(depth - 1)})"
        if depth > 0 and rng.random() < 0.1:
            return f"(not {self.condition(depth - 1)})"
        op = rng.choice(["<", "<=", ">", ">=", "==", "!="])
        return f"({self.number(depth - 1)} {op} {self.number(depth - 1)})"

    def value(self, ty, depth):
        return self.condition(depth) if ty == "bool" else self.number(depth, whole=ty in INTS)

    def fresh(self):
        self.count += 1
        return f"v{self.count}"

    def block(self, indent):
        """The statements of a block; what it declares ends with it."""
        outer = dict(self.vars)
        before = len(self.lines)
        while len(self.lines) == before or self.rng.random() < 0.4:
            self.statement(indent)
        self.vars = outer

    def statement(self, indent):
        rng, pad = self.rng, "    " * indent
        self.budget -= 1
        roll = rng.random()
        if roll < 0.35 or indent > 3:
            name, ty = self.fresh(), rng.choice(NUMBERS + ["bool"])
            self.lines.append(f"{pad}mut {name}: {ty} = {self.value(ty, 3)}")
            self.vars[name] = ty
        elif roll < 0.45:
            # Without a type the variable has the one of the value.
            name, ty = self.fresh(), rng.choice(NUMBERS)
            self.lines.append(f"{pad}mut {name} = (({self.number(2)}) as {ty})")
            self.vars[name] = ty
        elif roll < 0.65:
            names = [n for n in self.vars if n not in self.fixed and self.vars[n] != "bool"]
            if names:
                name = rng.choice(names)
                ty = self.vars[name]
                ops = ["=", "+=", "-=", "*="] + (["<<=", ">>=", "&=", "|=", "^="] if ty in INTS else [])
                self.lines.append(f"{pad}{name} {rng.choice(ops)} {self.number(2, whole=ty in INTS)}")
        elif roll < 0.75:
            self.lines.append(f"{pad}if {self.condition(2)}:")
            self.block(indent + 1)
            if rng.random() < 0.5:
                self.lines.append(f"{pad}else:")
                self.block(indent + 1)
        elif roll < 0.83:
            name = self.fresh()
            self.lines.append(f"{pad}for {name} in {rng.randint(0, 2)}..{rng.randint(2, 6)}:")
            self.vars[name] = "i64"
            self.fixed.add(name)
            self.block(indent + 1)
            del self.vars[name]
        elif roll < 0.9:
            name = self.fresh()
            fields = ", ".join(self.number(1, whole=t in INTS) for t in PARTS.values())
            self.lines.append(f"{pad}mut {name} = Parts({fields})")
            self.vars.update({f"{name}.{f}": t for f, t in PARTS.items()})
        elif roll < 0.95:
            name, ty = self.fresh(), rng.choice(NUMBERS)
            items = ", ".join(self.number(1, whole=ty in INTS) for _ in range(3))
            self.lines.append(f"{pad}mut {name}: [{ty}; 3] = [{items}]")
            self.vars.update({f"{name}[{i}]": ty for i in range(3)})
        else:
            name = rng.choice(["S8", "S32", "S64", "SF"])
            ty = {"S8": "u8", "S32": "u32", "S64": "u64", "SF": "f32"}[name]
            self.lines.append(f"{pad}{name} = {name} + {self.number(1, whole=ty in INTS)}")
            self.vars[name] = ty

    def argument(self, ty):
        rng = self.rng
        if ty == "bool":
            return rng.choice(["true", "false"])
        if ty in FLOATS and rng.random() < 0.7:
            return rng.choice(["0.0", "-0.5", "1.5", "1e10", "-3.75", "0.1", "1e300", "300.7", "math.nan", "math.inf"])
        n = rng.choice(EDGES)
        return str(-n if rng.random() < 0.3 else n)

    def calls(self, how_many):
        for _ in range(how_many):
            call = f"{self.name}({', '.join(self.argument(t) for _, t in self.params)})"
            yield f'try: print("{self.name}", {call})\ncatch e: print("{self.name}", e)'


HEAD = """import math
repr(C) struct Parts:
%s
static mut S8: u8 = 200
static mut S32: u32 = 4000000000
static mut S64: u64 = 0xcbf29ce484222325
static mut SF: f32 = 0.1
""" % "\n".join(f"    {n}: {t}" for n, t in PARTS.items())


def for_c(seed):
    return seed % 4 == 0


def program(seed, functions):
    rng = random.Random(seed)
    made = []
    for i in range(functions):
        made.append(Function(rng, f"f{i}", made[-6:]))
    calls = [c for f in made for c in f.calls(6)]
    return HEAD + "\n".join(f.text(for_c(seed)) for f in made) + "\n" + "\n".join(calls) + "\n"


def differences(results, functions):
    """The names of the functions whose lines are not the same everywhere, and why."""
    (first, (wanted, fault)), *others = results.items()
    if fault:
        return {f"f{i}" for i in range(functions)}, f"{first}: {fault}"
    bad, why = set(), []
    for engine, (out, fault) in others:
        if fault:
            return {f"f{i}" for i in range(functions)}, f"{engine}: {fault}"
        for a, b in zip(wanted.splitlines(), out.splitlines()):
            if a != b:
                if a.split()[0] not in bad:
                    why.append(f"{first}: {a}\n{engine}: {b}")
                bad.add(a.split()[0])
    return bad, "\n".join(why[:6])


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--lumen", default=None)
    parser.add_argument("--files", type=int, default=40)
    parser.add_argument("--functions", type=int, default=25)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--jobs", type=int, default=max(2, (os.cpu_count() or 4) // 2))
    parser.add_argument("--timeout", type=int, default=60)
    parser.add_argument("--out", default=None, help="folder for the programs that differ")
    options = parser.parse_args()
    options.lumen = options.lumen or str(run_forms.lumen_bin())
    failed = 0

    def check(seed):
        text = program(seed, options.functions)
        here = argparse.Namespace(**vars(options))
        here.engines = ("interp", "vm", "llvm") + (("asm",) if for_c(seed) and os.name == "nt" else ())
        return seed, text, *differences(run_forms.outputs(text, here, True, None), options.functions)

    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        for seed, text, bad, why in pool.map(check, range(options.seed, options.seed + options.files)):
            if bad:
                failed += len(bad)
                print(f"seed {seed}: {', '.join(sorted(bad))}\n{why[:1500]}\n", flush=True)
                if options.out:
                    Path(options.out).mkdir(parents=True, exist_ok=True)
                    Path(options.out, f"low_level_{seed}.lm").write_text(text, encoding="utf-8", newline="\n")
    print(f"RESULT: {options.files * options.functions - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
