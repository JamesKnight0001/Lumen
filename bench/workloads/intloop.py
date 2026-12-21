import os

n = int(os.environ["BENCH_N"])
acc = 7
for i in range(n):
    acc = (acc * 31 + i) % 1000003
print(acc)
