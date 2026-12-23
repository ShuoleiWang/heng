import sys

def fannkuch(n):
    p = list(range(n))
    count = [0] * n
    checksum = most = 0
    r = n
    even = True
    while True:
        while r != 1:
            count[r - 1] = r
            r -= 1
        q = p[:]
        flips = 0
        while q[0] != 0:
            i, j = 0, q[0]
            while i < j:
                q[i], q[j] = q[j], q[i]
                i += 1
                j -= 1
            flips += 1
        most = max(most, flips)
        checksum += flips if even else -flips
        while True:
            if r == n: return checksum, most
            p.insert(r, p.pop(0))
            count[r] -= 1
            if count[r] > 0: break
            r += 1
        even = not even

n = int(sys.argv[1])
checksum, most = fannkuch(n)
print(checksum)
print(f"Pfannkuchen({n}) = {most}")
