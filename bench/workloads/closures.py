import os

n = int(os.environ["BENCH_N"])
k = 3
ys = list(map(lambda x: x * k + 1, range(n)))
print(sum(y for y in ys if y % 2 == 0))
