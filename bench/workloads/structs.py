import os


class Vec2:
    __slots__ = ("x", "y")

    def __init__(self, x, y):
        self.x = x
        self.y = y

    def add(self, o):
        return Vec2(self.x + o.x, self.y + o.y)

    def len2(self):
        return self.x * self.x + self.y * self.y


n = int(os.environ["BENCH_N"])
acc = Vec2(0.0, 0.0)
step = Vec2(0.5, 0.25)
s = 0.0
for _ in range(n):
    acc = acc.add(step)
    s += acc.len2() * 0.000001
print(int(s))
