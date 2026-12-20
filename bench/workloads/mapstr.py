import os

rounds = int(os.environ["BENCH_N"])
words = [f"w{i % 997}" for i in range(5000)]
counts = {}
for _ in range(rounds):
    for w in words:
        counts[w] = counts.get(w, 0) + 1
print(len(counts))
print(counts["w5"])
