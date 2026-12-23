import sys
from collections import namedtuple

Item = namedtuple("Item", "group value")
n = int(sys.argv[1])
x = 12345
xs = []
for _ in range(n):
    x = (x * 1103515245 + 12345) % 2147483648
    xs.append(x)
items = [Item(v % 1000, v) for v in xs]
xs.sort()
items.sort(key=lambda t: (t.group, -t.value))
print(xs[0], xs[n // 2], xs[-1])
print(items[0], items[n // 2], items[-1])
