// "clearworld" in the chat (also "clearworld peds", "clearworld cars"): deletes, once, the game's own people and
// cars within 150 m, a few a frame. players_only=1 lowers the densities and CLEAR_AREA, but people and parked cars
// stay (8 to 32 people and 0 to 16 cars within 150 m, 2026-12-10); this is the hand that takes them away.
// clear_world_every=N (seconds, 0 by default: off) runs it again every N seconds.
//
// Included inside vimp.cpp's namespace, after population.h (its pool walk and position reader).
//
// The handles. The pools give the game's own entity pointers, not the 16-byte references natives take. The game
// makes a reference of a pointer with one function, 0x2A6520(entity, Entity* out, int mode), read from the dump
// (build 1.0.2.1): GET_VEHICLE_PED_IS_USING's handler (0x4BF5050) finds the vehicle's pointer and ends in
// `jmp 0x2A6520` with mode 2 (an existing reference if the entity has one: 0x512AEA0; else a new one: 0x445690).
// 434 calls and 69 jumps to it in .text. Every reference made is checked both ways before use: the game's own
// resolver (+0xC51680, what GET_ENTITY_MODEL uses) must give the same pointer back, and DOES_ENTITY_EXIST must say
// yes. Before anything, our own ped: its pointer made into a reference must equal PLAYER_PED_ID(), or nothing is
// touched. GET_PED_NEARBY_PEDS / _VEHICLES write into a script array whose layout with 16-byte references is not
// known (a wrong guess writes past our buffer), _GET_ENTITIES_NEAR_POINT is a guess in the table, and
// GET_CLOSEST_VEHICLE is not used.
//
// Never deleted: our ped and the car it is in, our cars, the remote players' and cars' copies (and the cars
// they sit in), the mirror's, any player, anything a script marked as a mission entity (it belongs to a script),
// and anyone in one of the cars kept. Only the game's own ambient people and cars.
//
// The log: "clearworld: start" and "clearworld: done" (a start with no done: the game went down in between),
// before and after counts within 150 m, one line per entity deleted (model, distance), what was skipped and why,
// and every native that failed.
#pragma once

namespace clearworld {

constexpr float kRadius = 150.0f;
constexpr int kPerFrame = 4;
constexpr size_t kMakeRefRva = 0x2A6520;

struct Target {
    Entity ref;
    uintptr_t ptr = 0;
    bool vehicle = false;
    uint64_t model = 0;
    float dist = 0;
};

struct Job {
    bool on = false;
    bool peds = true, cars = true;
    std::vector<Target> list;
    size_t at = 0;
    int deleted = 0, failed = 0, gone = 0, occupied = 0;
    int skipOwn = 0, skipRemote = 0, skipMission = 0, skipPlayer = 0, skipFar = 0, skipBad = 0;
    int beforePeds = 0, beforeVehs = 0;
    uint64_t doneAt = 0;  // the "after" count 1 s later
    bool afterSaid = true;
    const char* why = "";
} g;

uint64_t g_lastAuto = 0;
bool g_refBroken = false;

bool guardedMakeRef(uintptr_t obj, Entity& out) {
    out = Entity{};
    uintptr_t base = reinterpret_cast<uintptr_t>(getGameBase());
    if (!base || !obj) return false;
    using Fn = void (*)(uintptr_t, Entity*, int);
    __try {
        reinterpret_cast<Fn>(base + kMakeRefRva)(obj, &out, 2);
        return out.valid();
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// A reference for a pool pointer, checked both ways; false: not usable.
bool refOf(uintptr_t obj, Entity& out) {
    if (!guardedMakeRef(obj, out)) return false;
    return resolveEntity(&out) == obj && ENTITY::DOES_ENTITY_EXIST(out);
}

bool guardedBool(uint64_t hash, Entity e, bool& out) {
    __try {
        out = vh::invoke<BOOL>(hash, e) != 0;
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

void countNear(Ped me, int& peds, int& vehs) {
    if (population::g.posAt == -1) population::findPos(me);
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    int all = 0;
    peds = population::nearCount(3, at, kRadius, all);
    vehs = population::nearCount(2, at, kRadius, all);
}

// The pointers never to touch.
std::unordered_set<uintptr_t> keptPointers(Ped me, int& n, std::unordered_set<uintptr_t>& ours) {
    std::unordered_set<uintptr_t> keep;
    bool mineNow = true;
    auto add = [&](Entity e) {
        if (!e.valid()) return;
        if (uintptr_t p = resolveEntity(&e)) {
            keep.insert(p);
            if (mineNow) ours.insert(p);
        }
    };
    auto addWithCar = [&](Ped p) {
        add(p);
        if (p.valid() && PED::IS_PED_IN_ANY_VEHICLE(p, FALSE, FALSE, FALSE))
            add(vh::invoke<Entity>(0xE5D157829F6B52FEull, p, FALSE));  // GET_VEHICLE_PED_IS_USING
    };
    addWithCar(me);
    for (auto& [l, mv] : g_myVehicles) add(mv.veh);
    mineNow = false;
    for (auto& [id, rm] : g_remotes) {
        if (!rm.spawned) continue;
        if (rm.kind == ENTITY_VEHICLE || rm.kind == ENTITY_OBJECT) add(rm.ped);
        else addWithCar(rm.ped);
    }
    n = static_cast<int>(keep.size());
    return keep;
}

bool start(Ped me, bool peds, bool cars, const char* why) {
    if (g.on) {
        logf("clearworld: already clearing: not started again");
        kit::chatLine("clearworld", "already clearing", kit::kSun);
        return false;
    }
    if (getGameVersion() != 1794606036u) {
        logf("clearworld: only build 1.0.2.1 is known (0x2A6520); nothing done");
        kit::chatLine("clearworld", "only game build 1.0.2.1 is known: nothing done", kit::kSun);
        return false;
    }
    if (g_refBroken) {
        logf("clearworld: off since the reference check failed: nothing done");
        kit::chatLine("clearworld", "off: the reference check failed earlier (see the log)", kit::kSun);
        return false;
    }
    Job j;
    j.peds = peds;
    j.cars = cars;
    j.why = why;
    countNear(me, j.beforePeds, j.beforeVehs);
    logf("clearworld: start (%s, %s%s): %d people, %d vehicles within %.0f m", why, peds ? "people" : "",
         cars ? (peds ? " and cars" : "cars") : "", j.beforePeds, j.beforeVehs, kRadius);
    // Our own ped first: its pointer made into a reference must be PLAYER_PED_ID(), else the function is not what
    // we read and nothing is touched again this run.
    uintptr_t mine = resolveEntity(&me);
    Entity back;
    bool made = guardedMakeRef(mine, back);
    if (!mine || !made || back != me) {
        g_refBroken = true;
        logf("clearworld: our ped's pointer %p made into a reference gave %016llX:%016llX (%s), PLAYER_PED_ID() is "
             "%016llX:%016llX: the reference function is not what we think; nothing deleted, clearworld off",
             reinterpret_cast<void*>(mine), (unsigned long long)back.a, (unsigned long long)back.b, made ? "made" : "failed",
             (unsigned long long)me.a, (unsigned long long)me.b);
        logf("clearworld: done (nothing deleted)");
        kit::chatLine("clearworld", "the reference check failed: nothing deleted (see the log)", kit::kSun);
        return false;
    }
    int keptN = 0;
    std::unordered_set<uintptr_t> ours;
    auto keep = keptPointers(me, keptN, ours);
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    // People before cars: a car's driver goes first, then the car.
    for (int type : {3, 2}) {
        if ((type == 3 && !peds) || (type == 2 && !cars)) continue;
        for (uintptr_t p : poolEntries(type, 8192)) {
            float x = 0, y = 0, z = 0;
            if (population::g.posAt < 0 || !population::entityPos(p, x, y, z)) {
                ++j.skipBad;
                continue;
            }
            float d = std::sqrt((x - at.x) * (x - at.x) + (y - at.y) * (y - at.y) + (z - at.z) * (z - at.z));
            if (d > kRadius) {
                ++j.skipFar;
                continue;
            }
            if (keep.count(p)) {
                ++(ours.count(p) ? j.skipOwn : j.skipRemote);
                continue;
            }
            Target t;
            t.ptr = p;
            t.vehicle = type == 2;
            t.dist = d;
            if (!refOf(p, t.ref)) {
                ++j.skipBad;
                continue;
            }
            bool mission = false, player = false;
            if (!guardedBool(0xB24B442EEC7E6F09ull, t.ref, mission)) {  // IS_ENTITY_A_MISSION_ENTITY
                logf("clearworld: IS_ENTITY_A_MISSION_ENTITY failed (guarded) on %p: skipped", reinterpret_cast<void*>(p));
                ++j.skipBad;
                continue;
            }
            if (mission) {
                ++j.skipMission;
                continue;
            }
            if (type == 3) {
                if (!guardedBool(0x73934974EDACB3CBull, t.ref, player) || player) {  // IS_PED_A_PLAYER
                    ++j.skipPlayer;
                    continue;
                }
                // In a car we keep (a passenger of a remote's copy, say): stays.
                if (PED::IS_PED_IN_ANY_VEHICLE(t.ref, FALSE, FALSE, FALSE)) {
                    Entity v = vh::invoke<Entity>(0xE5D157829F6B52FEull, t.ref, FALSE);
                    uintptr_t vp = v.valid() ? resolveEntity(&v) : 0;
                    if (vp && keep.count(vp)) {
                        ++j.skipRemote;
                        continue;
                    }
                }
            }
            t.model = modelOf(t.ref);
            j.list.push_back(t);
        }
    }
    logf("clearworld: %zu to delete; skipped %d ours, %d remote players' and cars' (and their cars), %d mission "
         "entities, %d players, %d beyond %.0f m, %d unreadable or not resolving (%d pointers kept)",
         j.list.size(), j.skipOwn, j.skipRemote, j.skipMission, j.skipPlayer, j.skipFar, kRadius, j.skipBad, keptN);
    j.on = true;
    g = std::move(j);
    if (g.list.empty()) {
        g.on = false;
        g.doneAt = nowMs();
        g.afterSaid = false;
        logf("clearworld: done: nothing to delete");
    }
    return true;
}

bool guardedDelete(Entity ref, bool vehicle) {
    __try {
        ENTITY::SET_ENTITY_AS_MISSION_ENTITY(ref, TRUE, TRUE);
        Entity r = ref;  // the DELETE_* natives take the address of a reference and clear it
        if (vehicle) vh::invoke<void>(0x73B58F071DF56F62ull, reinterpret_cast<Any>(&r));  // DELETE_VEHICLE
        else PED::DELETE_PED(reinterpret_cast<Any>(&r));
        if (ENTITY::DOES_ENTITY_EXIST(ref)) {
            r = ref;
            ENTITY::DELETE_ENTITY(reinterpret_cast<Any>(&r));
        }
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// Every frame, from tick().
void step(Ped me, uint64_t now) {
    if (g.on) {
        for (int k = 0; k < kPerFrame && g.at < g.list.size(); ++k, ++g.at) {
            Target& t = g.list[g.at];
            // Still the same entity (a frame or more since the list was made)?
            if (resolveEntity(&t.ref) != t.ptr || !ENTITY::DOES_ENTITY_EXIST(t.ref)) {
                ++g.gone;
                continue;
            }
            // A car with someone still in it (a person we kept, or one whose deletion failed) stays.
            if (t.vehicle) {
                Entity who;
                for (int seat = -1; seat <= 6 && !who.valid(); ++seat) {
                    Entity p = pedInSeat(t.ref, seat);
                    if (p.valid() && ENTITY::DOES_ENTITY_EXIST(p)) who = p;
                }
                if (who.valid()) {
                    ++g.occupied;
                    logf("clearworld: vehicle model 0x%016llX at %.1f m kept: someone is still in it", (unsigned long long)t.model,
                         t.dist);
                    continue;
                }
            }
            if (!guardedDelete(t.ref, t.vehicle)) {
                ++g.failed;
                logf("clearworld: deleting %s model 0x%016llX at %.1f m failed (guarded)", t.vehicle ? "vehicle" : "ped",
                     (unsigned long long)t.model, t.dist);
                continue;
            }
            if (ENTITY::DOES_ENTITY_EXIST(t.ref)) {
                ++g.failed;
                logf("clearworld: %s model 0x%016llX at %.1f m is still there after DELETE", t.vehicle ? "vehicle" : "ped",
                     (unsigned long long)t.model, t.dist);
                continue;
            }
            ++g.deleted;
            logf("clearworld: deleted %s model 0x%016llX at %.1f m", t.vehicle ? "vehicle" : "ped", (unsigned long long)t.model,
                 t.dist);
        }
        if (g.at >= g.list.size()) {
            g.on = false;
            g.doneAt = now;
            g.afterSaid = false;
            logf("clearworld: done: %zu tried, %d deleted, %d failed, %d gone before their turn, %d cars kept with someone "
                 "in them", g.list.size(), g.deleted, g.failed, g.gone, g.occupied);
            char b[96];
            snprintf(b, sizeof b, "deleted %d of %zu (%d failed)", g.deleted, g.list.size(), g.failed);
            kit::chatLine("clearworld", b, kit::kSun);
        }
        return;
    }
    if (!g.afterSaid && now - g.doneAt >= 1000 && me.valid()) {
        g.afterSaid = true;
        int peds = 0, vehs = 0;
        countNear(me, peds, vehs);
        logf("clearworld: 1 s after: %d people, %d vehicles within %.0f m (before: %d, %d)", peds, vehs, kRadius,
             g.beforePeds, g.beforeVehs);
    }
    if (g_cfg.clearWorldEvery > 0 && me.valid() && !DLC::GET_IS_LOADING_SCREEN_ACTIVE() && CAM::IS_SCREEN_FADED_IN()) {
        if (!g_lastAuto) g_lastAuto = now;  // the first one N s after the world is up
        if (now - g_lastAuto >= static_cast<uint64_t>(g_cfg.clearWorldEvery) * 1000) {
            g_lastAuto = now;
            start(me, true, true, "clear_world_every");
        }
    }
}

// "clearworld", "clearworld peds", "clearworld cars" (with or without a slash).
bool command(const std::string& line) {
    std::string l = line;
    if (!l.empty() && l[0] == '/') l.erase(0, 1);
    if (l.rfind("clearworld", 0) != 0) return false;
    std::string arg = l.size() > 10 ? l.substr(10) : "";
    while (!arg.empty() && arg[0] == ' ') arg.erase(0, 1);
    bool peds = arg.empty() || arg == "peds" || arg == "people";
    bool cars = arg.empty() || arg == "cars" || arg == "vehicles";
    if (!peds && !cars) {
        kit::chatLine("clearworld", "clearworld, clearworld peds or clearworld cars", kit::kSun);
        return true;
    }
    logf("clearworld: asked in the chat (%s)", line.c_str());
    Ped me = PLAYER::PLAYER_PED_ID();
    if (!me.valid()) {
        logf("clearworld: PLAYER_PED_ID invalid: nothing done");
        kit::chatLine("clearworld", "no ped of ours yet: nothing done", kit::kSun);
        return true;
    }
    if (start(me, peds, cars, "chat")) {
        char b[96];
        snprintf(b, sizeof b, "deleting %zu within %.0f m (log: clearworld)", g.list.size(), kRadius);
        if (!g.list.empty()) kit::chatLine("clearworld", b, kit::kSun);
        else kit::chatLine("clearworld", "nothing to delete", kit::kSun);
    }
    return true;
}

}  // namespace clearworld
