#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <fstream>
#include <iterator>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>
int main(int, char **argv) {
    std::ifstream f(argv[1], std::ios::binary | std::ios::ate);
    std::string text(f.tellg(), '\0');
    f.seekg(0);
    f.read(text.data(), text.size());
    std::unordered_map<std::string_view, int64_t> counts;
    std::string_view s = text;
    auto space = [](char c) { return c == ' ' || (c >= 9 && c <= 13); };
    for (size_t i = 0; i < s.size();) {
        while (i < s.size() && space(s[i])) i++;
        size_t j = i;
        while (j < s.size() && !space(s[j])) j++;
        if (j > i) counts[s.substr(i, j - i)]++;
        i = j;
    }
    std::vector<std::pair<std::string_view, int64_t>> rows(counts.begin(), counts.end());
    std::sort(rows.begin(), rows.end(), [](auto &a, auto &b) { return a.second != b.second ? a.second > b.second : a.first < b.first; });
    for (size_t i = 0; i < 10 && i < rows.size(); i++) printf("%.*s %ld\n", (int)rows[i].first.size(), rows[i].first.data(), rows[i].second);
    printf("%zu\n", rows.size());
}
