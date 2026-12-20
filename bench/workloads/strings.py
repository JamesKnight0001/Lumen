import os

n = int(os.environ["BENCH_N"])
s = ",".join(f"item-{i}" for i in range(n))
print(sum(len(p) for p in s.split(",")))
