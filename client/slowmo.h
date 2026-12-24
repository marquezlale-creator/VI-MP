// block_slowmo (vimp.ini, default 1; server: vimp_block_slowmo): no slow motion in a game with others. Players saw it
// come on with Shift in 0.3.3-beta.7; time slowed for one player only puts that player out of step with everyone.
//
// Found in the game's code (offline, game_scarlett_master.exe 1.0.2.1):
// - The world's speed is the smallest of seven time scales (floats at game+0x6DD88F0, game+0x6DD88F4 being the
//   script's, SET_TIME_SCALE's). The function at game+0x3E957B0 (SET_TIME_SCALE's) stores the script's and writes the
//   smallest of all seven to game+0x6DF5B80.
// - The special ability (the slow motion of GTA V's Michael and Trevor; Caps Lock on PC): IS_SPECIAL_ABILITY_ACTIVE
//   (ped, slot) reads bit 1 of the ability's flags (+0xA9; bit 0 is "enabled"), abilities at +0x70 + slot * 8 of the
//   ped's player info. The native named _SPECIAL_ABILITY_SET_DISABLED (0x10FE878A519C8447) does not disable it: it
//   calls the ability's slot 0x80 (game+0x28035E0), which, only if the ability is active at that moment, ends it
//   (clears bit 1, sets its time scale back to 1). Called every 500 ms in 0.3.3-beta.8, the ability ran up to half a
//   second each time: players still saw the slow motion start.
//
// What it does, on foot and in a vehicle:
// - every frame, the ability's buttons are disabled: INPUT_SPECIAL_ABILITY, _PC and _SECONDARY (the joaat of V's names,
//   as INPUT_SPRINT answers in this build; a name this build does not have does nothing);
// - every frame, an ability slot (0 and 1) that is active is ended at once;
// - every frame, if the world's speed is under 0.95 (read only after the function's bytes are checked; any other build
//   and nothing is read or written), the scales under 1 are set back to 1 and SET_TIME_SCALE(1) works it out again.
// The log ("slowmo:") says which ability slots there were, each slow motion seen, which scale it came from and which
// keys were down then, and, the first 10 times Caps Lock goes down, which of the ability's buttons the game read.
#pragma once

namespace slowmo {

constexpr uint32_t kScales = 0x6DD88F0;  // seven floats
constexpr uint32_t kFinal = 0x6DF5B80;   // the world's speed
constexpr uint32_t kSetScale = 0x3E957B0;
constexpr uint8_t kSetScaleBytes[16] = {0x48, 0x83, 0xEC, 0x18, 0xC5, 0xF8, 0x29, 0x34, 0x24,
                                        0x80, 0x3D, 0xB8, 0x2A, 0xA6, 0x05, 0x00};

// camCinematicDirector singleton (game+0x98C1478, returned by game+0x4E761D0) holds an array of
// camCinematicContext* at +0x280 (count at +0x27C). Each context's metadata hash is at *(u32*)(*(void**)ctx),
// and camBaseCinematicContext::Update (game+0x5069930) reads its active-condition byte from *(u8**)(ctx + 0x28).
// Pointing ctx+0x28 at a zero byte of ours keeps a context from starting: the vehicle crash cutaway in slow motion
// (0x8EDAEADB), the kill, headshot and stunt ones, and the AFK idle camera (0x37B019E7), which a resource can turn back
// on with SetIdleCamEnabled(true). The camera a player picks while driving (0x5B5279AC) stays the game's. The gameplay
// and script cameras are not touched, and a context already running ends by itself. The array is read again each
// frame, as the game may build it again, and restoreCinematics() puts every pointer back before vimp.asi unloads.
constexpr uint32_t kGetCinDir = 0x4E761D0;
constexpr uint32_t kCinDirPtr = 0x98C1478;
constexpr uint32_t kCtxUpdate = 0x5069930;
constexpr uint8_t kGetCinDirBytes[8] = {0x48, 0x8B, 0x05, 0xA1, 0xB2, 0xA4, 0x04, 0xC3};
constexpr uint8_t kCtxUpdateBytes[16] = {0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28,
                                         0x48, 0x89, 0xCE, 0x8A, 0x49, 0x34, 0x89, 0xD5};
constexpr uint32_t kIdleCtxHash = 0x37B019E7u;
constexpr uint32_t kVehicleCtxHash = 0x5B5279ACu;
constexpr uint32_t kMaxCinCtx = 64;
static const uint8_t kCinNeverActive = 0;

constexpr int kButtonCount = 3;

struct State {
    int mem = 0;     // 0 not looked at, 1 the bytes match, -1 another build
    int cinMem = 0;  // 0 not looked at, 1 camCinematicDirector bytes match, -1 another build
    float* scales = nullptr;
    float* fin = nullptr;
    uint8_t** cinDirSlot = nullptr;
    struct Cond {
        uint8_t* ctx;
        const uint8_t* cond;  // the game's own pointer at ctx + 0x28
        bool hold;            // ours is there instead
        uint32_t hash;        // the context's metadata hash, for the log
        bool wants;           // held, and the game's own byte says it would start now
    } conds[kMaxCinCtx] = {};
    uint32_t condCount = 0, condHeld = 0;
    bool cinLogged = false;
    int cinWantsSaid = 0;  // "would start now" lines so far, at most 20
    bool cinBroken = false;
    bool allowIdleCam = false;
    std::string idleCamOwner;  // the resource that turned the idle camera on
    uint64_t lastAbility = 0;
    bool abilityBroken = false, timeBroken = false, slow = false;
    int lines = 0, slotsSaid = -1;
    uint32_t blocked = 0;
    bool buttonsBroken = false, capsWas = false;
    int capsSaid = 0;
    Hash buttons[kButtonCount] = {};
} g;

bool guardedAbility(Ped me, int slot, bool& enabled, bool& active) {
    __try {
        enabled = PLAYER::IS_SPECIAL_ABILITY_ENABLED(me, slot) != 0;
        active = PLAYER::IS_SPECIAL_ABILITY_ACTIVE(me, slot) != 0;
        if (active) PLAYER::_SPECIAL_ABILITY_SET_DISABLED(me, slot, TRUE);  // ends it (see above)
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// The ability's buttons: read (for the log), then disabled for this frame, in the three control groups.
const char* const kButtons[kButtonCount] = {"INPUT_SPECIAL_ABILITY", "INPUT_SPECIAL_ABILITY_PC", "INPUT_SPECIAL_ABILITY_SECONDARY"};
bool guardedButtons(const Hash* h, int& pressed) {
    __try {
        pressed = 0;
        for (int i = 0; i < kButtonCount; ++i) {
            if (PAD::IS_CONTROL_PRESSED(0, h[i])) pressed |= 1 << i;
            for (int group = 0; group < 3; ++group) PAD::DISABLE_CONTROL_ACTION(group, h[i], TRUE);
        }
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// The keys down now, for a slow motion's log line.
std::string keysDown() {
    struct K { int vk; const char* name; };
    static const K keys[] = {{VK_CAPITAL, "CapsLock"}, {VK_TAB, "Tab"}, {VK_SHIFT, "Shift"}, {VK_CONTROL, "Ctrl"}, {VK_MENU, "Alt"},
                             {'Q', "Q"}, {'E', "E"}, {VK_RBUTTON, "RightMouse"}, {VK_LBUTTON, "LeftMouse"}, {'V', "V"}};
    std::string s;
    for (const K& k : keys)
        if (GetAsyncKeyState(k.vk) & 0x8000) s += (s.empty() ? "" : "+") + std::string(k.name);
    return s.empty() ? "none" : s;
}

bool guardedScales(float out[7], float& fin) {
    __try {
        for (int i = 0; i < 7; ++i) out[i] = g.scales[i];
        fin = *g.fin;
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

bool guardedReset(int mask) {
    __try {
        for (int i = 0; i < 7; ++i)
            if (mask & (1 << i)) g.scales[i] = 1.0f;
        MISC::SET_TIME_SCALE(1.0f);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// Holds the contexts we do not want at never active, or with `restore` gives each one its own pointer back. Only the
// contexts in the director's array now are touched: one the game took away is forgotten.
bool guardedSyncCinematicContexts(bool allowIdle, bool restore) {
    __try {
        // First everything is read, then written: a fault while reading leaves the game as it was.
        State::Cond now[kMaxCinCtx];
        uint32_t n = 0, held = 0;
        uint8_t* dir = g.cinDirSlot ? *g.cinDirSlot : nullptr;
        const uint32_t count = dir ? *reinterpret_cast<uint32_t*>(dir + 0x27C) : 0;
        uint8_t** arr = dir ? *reinterpret_cast<uint8_t***>(dir + 0x280) : nullptr;
        for (uint32_t i = 0; arr && count <= kMaxCinCtx && i < count; ++i) {
            uint8_t* ctx = arr[i];
            if (!ctx) continue;
            const uint8_t* meta = *reinterpret_cast<const uint8_t**>(ctx);
            if (!meta) continue;
            const uint32_t hash = *reinterpret_cast<const uint32_t*>(meta);
            const uint8_t* cond = *reinterpret_cast<const uint8_t**>(ctx + 0x28);
            if (cond == &kCinNeverActive) {
                cond = nullptr;
                for (uint32_t j = 0; j < g.condCount; ++j)
                    if (g.conds[j].ctx == ctx) cond = g.conds[j].cond;
            }
            if (!cond) continue;
            const bool hold = !restore && hash != kVehicleCtxHash && !(hash == kIdleCtxHash && allowIdle);
            now[n++] = {ctx, cond, hold, hash, hold && *cond != 0};
            held += hold;
        }
        for (uint32_t j = 0; j < n; ++j) g.conds[j] = now[j];
        g.condCount = n;
        g.condHeld = held;
        for (uint32_t j = 0; j < n; ++j) {
            auto** slot = reinterpret_cast<const uint8_t**>(now[j].ctx + 0x28);
            const uint8_t* want = now[j].hold ? &kCinNeverActive : now[j].cond;
            if (*slot != want) *slot = want;
        }
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// SetIdleCamEnabled: the last resource to call it decides, until it stops.
void setIdleCamEnabled(const std::string& resource, bool enabled) {
    g.allowIdleCam = enabled;
    g.idleCamOwner = enabled ? resource : std::string();
}

bool isIdleCamEnabled() { return g.allowIdleCam; }

void resourceStopped(const std::string& resource) {
    if (g.allowIdleCam && g.idleCamOwner == resource) setIdleCamEnabled(resource, false);
}

// vimp.asi unloads while the game goes on: nothing of the game's may point at our byte any more.
void restoreCinematics() {
    if (g.cinMem == 1) guardedSyncCinematicContexts(false, true);
}

void say(const char* fmt, ...) {
    if (g.lines >= 60) return;
    char b[300];
    va_list a;
    va_start(a, fmt);
    std::vsnprintf(b, sizeof b, fmt, a);
    va_end(a);
    ++g.lines;
    logf("slowmo: %s%s", b, g.lines == 60 ? " (last slowmo line)" : "");
}

void step(Ped me, uint64_t now) {
    if (!ENTITY::DOES_ENTITY_EXIST(me)) return;
    if (!g.mem) {
        auto* base = static_cast<uint8_t*>(getGameBase());
        g.mem = base && std::memcmp(base + kSetScale, kSetScaleBytes, sizeof kSetScaleBytes) == 0 ? 1 : -1;
        if (g.mem == 1) {
            g.scales = reinterpret_cast<float*>(base + kScales);
            g.fin = reinterpret_cast<float*>(base + kFinal);
        }
        say("block_slowmo on: special abilities disabled%s", g.mem == 1 ? ", the world's speed held at 1" : " (another build: the time scales are not read)");
    }
    if (!g.cinMem) {
        auto* base = static_cast<uint8_t*>(getGameBase());
        bool ok = base && std::memcmp(base + kGetCinDir, kGetCinDirBytes, sizeof kGetCinDirBytes) == 0 &&
                  std::memcmp(base + kCtxUpdate, kCtxUpdateBytes, sizeof kCtxUpdateBytes) == 0;
        g.cinMem = ok ? 1 : -1;
        if (g.cinMem == 1) g.cinDirSlot = reinterpret_cast<uint8_t**>(base + kCinDirPtr);
        else say("cinematic contexts not patched (another build)");
    }
    if (g.cinMem == 1 && !g.cinBroken) {
        // Which held contexts wanted to start last frame, to log each one once when it starts wanting to.
        uint32_t wanted[kMaxCinCtx], wantedCount = 0;
        for (uint32_t j = 0; j < g.condCount; ++j)
            if (g.conds[j].wants) wanted[wantedCount++] = g.conds[j].hash;
        if (!guardedSyncCinematicContexts(g.allowIdleCam, false)) {
            g.cinBroken = true;
            say("cinematic contexts could not be updated; left alone from now on");
        } else {
            if (!g.cinLogged && g.condHeld > 0) {
                g.cinLogged = true;
                std::string list;
                char h[12];
                for (uint32_t j = 0; j < g.condCount; ++j) {
                    if (!g.conds[j].hold) continue;
                    std::snprintf(h, sizeof h, "%s%08X", list.empty() ? "" : " ", g.conds[j].hash);
                    list += h;
                }
                say("cinematic cameras: %u held off (idle camera %s): %s", g.condHeld, g.allowIdleCam ? "on" : "off", list.c_str());
            }
            for (uint32_t j = 0; j < g.condCount; ++j) {
                if (!g.conds[j].wants) continue;
                bool before = false;
                for (uint32_t k = 0; k < wantedCount; ++k) before |= wanted[k] == g.conds[j].hash;
                if (!before && g.cinWantsSaid < 20) {
                    ++g.cinWantsSaid;
                    say("cinematic camera %08X would start now: held off", g.conds[j].hash);
                }
            }
        }
    }
    if (!g.buttonsBroken) {
        if (!g.buttons[0])
            for (int i = 0; i < kButtonCount; ++i) g.buttons[i] = static_cast<Hash>(joaatName(kButtons[i]));
        int pressed = 0;
        if (!guardedButtons(g.buttons, pressed)) {
            g.buttonsBroken = true;
            say("IS_CONTROL_PRESSED / DISABLE_CONTROL_ACTION failed (guarded): the ability's buttons are left alone");
        }
        bool caps = (GetAsyncKeyState(VK_CAPITAL) & 0x8000) != 0;
        if (caps && !g.capsWas && g.capsSaid < 10) {
            ++g.capsSaid;
            say("Caps Lock down: the game read %s%s%s%s (disabled)", pressed ? "" : "none of the ability's buttons",
                (pressed & 1) ? "INPUT_SPECIAL_ABILITY " : "", (pressed & 2) ? "INPUT_SPECIAL_ABILITY_PC " : "",
                (pressed & 4) ? "INPUT_SPECIAL_ABILITY_SECONDARY" : "");
        }
        g.capsWas = caps;
    }
    if (!g.abilityBroken) {
        bool full = now - g.lastAbility >= 500;  // the enabled slots, for the log, twice a second
        if (full) g.lastAbility = now;
        int slots = 0, active = 0;
        for (int s = 0; s < 2; ++s) {
            bool en = false, act = false;
            if (!guardedAbility(me, s, en, act)) {
                g.abilityBroken = true;
                say("the special ability natives failed (guarded), slot %d; left alone from now on", s);
                break;
            }
            if (en) slots |= 1 << s;
            if (act) active |= 1 << s;
        }
        if (full && slots != g.slotsSaid) {
            g.slotsSaid = slots;
            say("ability slots enabled before we disabled them: %d%s", slots, slots ? "" : " (none)");
        }
        if (active) say("ability active (slots %d): ended this frame; keys down: %s", active, keysDown().c_str());
    }
    if (g.mem != 1 || g.timeBroken) return;
    float sc[7], fin = 1.0f;
    if (!guardedScales(sc, fin)) {
        g.timeBroken = true;
        say("the time scales could not be read; left alone from now on");
        return;
    }
    bool slow = fin < 0.95f;
    if (!slow) {
        if (g.slow) say("speed back to %.2f", fin);
        g.slow = false;
        return;
    }
    int mask = 0;
    for (int i = 0; i < 7; ++i)
        if (sc[i] < 0.999f) mask |= 1 << i;
    if (!g.slow) {
        ++g.blocked;
        say("the world slowed to %.2f (scales %.2f %.2f %.2f %.2f %.2f %.2f %.2f): set back to 1 (%u so far); keys down: %s", fin,
            sc[0], sc[1], sc[2], sc[3], sc[4], sc[5], sc[6], g.blocked, keysDown().c_str());
    }
    g.slow = true;
    if (!guardedReset(mask)) {
        g.timeBroken = true;
        say("setting the time scales back failed; left alone from now on");
    }
}

}  // namespace slowmo
