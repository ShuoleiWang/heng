import sys

def matrix(n, seed): return [[float((i * j + seed) % 10) for j in range(n)] for i in range(n)]

def mul(a, b):
    n = len(a)
    c = [[0.0] * n for _ in range(n)]
    for i in range(n):
        row = c[i]
        for k in range(n):
            x, other = a[i][k], b[k]
            for j in range(n): row[j] += x * other[j]
    return c

n = int(sys.argv[1])
print(sum(sum(r) for r in mul(matrix(n, 1), matrix(n, 2))))
