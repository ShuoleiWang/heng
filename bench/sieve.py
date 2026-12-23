import sys
from math import isqrt

n = int(sys.argv[1])
prime = [True] * (n + 1)
prime[0] = prime[1] = False
for i in range(2, isqrt(n) + 1):
    if prime[i]:
        for j in range(i * i, n + 1, i): prime[j] = False
print(sum(prime))
