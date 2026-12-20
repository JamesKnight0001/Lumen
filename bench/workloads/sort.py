import os

n = int(os.environ["BENCH_N"])
xs = []
seed = 12345
for _ in range(n):
    seed = (seed * 1103515245 + 12345) % 2147483648
    xs.append(seed % 1000000)
xs.sort()
print(xs[0])
print(xs[n // 2])
