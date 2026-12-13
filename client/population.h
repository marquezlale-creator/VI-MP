// players_only=1 (VIMP_PLAYERS_ONLY, on by default): a world with players only, so sync work sees players and
// nothing else. Each game has its own people and traffic: what one player sees parked or driving by is not in
// the other's game, and a car one of them takes is still parked in the other's (two cars in one spot).
//
// Included inside vimp.cpp's namespace, after freeroam.h (it reads freeroam's settings so it does not undo them).
// What it does:
// - Every frame: people, scenario people, ambient people, traffic, random and parked car densities at 0
//   (freeroam_peds / freeroam_cars, when freeroam=1 sets them, win).
// - Once: no random trains, boats or police cars.
// - Once the world is up, then every 60 s: CLEAR_AREA around us (the game's own people and cars; mission entities,
//   which our copies of players and their cars and the cars we drive are, stay).
// - Also every frame the ambient traffic's range at 0, and once DISABLE_AMBIENT_ROAD_POPULATION (VI's own
//   natives; guarded, their arguments are a guess). The density natives alone did not lower anything in the test
//   of 2026-12-10 (52 people and 42 vehicles in the pools at the start, 191 and 278 an hour later).
// - empty_world=1 (default), with players_only=1: once the world is up, a population sphere over the whole map with
//   no people and no traffic (_INSERT_POP_MULTIPLIER_SPHERE, radius 30 km) and the vehicle generators (the cars
//   parked along the streets) off over the whole map (SET_ALL_VEHICLE_GENERATORS_ACTIVE_IN_AREA), the generators
//   again with every clear. Both are GTA V's signatures: each is looked up in this game's native table first and
//   called under a guard; one that faults is not called again. From elaaabozak's VI-MP (see below).
// - The measure: "population: N people, M vehicles within 150 m (pools P, V)" in vimp.log: the game's entity
//   pools walked, each entity's position read where our own ped's is (found once by looking for our coordinates
//   in it), so it counts what the player can see; players and our copies included. Before the first clear, 10 s
//   after it, and every 60 s.
//
// The population sphere and the generators (StopPopulationGuarded) are taken from elaaabozak's VI-MP
// (https://github.com/elaaabozak/VI-MP, commit 6a80b04, plugin/vimp_sync.cpp), GPL-3.0-or-later, Copyright (c)
// elaaabozak and the VI-MP contributors. Changed: each native is checked with nativeExists first, the two are guarded
// apart, and the sphere is removed again if empty_world is turned off while playing (players_only=0 never adds it).
#pragma once

namespace population {

struct State {
    bool started = false;
    uint64_t upSince = 0, lastClear = 0, lastCount = 0;
    int clears = 0;
    bool afterLogged = false;
    int posAt = -1;       // where an entity keeps its position (-1: not looked for, -2: not found)
    int beforePeds = 0, beforeVehs = 0;  // within 150 m just before a clear, for "cleared: N fewer"
    bool oneSecLogged = true;
    bool roadsOff = false;
} g;

// Our ped's position inside its entity: three floats within 0.5 m of our coordinates, either in the entity itself
// (up to +0x1000) or one pointer away (a pointer in its first 0x200 bytes, then up to +0x200 into what it points
// at: a transform kept apart). Found once; "population: an entity's position is at ..." in the log.
int g_posPtr = -1;  // -1: in the entity itself; else the pointer's offset and posAt is into what it points at

bool posNear(uintptr_t a, const Vector3& at) {
    float x = 0, y = 0, z = 0;
    if (!readF32(a, x) || !readF32(a + 4, y) || !readF32(a + 8, z)) return false;
    return std::fabs(x - at.x) < 0.5f && std::fabs(y - at.y) < 0.5f && std::fabs(z - at.z) < 0.5f;
}

void findPos(Ped me) {
    uintptr_t e = resolveEntity(&me);
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    g.posAt = -2;
    if (!e) {
        logf("population: our ped did not resolve to an entity; counting whole pools");
        return;
    }
    for (int o = 0; o < 0x1000 && g.posAt < 0; o += 4)
        if (posNear(e + o, at)) g.posAt = o, g_posPtr = -1;
    for (int a = 0; a < 0x200 && g.posAt < 0; a += 8) {
        uint64_t q = 0;
        if (!readU64(e + a, q) || !plausiblePtr(q)) continue;
        for (int o = 0; o < 0x200; o += 4)
            if (posNear(q + o, at)) { g.posAt = o, g_posPtr = a; break; }
    }
    if (g.posAt >= 0 && g_posPtr < 0) logf("population: an entity's position is at +0x%X (from our ped)", g.posAt);
    else if (g.posAt >= 0) logf("population: an entity's position is at [+0x%X]+0x%X (from our ped)", g_posPtr, g.posAt);
    else logf("population: our position (%.1f %.1f %.1f) not found in our entity at %p; counting whole pools", at.x, at.y, at.z,
              reinterpret_cast<void*>(e));
}

bool entityPos(uintptr_t e, float& x, float& y, float& z) {
    uintptr_t base = e;
    if (g_posPtr >= 0) {
        uint64_t q = 0;
        if (!readU64(e + g_posPtr, q) || !plausiblePtr(q)) return false;
        base = q;
    }
    return readF32(base + g.posAt, x) && readF32(base + g.posAt + 4, y) && readF32(base + g.posAt + 8, z);
}

int nearCount(int type, const Vector3& at, float radius, int& total) {
    auto all = poolEntries(type, 8192);
    total = static_cast<int>(all.size());
    if (g.posAt < 0) return total;
    int n = 0;
    for (uintptr_t e : all) {
        float x = 0, y = 0, z = 0;
        if (!entityPos(e, x, y, z)) continue;
        float dx = x - at.x, dy = y - at.y, dz = z - at.z;
        n += dx * dx + dy * dy + dz * dz <= radius * radius;
    }
    return n;
}

void count(Ped me, const char* when) {
    if (g.posAt == -1) findPos(me);
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    int pedsAll = 0, vehsAll = 0;
    int peds = nearCount(3, at, 150.f, pedsAll), vehs = nearCount(2, at, 150.f, vehsAll);
    if (!std::strcmp(when, "1 s after clearing")) {
        logf("population: the clear took away %d people and %d vehicles within 150 m (%d and %d left)", g.beforePeds - peds,
             g.beforeVehs - vehs, peds, vehs);
        return;
    }
    if (std::strstr(when, "before clearing")) g.beforePeds = peds, g.beforeVehs = vehs;
    logf("population: %d people, %d vehicles within 150 m (pools %d, %d) (%s)", peds, vehs, pedsAll, vehsAll, when);
}

// VI's own switches for traffic; guarded, as their arguments are a guess (GTAVI-Native-Database).
bool guardedRoadsOff() {
    __try {
        vh::invoke<void>(0x577DA37A39233D5Cull, TRUE, TRUE);  // DISABLE_AMBIENT_ROAD_POPULATION
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
// empty_world: the population sphere (its id, -1 none) and the vehicle generators.
constexpr uint64_t kInsertPopSphere = 0x2E89A454BD6A8373ull;  // _INSERT_POP_MULTIPLIER_SPHERE(pos, radius, peds, cars, bool, bool) -> id
constexpr uint64_t kRemovePopSphere = 0xE6869BECDD8F2403ull;  // _REMOVE_POP_MULTIPLIER_SPHERE(id, bool)
constexpr uint64_t kGeneratorsInArea = 0x62AF3F33444ECB04ull;  // SET_ALL_VEHICLE_GENERATORS_ACTIVE_IN_AREA(min, max, bool, bool)
struct Empty {
    int sphere = -1;
    bool sphereBroken = false, generatorsBroken = false, said = false;
} g_empty;

bool guardedPopSphere(int& id) {
    __try {
        id = vh::invoke<int>(kInsertPopSphere, Vector3{}, 30000.0f, 0.0f, 0.0f, FALSE, FALSE);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool guardedRemovePopSphere(int id) {
    __try {
        vh::invoke<void>(kRemovePopSphere, id, FALSE);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool guardedGenerators(bool on) {
    Vector3 lo{}, hi{};
    lo.x = lo.y = -30000.0f, lo.z = -2000.0f;
    hi.x = hi.y = 30000.0f, hi.z = 5000.0f;
    __try {
        vh::invoke<void>(kGeneratorsInArea, lo, hi, on ? TRUE : FALSE, FALSE);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// Once the world is up, and again with every clear (the generators; the sphere stays).
void emptyWorld() {
    if (!g_cfg.emptyWorld) {
        if (g_empty.sphere >= 0) {
            bool ok = nativeExists(kRemovePopSphere) && guardedRemovePopSphere(g_empty.sphere);
            logf("population: empty_world off: the population sphere %d %s", g_empty.sphere, ok ? "removed" : "could not be removed");
            g_empty.sphere = -1;
        }
        return;
    }
    if (g_empty.sphere < 0 && !g_empty.sphereBroken) {
        int id = -1;
        if (!nativeExists(kInsertPopSphere)) {
            g_empty.sphereBroken = true;
            logf("population: _INSERT_POP_MULTIPLIER_SPHERE is not in this game: no population sphere");
        } else if (!guardedPopSphere(id)) {
            g_empty.sphereBroken = true;
            logf("population: _INSERT_POP_MULTIPLIER_SPHERE faulted (guarded): not called again");
        } else {
            g_empty.sphere = id;
            logf("population: a population sphere over the whole map, no people and no traffic (id %d)", id);
        }
    }
    if (!g_empty.generatorsBroken) {
        if (!nativeExists(kGeneratorsInArea)) {
            g_empty.generatorsBroken = true;
            logf("population: SET_ALL_VEHICLE_GENERATORS_ACTIVE_IN_AREA is not in this game: parked cars stay");
        } else if (!guardedGenerators(false)) {
            g_empty.generatorsBroken = true;
            logf("population: SET_ALL_VEHICLE_GENERATORS_ACTIVE_IN_AREA faulted (guarded): not called again");
        } else if (!g_empty.said) {
            g_empty.said = true;
            logf("population: the vehicle generators (parked cars) are off over the whole map (again with every clear)");
        }
    }
}

bool guardedVehicleRange() {
    __try {
        vh::invoke<void>(0xFA3FF61B2CBDA50Cull, 0.0f);  // SET_AMBIENT_VEHICLE_RANGE_MULTIPLIER_THIS_FRAME
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

void clearAround(Ped me) {
    // The car we sit in is ours to keep.
    if (PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) {
        Vehicle v = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
        if (v.valid()) ENTITY::SET_ENTITY_AS_MISSION_ENTITY(v, TRUE, TRUE);
    }
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    float p[3] = {at.x, at.y, at.z};
    bool ok = clearArea(p, 400.0f);
    if (!(freeroam::g.on && freeroam::g.cars >= 0)) guardedRoadsOff();  // again: a script may have turned it back on
    ++g.clears;
    if (!ok || g.clears <= 2) logf("population: cleared 400 m around us%s", ok ? "" : " (CLEAR_AREA failed, guarded)");
}

// Every frame, from tick().
void step(Ped me, uint64_t now) {
    // A population host (the server's vimp_population) keeps the game's own people and traffic: it shares them.
    if (!g_cfg.playersOnly || popHost()) {
        if (g_empty.sphere >= 0) {  // players_only turned off while playing: the game's own people come back
            bool was = g_cfg.emptyWorld;
            g_cfg.emptyWorld = false;
            emptyWorld();
            g_cfg.emptyWorld = was;
        }
        return;
    }
    bool ourPeds = !(freeroam::g.on && freeroam::g.peds >= 0);
    bool ourCars = !(freeroam::g.on && freeroam::g.cars >= 0);
    if (ourPeds) {
        PED::SET_PED_DENSITY_MULTIPLIER_THIS_FRAME(0.0f);
        PED::SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME(0.0f);
        vh::invoke<void>(0x1DF591DA54F2AAC0ull, 0.0f);  // _SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME
    }
    if (ourCars) {
        VEHICLE::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME(0.0f);
        VEHICLE::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME(0.0f);
        VEHICLE::SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME(0.0f);
        static bool rangeOk = true;
        if (rangeOk && !guardedVehicleRange()) {
            rangeOk = false;
            logf("population: SET_AMBIENT_VEHICLE_RANGE_MULTIPLIER_THIS_FRAME failed (guarded); not called again");
        }
        if (!g.roadsOff) {
            g.roadsOff = true;
            logf("population: DISABLE_AMBIENT_ROAD_POPULATION %s", guardedRoadsOff() ? "called" : "failed (guarded)");
        }
    }
    if (!g.started) {
        g.started = true;
        vh::invoke<void>(0x817D5675EEA93911ull, FALSE);  // SET_RANDOM_TRAINS
        vh::invoke<void>(0xB1C924780BB2BB92ull, FALSE);  // SET_RANDOM_BOATS
        vh::invoke<void>(0xFDB2AC92EFD1974Dull, FALSE);  // SET_CREATE_RANDOM_COPS
        logf("population: players only (people %s, cars %s; players_only=0 for the game's own)",
             ourPeds ? "off" : "as freeroam_peds says", ourCars ? "off" : "as freeroam_cars says");
    }
    // The world is up: our ped exists, no loading screen, the screen faded in, for 3 s.
    bool up = me.valid() && !DLC::GET_IS_LOADING_SCREEN_ACTIVE() && CAM::IS_SCREEN_FADED_IN();
    if (!up) {
        g.upSince = 0;
        return;
    }
    if (!g.upSince) g.upSince = now;
    if (now - g.upSince < 3000) return;
    if (!g.lastClear || now - g.lastClear >= 60000) {
        count(me, g.lastClear ? "before clearing again" : "world up, before clearing");
        emptyWorld();
        clearAround(me);
        g.lastClear = g.lastCount = now;
        g.afterLogged = false;
        g.oneSecLogged = false;
    }
    if (!g.oneSecLogged && now - g.lastClear >= 1000) {
        g.oneSecLogged = true;
        count(me, "1 s after clearing");
    }
    if (!g.afterLogged && now - g.lastClear >= 10000) {
        g.afterLogged = true;
        count(me, "10 s after clearing");
    }
}

}  // namespace population
