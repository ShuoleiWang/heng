#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
using Matrix = std::vector<std::vector<double>>;
static Matrix matrix(int64_t n, int64_t seed) {
    Matrix m(n, std::vector<double>(n));
    for (int64_t i = 0; i < n; i++) for (int64_t j = 0; j < n; j++) m[i][j] = (double)((i * j + seed) % 10);
    return m;
}
static Matrix mul(const Matrix &a, const Matrix &b) {
    size_t n = a.size();
    Matrix c(n, std::vector<double>(n));
    for (size_t i = 0; i < n; i++)
        for (size_t k = 0; k < n; k++) {
            double x = a[i][k];
            for (size_t j = 0; j < n; j++) c[i][j] += x * b[k][j];
        }
    return c;
}
int main(int, char **argv) {
    int64_t n = std::atol(argv[1]);
    Matrix c = mul(matrix(n, 1), matrix(n, 2));
    double s = 0;
    for (auto &r : c) for (double x : r) s += x;
    printf("%.1f\n", s);
}
