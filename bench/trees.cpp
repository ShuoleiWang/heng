#include <cstdio>
#include <cstdlib>
#include <memory>
struct Tree { std::unique_ptr<Tree> left, right; };
std::unique_ptr<Tree> build(long d) { auto t = std::make_unique<Tree>(); if (d) { t->left = build(d - 1); t->right = build(d - 1); } return t; }
long count(const Tree &t) { long n = 1; if (t.left) n += count(*t.left); if (t.right) n += count(*t.right); return n; }
int main(int, char **argv) {
    long max = std::atol(argv[1]);
    printf("stretch %ld\n", count(*build(max + 1)));
    auto lng = build(max);
    for (long d = 4; d <= max; d += 4) { long n = 1L << (max - d + 4), total = 0; for (long i = 0; i < n; i++) total += count(*build(d)); printf("%ld trees of depth %ld check %ld\n", n, d, total); }
    printf("long lived %ld\n", count(*lng));
}
