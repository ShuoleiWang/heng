import sys

with open(sys.argv[1], encoding="utf-8") as f: text = f.read()
counts = {}
for w in text.split(): counts[w] = counts.get(w, 0) + 1
rows = sorted(counts.items(), key=lambda r: (-r[1], r[0]))
for w, n in rows[:10]: print(w, n)
print(len(rows))
