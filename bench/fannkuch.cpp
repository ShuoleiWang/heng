#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <numeric>
#include <utility>
#include <vector>
static std::pair<int64_t, int64_t> fannkuch(int64_t n) {
    std::vector<int64_t> p(n), q(n), count(n);
    std::iota(p.begin(), p.end(), 0);
    int64_t checksum = 0, most = 0, r = n;
    bool even = true;
    while (true) {
        while (r != 1) { count[r - 1] = r; r--; }
        q = p;
        int64_t flips = 0;
        while (q[0] != 0) {
            for (int64_t i = 0, j = q[0]; i < j; i++, j--) std::swap(q[i], q[j]);
            flips++;
        }
        most = std::max(most, flips);
        checksum += even ? flips : -flips;
        while (true) {
            if (r == n) return {checksum, most};
            int64_t first = p[0];
            for (int64_t i = 0; i < r; i++) p[i] = p[i + 1];
            p[r] = first;
            if (--count[r] > 0) break;
            r++;
        }
        even = !even;
    }
}
int main(int, char **argv) {
    int64_t n = std::atol(argv[1]);
    auto [sum, most] = fannkuch(n);
    printf("%ld\nPfannkuchen(%ld) = %ld\n", sum, n, most);
}
