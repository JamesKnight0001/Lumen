import os

n = int(os.environ["BENCH_N"])
x = 0.0
total = 0.0
for _ in range(n):
    x = x * 0.999999 + 0.5
    total += x
print(int(total))
