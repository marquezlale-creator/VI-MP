// filecache_test: filecache.h, the resource files kept between visits, in a folder of its own. No game.
#include "filecache.h"

#include <chrono>
#include <cstdio>
#include <thread>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}

int main() {
    namespace fs = std::filesystem;
    fs::path dir = fs::temp_directory_path() / "vimp-filecache-test";
    std::error_code ec;
    fs::remove_all(dir, ec);
    filecache::Cache c(dir, 3000);
    check(c.list(100).empty(), "empty at first");
    std::string a(1000, 'a'), b(1000, 'b');
    c.put(a);
    c.put(b);
    c.put(a);  // again: still one copy
    auto ha = sha::sha256(reinterpret_cast<const uint8_t*>(a.data()), a.size());
    auto hb = sha::sha256(reinterpret_cast<const uint8_t*>(b.data()), b.size());
    auto l = c.list(100);
    check(l.size() == 2, "two files kept");
    check(std::find(l.begin(), l.end(), filecache::prefix(ha)) != l.end(), "listed by their prefix");
    std::string got;
    check(c.get(ha, got) && got == a, "a kept file comes back");
    // A file changed on disk no longer hashes to its name: not used.
    { std::ofstream f(dir / filecache::hex(hb), std::ios::binary | std::ios::trunc); f << "tampered"; }
    check(!c.get(hb, got), "a changed file is not used");
    std::array<uint8_t, 32> none{};
    check(!c.get(none, got), "a missing file is not there");
    // Past the limit the oldest go.
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    c.put(std::string(1500, 'c'));
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    c.put(std::string(1500, 'd'));
    uint64_t total = 0;
    for (auto& e : fs::directory_iterator(dir)) total += e.file_size();
    check(total <= 3000, "the folder stays within its limit");
    check(!c.get(ha, got), "the oldest went first");
    check(filecache::prefix(ha) == (uint64_t(ha[0]) | uint64_t(ha[1]) << 8 | uint64_t(ha[7]) << 56 | uint64_t(ha[2]) << 16 | uint64_t(ha[3]) << 24 | uint64_t(ha[4]) << 32 | uint64_t(ha[5]) << 40 | uint64_t(ha[6]) << 48), "prefix is little-endian, as the server reads it");
    filecache::Cache off;
    off.put(a);
    check(!off.enabled() && off.list(10).empty(), "no folder: nothing kept");
    fs::remove_all(dir, ec);
    return g_fail ? 1 : 0;
}
