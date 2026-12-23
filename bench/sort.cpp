#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <tuple>
#include <vector>
struct Item { int64_t group, value; };
int main(int, char **argv) {
    int64_t n = std::atol(argv[1]), x = 12345;
    std::vector<int64_t> xs;
    for (int64_t i = 0; i < n; i++) { x = (x * 1103515245 + 12345) % 2147483648; xs.push_back(x); }
    std::vector<Item> items;
    for (auto v : xs) items.push_back({v % 1000, v});
    // 与衡一样用稳定排序
    std::stable_sort(xs.begin(), xs.end());
    std::stable_sort(items.begin(), items.end(), [](const Item &a, const Item &b) { return std::make_tuple(a.group, -a.value) < std::make_tuple(b.group, -b.value); });
    printf("%ld %ld %ld\n", xs[0], xs[n / 2], xs[n - 1]);
    auto show = [](const Item &i, const char *end) { printf("Item(group=%ld, value=%ld)%s", i.group, i.value, end); };
    show(items[0], " "); show(items[n / 2], " "); show(items[n - 1], "\n");
}
