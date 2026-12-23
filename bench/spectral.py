import sys
from math import sqrt

def a(i, j): return 1.0 / ((i + j) * (i + j + 1) // 2 + i + 1)
def mul_av(v): return [sum(a(i, j) * x for j, x in enumerate(v)) for i in range(len(v))]
def mul_atv(v): return [sum(a(j, i) * x for j, x in enumerate(v)) for i in range(len(v))]
def mul_at_av(v): return mul_atv(mul_av(v))

n = int(sys.argv[1])
u = [1.0] * n
for _ in range(10):
    v = mul_at_av(u)
    u = mul_at_av(v)
uv = sum(x * y for x, y in zip(u, v))
vv = sum(y * y for y in v)
print(f"{sqrt(uv / vv):.9f}")
