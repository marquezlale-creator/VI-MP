// Shared population (vimp_population on the server, KIND_POPULATION): the server names one player in each area the
// host. The host's game keeps its own people and traffic and shares the nearest of them (at most the server's
// numbers, within its radius) as network entities: people as ENTITY_PED, cars as ENTITY_TRAFFIC claims; the guests
// keep their world empty and see the host's people and cars as copies. This header is the choice of what to share,
// pure C++ and tested by popshare_test.cpp; vimp.cpp finds the candidates and sends their poses.
// Ideas from ReVIved-MP, sixm, gecko-vimp and GotTwoApples (shared NPCs); written for VI:MP.
#pragma once

#include <algorithm>
#include <cstdint>
#include <map>
#include <vector>

namespace popshare {

enum Role : uint8_t { OFF = 0, GUEST = 1, HOST = 2 };

// One person or car near the host: a key for its handle, how far it is (squared metres), and whether it is a car.
struct Seen {
    uint64_t key;
    float d2;
    bool car;
};

struct Plan {
    std::vector<uint64_t> claim;    // to share now
    std::vector<uint64_t> release;  // shared, to let go
};

// Let go: what is no longer seen, or is beyond the radius by a fifth (so one on the edge does not come and go).
// Share: the nearest not yet shared within the radius, while there is room under the limits.
inline Plan plan(std::vector<Seen> seen, const std::map<uint64_t, bool>& shared, float radius, int maxPeds, int maxCars) {
    Plan p;
    const float in2 = radius * radius, out2 = in2 * 1.44f;
    int peds = 0, cars = 0;
    for (const auto& [key, car] : shared) {
        auto f = std::find_if(seen.begin(), seen.end(), [&](const Seen& s) { return s.key == key; });
        if (f == seen.end() || f->d2 > out2) {
            p.release.push_back(key);
            continue;
        }
        ++(car ? cars : peds);
    }
    std::sort(seen.begin(), seen.end(), [](const Seen& a, const Seen& b) { return a.d2 < b.d2; });
    for (const Seen& s : seen) {
        if (s.d2 > in2 || shared.count(s.key)) continue;
        int& n = s.car ? cars : peds;
        if (n >= (s.car ? maxCars : maxPeds)) continue;
        ++n;
        p.claim.push_back(s.key);
    }
    return p;
}

// A handle's bytes as a key (FNV-1a): handles are compared by value, whatever their size in this build.
inline uint64_t keyOf(const void* p, size_t n) {
    uint64_t h = 1469598103934665603ull;
    const auto* b = static_cast<const uint8_t*>(p);
    for (size_t i = 0; i < n; ++i) {
        h ^= b[i];
        h *= 1099511628211ull;
    }
    return h;
}

// KIND_POPULATION's body: role, most people, most cars, radius (u16).
struct Told {
    uint8_t role = OFF;
    int maxPeds = 0, maxCars = 0;
    float radius = 0;
};
inline bool parse(const std::vector<uint8_t>& b, Told& t) {
    if (b.size() < 5 || b[0] > HOST) return false;
    t.role = b[0];
    t.maxPeds = b[1];
    t.maxCars = b[2];
    t.radius = static_cast<float>(b[3] | b[4] << 8);
    return true;
}

}  // namespace popshare
