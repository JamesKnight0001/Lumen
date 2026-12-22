# Tracked copy of plan/workbench/investigations/language-gaps/fuzz/gen.py (TEST-05).
"""Random Lumen program generator for differential testing across engines.
Programs are deterministic, terminate, and avoid documented engine limits
(integers stay small; divisors are nonzero)."""
import random

class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.depth = 0

    def ivar(self, scope):
        ints = [v for v, t in scope.items() if t == "int"]
        return self.r.choice(ints) if ints else str(self.r.randint(-9, 9))

    def iexpr(self, scope, d=0):
        r = self.r
        if d > 2 or r.random() < 0.3:
            return r.choice([self.ivar(scope), str(r.randint(-20, 20))])
        k = r.randint(0, 11)
        a, b = self.iexpr(scope, d + 1), self.iexpr(scope, d + 1)
        if k <= 2:
            return f"({a} {r.choice(['+', '-', '*'])} {b}) % 1000"
        if k == 3:
            return f"({a}) // (({b}) % 5 + 6)"
        if k == 4:
            return f"({a}) % (({b}) % 5 + 6)"
        if k == 5:
            return f"-({a})"
        if k == 6:
            return f"len({self.sexpr(scope, d + 1)})"
        if k == 7:
            lists = [v for v, t in scope.items() if t == "list"]
            if lists:
                l = r.choice(lists)
                return f"{l}[abs({a}) % len({l})]" if r.random() < 0.5 else f"len({l})"
            return a
        if k == 8:
            return f"({a} if {self.bexpr(scope, d + 1)} else {b})"
        if k == 9:
            return f"int({self.fexpr(scope, d + 1)})"
        if k == 10:
            fns = [v for v, t in scope.items() if t == "fn"]
            if fns:
                return f"{r.choice(fns)}({a}, {b})"
            return a
        return f"abs({a})"

    def fexpr(self, scope, d=0):
        r = self.r
        if d > 2 or r.random() < 0.35:
            fl = [v for v, t in scope.items() if t == "float"]
            return r.choice(fl + [f"{r.randint(-50, 50) / 4}"])
        k = r.randint(0, 5)
        a, b = self.fexpr(scope, d + 1), self.fexpr(scope, d + 1)
        if k <= 2:
            return f"({a} {r.choice(['+', '-', '*'])} {b})"
        if k == 3:
            return f"float({self.iexpr(scope, d + 1)})"
        if k == 4:
            return f"({a}) / 4.0"
        return f"({a} + {self.iexpr(scope, d + 1)})"

    def bexpr(self, scope, d=0):
        r = self.r
        k = r.randint(0, 4)
        if k <= 1:
            return f"{self.iexpr(scope, d + 1)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {self.iexpr(scope, d + 1)}"
        if k == 2:
            return f"{self.fexpr(scope, d + 1)} {r.choice(['<', '>', '=='])} {self.fexpr(scope, d + 1)}"
        if k == 3 and d < 2:
            return f"({self.bexpr(scope, d + 1)}) {r.choice(['and', 'or'])} ({self.bexpr(scope, d + 1)})"
        return f"not ({self.iexpr(scope, d + 1)} > 0)"

    def sexpr(self, scope, d=0):
        r = self.r
        strs = [v for v, t in scope.items() if t == "str"]
        if d > 2 or r.random() < 0.35:
            return r.choice(strs + [repr(r.choice(["ab", "", "xyz", "é", "q"])).replace("'", '"')])
        k = r.randint(0, 4)
        if k == 0:
            return f"{self.sexpr(scope, d + 1)} + {self.sexpr(scope, d + 1)}"
        if k == 1:
            return f"str({self.iexpr(scope, d + 1)})"
        if k == 2:
            return f'f"<{{{self.iexpr(scope, d + 1)}}}|{{{self.fexpr(scope, d + 1)}}}>"'
        if k == 3:
            return f"str({self.fexpr(scope, d + 1)})"
        return f"{self.sexpr(scope, d + 1)}.upper()"

    def block(self, scope, ind, n, in_loop=False):
        out = []
        for _ in range(n):
            out += self.stmt(scope, ind, in_loop)
        return out or [ind + "print(0)"]

    def stmt(self, scope, ind, in_loop):
        r = self.r
        k = r.randint(0, 12)
        name = f"v{r.randint(0, 9)}"
        if k <= 2:
            kind = r.choice(["int", "int", "float", "str"])
            e = {"int": self.iexpr, "float": self.fexpr, "str": self.sexpr}[kind](scope)
            if name in scope and scope[name] == kind:
                return [f"{ind}{name} = {e}"]
            if name in scope:
                name = name + "x"
                if name in scope:
                    return [f"{ind}print({e})"]
            scope[name] = kind
            return [f"{ind}let {name} = {e}"]
        if k == 3:
            return [f"{ind}print({self.iexpr(scope)}, {self.sexpr(scope)})"]
        if k == 4:
            return [f"{ind}print({self.fexpr(scope)})"]
        if k == 5 and self.depth < 2:
            self.depth += 1
            out = [f"{ind}if {self.bexpr(scope)}:"] + self.block(dict(scope), ind + "    ", 2, in_loop)
            if r.random() < 0.5:
                out += [f"{ind}elif {self.bexpr(scope)}:"] + self.block(dict(scope), ind + "    ", 1, in_loop)
            out += [f"{ind}else:"] + self.block(dict(scope), ind + "    ", 1, in_loop)
            self.depth -= 1
            return out
        if k == 6 and self.depth < 2:
            self.depth += 1
            iv = f"i{self.depth}"
            inner = dict(scope); inner[iv] = "int"
            out = [f"{ind}for {iv} in 0..{r.randint(0, 6)}:"] + self.block(inner, ind + "    ", 2, True)
            self.depth -= 1
            return out
        if k == 7 and self.depth < 2:
            self.depth += 1
            c = f"w{self.depth}"
            inner = dict(scope); inner[c] = "int"
            out = [f"{ind}let {c} = 0", f"{ind}while {c} < {r.randint(1, 5)}:", f"{ind}    {c} += 1"]
            out += self.block(inner, ind + "    ", 2, True)
            self.depth -= 1
            return out
        if k == 8:
            if "acc" not in scope:
                init = f"{ind}let acc = [{self.iexpr(scope)}, {self.iexpr(scope)}]"
                scope["acc"] = "list"
                return [init]
            return [f"{ind}acc.push({self.iexpr(scope)})"]
        if k == 9 and in_loop and r.random() < 0.3:
            return [f"{ind}if {self.bexpr(scope)}:", f"{ind}    {r.choice(['break', 'continue'])}"]
        if k == 10 and "acc" in scope:
            return [f"{ind}print(acc)"]
        if k == 11:
            return [f"{ind}let m{r.randint(0,99)} = {{\"k\": {self.iexpr(scope)}, \"s\": {self.sexpr(scope)}}}"]
        return [f"{ind}print({self.bexpr(scope)})"]

    def program(self):
        r = self.r
        lines = []
        top = {}
        for fi in range(r.randint(0, 2)):
            fname = f"f{fi}"
            sc = {"a": "int", "b": "int", **{k: v for k, v in top.items() if v == "fn"}}
            body = self.block(sc, "    ", 3)
            lines += [f"fn {fname}(a, b):"] + body + [f"    return {self.iexpr(sc)}", ""]
            top[fname] = "fn"
        main_scope = dict(top)
        lines += ["fn main():"] + self.block(main_scope, "    ", r.randint(6, 14))
        # Closure capturing a main local.
        ints = [v for v, t in main_scope.items() if t == "int"]
        if ints:
            c = r.choice(ints)
            lines += [f"    let cl = fn(z) = z * 2 + {c}", f"    print(cl(3), cl({c}))"]
        # Every program prints, and values nothing printed are compared too.
        plain = [v for v, t in main_scope.items() if t in ("int", "float", "str", "bool")]
        lines.append(f"    print({', '.join(plain) or 0})")
        return "\n".join(lines) + "\n"

if __name__ == "__main__":
    import sys
    print(Gen(int(sys.argv[1])).program())
