import os

n = int(os.environ["BENCH_N"])
k = n // 10
m = {}
for i in range(n):
    m[i % k] = i
print(sum(m[j] for j in range(k)))
