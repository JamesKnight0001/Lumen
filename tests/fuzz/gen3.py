# Tracked copy of plan/workbench/investigations/language-gaps/fuzz/gen3.py (TEST-05).
"""Edge-semantics generator: 48-bit integer wrap, shifts, signed division,
tagged enums with match guards, closures, string ordering, nested containers."""
import random

EDGE = ["0", "1", "-1", "7", "-7", "2", "-2", "140737488355327", "-140737488355328", "47", "48",
        "65535", "-65536", "1000000007", "3", "-3", "123456789", "0xFF", "0b1010", "0o17"]

class Gen3:
    def __init__(self, seed):
        self.r = random.Random(seed)

    def e(self):
        return self.r.choice(EDGE)

    def nz(self):
        return self.r.choice([x for x in EDGE if x != "0"])

    def ie(self, d=0):
        r = self.r
        if d > 2 or r.random() < 0.3:
            return self.e()
        a, b = self.ie(d + 1), self.ie(d + 1)
        k = r.randint(0, 11)
        if k == 0: return f"({a} + {b})"
        if k == 1: return f"({a} - {b})"
        if k == 2: return f"({a} * {b})"
        if k == 3: return f"({a} / {self.nz()})"
        if k == 4: return f"({a} % {self.nz()})"
        if k == 5: return f"({a} & {b})"
        if k == 6: return f"({a} | {b})"
        if k == 7: return f"({a} ^ {b})"
        if k == 8: return f"({a} << {r.randint(0, 47)})"
        if k == 9: return f"({a} >> {r.randint(0, 47)})"
        if k == 10: return f"(~{a})"
        return f"abs({a})"

    def program(self):
        r = self.r
        L = [
            "enum Shape:",
            "    Dot",
            "    Circle(r: int)",
            "    Rect(w: int, h: int)",
            "",
            "fn area(s: Shape) -> int:",
            "    match s:",
            "        case Shape.Dot:",
            "            return 0",
            "        case Shape.Circle(rr) if rr > 10:",
            "            return 3 * rr * rr + 1",
            "        case Shape.Circle(rr):",
            "            return 3 * rr * rr",
            "        case Shape.Rect(w, h):",
            "            return w * h",
            "",
            "fn classify(n):",
            "    match n:",
            "        case 0:",
            "            return \"zero\"",
            "        case 1, 2, 3:",
            "            return \"small\"",
            "        case k if k < 0:",
            "            return \"neg\"",
            "        case _:",
            "            return \"big\"",
            "",
            "fn make_adder(k):",
            "    return fn(x) = x + k",
            "",
            "fn counter():",
            "    let count = 0",
            "    return fn():",
            "        count = count + 1",
            "        return count",
            "",
            "fn main():",
            "    let words = [\"pear\", \"Apple\", \"apple\", \"\", \"é\", \"z\", \"Zed\", \"apple pie\"]",
            "    let grid = [[1, 2], [3], []]",
            "    let tick = counter()",
        ]
        for _ in range(r.randint(12, 28)):
            k = r.randint(0, 9)
            if k <= 3:
                L.append(f"    print({self.ie()})")
            elif k == 4:
                L.append(f"    print({self.ie()} == {self.ie()}, {self.ie()} < {self.ie()}, {self.ie()} ** {r.randint(0, 3)})")
            elif k == 5:
                s = r.choice([f"Shape.Circle({r.randint(-3, 15)})", "Shape.Dot",
                              f"Shape.Rect({r.randint(-4, 9)}, {r.randint(-4, 9)})"])
                L.append(f"    print(area({s}), classify({self.ie()}))")
            elif k == 6:
                L.append(f"    print(make_adder({self.e()})({self.e()}), tick(), tick())")
            elif k == 7:
                L.append(r.choice([
                    "    words.sort()", "    words.reverse()", "    print(words)",
                    f"    print(words[{r.randint(0, 7)}] < words[{r.randint(0, 7)}], words[{r.randint(0, 7)}] == \"apple\")",
                    "    print(words.copy())",
                ]))
            elif k == 8:
                L.append(r.choice([
                    f"    grid[{r.randint(0, 2)}].push({self.e()})", "    print(grid, len(grid))",
                    "    grid.push([len(grid)])", "    print([len(row) for row in grid])",
                    f"    print(grid == [[1, 2], [3], []], {r.randint(0, 2)} < len(grid))",
                    "    print([[y * 2 for y in row] for row in grid])",
                ]))
            else:
                L.append(f"    print(str({self.ie()}), int(\"{r.randint(-99, 99)}\"), float({self.e()}), int({r.uniform(-50, 50):.3f}))")
        L.append("    print(words, grid, tick())")
        return "\n".join(L) + "\n"

if __name__ == "__main__":
    import sys
    print(Gen3(int(sys.argv[1])).program())
