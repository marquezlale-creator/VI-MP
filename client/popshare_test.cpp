// popshare_test: what a population host shares (popshare.h). No game.
#include "popshare.h"

#include <cstdio>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}
static bool has(const std::vector<uint64_t>& v, uint64_t k) {
    for (uint64_t x : v)
        if (x == k) return true;
    return false;
}

int main() {
    using popshare::Seen;
    // People at 10, 20, 30 m and a car at 15 m; room for 2 people and 1 car within 50 m.
    std::vector<Seen> seen = {{1, 100, false}, {2, 400, false}, {3, 900, false}, {4, 225, true}, {5, 3600, false}};
    std::map<uint64_t, bool> shared;
    auto p = popshare::plan(seen, shared, 50, 2, 1);
    check(p.claim.size() == 3 && has(p.claim, 1) && has(p.claim, 2) && has(p.claim, 4) && p.release.empty(), "the nearest, within the limits");
    shared = {{1, false}, {2, false}, {4, true}};
    p = popshare::plan(seen, shared, 50, 2, 1);
    check(p.claim.empty() && p.release.empty(), "full: nothing changes");
    // Person 1 walks to 55 m: still within 50 * 1.2, kept; at 61 m, let go, and 3 takes its place.
    seen[0].d2 = 55 * 55;
    p = popshare::plan(seen, shared, 50, 2, 1);
    check(p.claim.empty() && p.release.empty(), "kept just past the edge");
    seen[0].d2 = 61 * 61;
    p = popshare::plan(seen, shared, 50, 2, 1);
    check(p.release.size() == 1 && p.release[0] == 1 && p.claim.size() == 1 && p.claim[0] == 3, "let go past the edge, the next one shared");
    // The car is gone from the game: let go.
    seen.erase(seen.begin() + 3);
    p = popshare::plan(seen, shared, 50, 2, 1);
    check(has(p.release, 4), "gone: let go");
    check(popshare::keyOf("ab", 2) != popshare::keyOf("ba", 2) && popshare::keyOf("ab", 2) == popshare::keyOf("ab", 2), "keys");
    popshare::Told t;
    check(popshare::parse({2, 8, 4, 120, 0}, t) && t.role == popshare::HOST && t.maxPeds == 8 && t.maxCars == 4 && t.radius == 120.0f, "the server's message");
    check(!popshare::parse({7, 0, 0, 0, 0}, t) && !popshare::parse({1, 2}, t), "a bad one");
    return g_fail ? 1 : 0;
}
