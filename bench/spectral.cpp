#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
using Vec = std::vector<double>;
static double a(int64_t i, int64_t j) { return 1.0 / (double)((i + j) * (i + j + 1) / 2 + i + 1); }
static void mul_av(const Vec &v, Vec &out) {
    for (size_t i = 0; i < v.size(); i++) { double s = 0; for (size_t j = 0; j < v.size(); j++) s += a(i, j) * v[j]; out[i] = s; }
}
static void mul_atv(const Vec &v, Vec &out) {
    for (size_t i = 0; i < v.size(); i++) { double s = 0; for (size_t j = 0; j < v.size(); j++) s += a(j, i) * v[j]; out[i] = s; }
}
static void mul_at_av(const Vec &v, Vec &out, Vec &tmp) { mul_av(v, tmp); mul_atv(tmp, out); }
int main(int, char **argv) {
    size_t n = std::atol(argv[1]);
    Vec u(n, 1.0), v(n, 0.0), tmp(n, 0.0);
    for (int i = 0; i < 10; i++) { mul_at_av(u, v, tmp); mul_at_av(v, u, tmp); }
    double uv = 0, vv = 0;
    for (size_t i = 0; i < n; i++) { uv += u[i] * v[i]; vv += v[i] * v[i]; }
    printf("%.9f\n", std::sqrt(uv / vv));
}
