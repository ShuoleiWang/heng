#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
int main(int, char **argv) {
    int64_t n = std::atol(argv[1]);
    std::vector<char> prime(n + 1, true);
    prime[0] = prime[1] = false;
    for (int64_t i = 2; i * i <= n; i++)
        if (prime[i]) for (int64_t j = i * i; j <= n; j += i) prime[j] = false;
    printf("%ld\n", (long)std::count(prime.begin(), prime.end(), true));
}
