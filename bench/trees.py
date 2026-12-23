import sys

class Tree:
    __slots__ = ("left", "right")
    def __init__(self, left, right): self.left, self.right = left, right

def build(depth):
    if depth == 0: return Tree(None, None)
    return Tree(build(depth - 1), build(depth - 1))

def count(t):
    n = 1
    if t.left: n += count(t.left)
    if t.right: n += count(t.right)
    return n

top = int(sys.argv[1])
print("stretch", count(build(top + 1)))
long = build(top)
for d in range(4, top + 1, 4):
    n = 1 << (top - d + 4)
    total = 0
    for _ in range(n): total += count(build(d))
    print(n, "trees of depth", d, "check", total)
print("long lived", count(long))
