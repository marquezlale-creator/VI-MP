// vimp.asi: the VI:MP client, a ViceHook plugin.
//
// Connects to a vimp-server over UDP, sends the local player's pose 20 times a
// second, and shows every other player the server reports as a ped of its own
// in this game (a "remote"): created with ViceHook's spawnPed, made passive,
// and moved towards the interpolated pose. A name tag is drawn over each one,
// and a status line in the corner.
//
// Settings: vimp.ini beside this file (see vimp.ini.example). Log: vimp.log beside it.
// Protocol: docs/PROTOCOL.md (the Rust side is proto/src/lib.rs).
#include <mutex>
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>

#include <cctype>
#include <cmath>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <algorithm>
#include <atomic>
#include <map>
#include <string>
#include <thread>
#include <unordered_set>
#include <vector>

#include "natives.h"
#include "wire.h"
#include "follow.h"
#include "interp.h"
#include "netlost.h"
#include "sha256.h"
#include "popshare.h"
#include "rendezvous.h"
#include "status.h"
#include "identity.h"
#include "anim.h"
#include "jitter.h"
#include "ui_kit.h"
#include "native_prompts.h"
#include "scripts.h"
#include "voice.h"
#include "pending.h"
#include "pads.h"
#include "vehstate.h"
#include "arm.h"
#include "outfit.h"
#include "combat.h"
#include "speclists.h"
#include "aim.h"
#include "logup.h"

#pragma comment(lib, "ws2_32.lib")

namespace {

using namespace wire;

// ---- settings and log ---------------------------------------------------------------------------
HMODULE g_self = nullptr;
std::string g_dir;  // this plugin's folder, with a trailing backslash

struct Settings {
    std::string server = "127.0.0.1:7788";
    std::string password;                    // password (or VIMP_PASSWORD): the server's sv_password, sent in HELLO
    std::string name;
    uint64_t model = 0x32EDCFD0174003E8ull;  // a_m_m_aa_bigshot_beachpop_mixed_high_00
    follow::Mode move = follow::LEAD;        // move=lead (default, best in the autotest), blend, task, set
    bool tags = true;
    float tagHeight = 1.0f;
    int delayMs = 70;                        // interpolation delay (with adaptive_delay: the least); 120 before 0.2.7-beta.5
    bool adaptiveDelay = true;               // adaptive_delay=1: each sender drawn as far behind as its poses need (jitter.h)
    int delayMaxMs = 400;                    // delay_max_ms: the most adaptive_delay goes to
    int delayStallMs = 150;                  // delay_stall_ms: poses read after a pause of ours this long are not lateness
    float teleportM = 8.0f;
    bool sendRealModel = true;               // model=auto (default): the others are asked for our own ped's model
    bool probe = false;                      // probe=1: natives probe in the log (tests)
    float autotestAt[4] = {-2283.9f, -5936.5f, 2.9f, 0.0f};  // autotest_at=x,y,z,heading: the route starts here (open ground; "here": where we are)
    bool autotestTeleport = true;
    int jumpPlace = 2;                       // jump_place=clear (2, default: clear its walk order, then SET_ENTITY_COORDS), nooffset (1), coords (0)
    bool noCollide = false;                  // no_collide=1: remote peds and we pass through each other
    bool vista = false;                      // vista=1: the top-view test (kVistaParts, fixed camera, track file)
    float topCam = 0;                        // top_cam=<m>: tests only, a camera this high above us and the copy
    bool autotestSweep = false;              // autotest_sweep=1: look for a car around Jason's house (vehicle model key)
    bool sweepNode = true;                   // sweep_node=0: the ring points as they are, no closest road node
    bool autotestTp = false;                 // autotest_tp=1: teleports while walking (placings from far)
    bool autotestWeapon = false;             // autotest_weapon=1: weapon wheel, aim and shoot with larp's keys
    int carRayFlags = 2;                     // car_ray_flags: what the sweeps hit (2 vehicles; -1 all, to check the results come back)
    std::string carTry = "last";             // car_try: last | lastb | pool | ray | model (makes /car's first model), how the car parts get a car
    bool autotestCar = false;                // autotest_car=1: the route gets in a parked car, drives and gets out
    bool autotestBump = false;               // autotest_bump=1: the route runs into the copy over and over
    bool ragdoll = false;                    // ragdoll=1: remote peds may ragdoll (a crash suspect: off)
    // Vehicles between players.
    uint64_t carFallback = 0xAB8A9425D879B1C4ull;  // car_fallback: the model made when a remote's own will not load (0: none)
    int clearWorldEvery = 0;                 // clear_world_every: seconds between clearworld runs (0: only by hand)
    float carClear = 4.0f;                   // car_clear: metres of the game's own cars cleared where a remote's copy appears (0: off)
    bool carCommand = true;                  // car_command=0: no /car in the chat
    float carSnap = 6.0f;                    // car_snap: metres off its pose (across) before a remote car is put back at once
    float carPull = 3.0f;                    // car_pull: how hard a remote car is steered toward its pose (1/s)
    int carLeadMs = 80;                      // car_lead_ms: a remote car aims this far past the shown time (0: as before)
    int carLeadPastMs = 60;                  // car_lead_past_ms: but at most this far past its newest pose
    bool carAirPose = true;                  // car_air=pose: off its wheels over 0.5 s, or a boat: height as the pose's
    float carSnapLift = 0.3f;                // car_snap_lift: a car put back at once, standing, is put this far above its pose
    float carSnapLiftMoving = 0.05f;         // car_snap_lift_moving: and moving (over 2 m/s); 0.3 as before lifted it off its wheels
    bool placeOffset = false;                // place_offset=1: remote peds placed with SET_ENTITY_COORDS (~1 m higher), as before
    float carLift = 2.0f;                    // car_lift: the same up and down, for a copy on its wheels (1/s; 0: off)
    bool autotestEnter = false;              // autotest_enter=1: makes a car and gets into it again and again (F, a task)
    // players_only=1 (default): no people or traffic of the game's own, so what moves is players (population.h).
    bool playersOnly = true;
    // Voice chat (docs/VOICE.md).
    bool voice = true;                       // voice=0: no microphone, no speakers, no voice
    int voiceKey = 'N';                      // voice_key: push to talk (a letter, F1..F12, or a VK number)
    bool voiceOpen = false;                  // voice_mode=open: talk whenever the microphone is loud enough
    float voiceRange = 15.f;                 // voice_range: metres we are heard at, until a script says
    float voiceVolume = 1.f, micGain = 1.f;  // voice_volume, mic_gain
    float vadLevel = 0.02f;                  // voice_vad: the loudness that opens the microphone (RMS 0..1)
    std::string voiceIn, voiceOut;           // voice_input_device, voice_output_device: Windows endpoint ids ("": default)
    bool voiceHud = true;                    // voice_hud=0: no voice chip and talkers, bottom right
    bool voiceTestTone = false;              // voice_test_tone=1 (dev): a tone instead of the microphone, talking 3 s of 5
    bool scripts = true;                     // scripts=0: do not run the server's resources (no HELLO_SCRIPTS)
    bool observe =
#ifdef VIMP_TEST_BUILD
        true;  // test build: measure remotes unless observe=0
#else
        false;  // observe=1: measure remote players as the mirror is measured, and go near them
#endif
    bool mirror = false;                     // mirror=1: a copy of us, behind us in time, to measure the sync
    int mirrorDelayMs = 1500;
    float mirrorOffset[2] = {2.0f, 0.0f};
    float mirrorVehOffset[2] = {5.0f, 0.0f};  // the mirror's copy of our car: further aside
    bool record = false;                     // record=1: our state at 20 Hz into vimp-rec-<name>.csv
    int carRot = 0;                          // car_rot: 0 rad, 1 deg, 2 flat (heading only)
    int jumpMode = 5;                        // jump_mode=5 (follow the sender's height: 3 of 3 in game), test, or 0..5
    bool placeClear = false;                 // place_clear=1: clear the walk order before placing from far
    bool aimFace = true;                     // aim_face=0: the copy does not turn to the aim point
    int taskCheck = 0;                       // task_check: 1 log the walk order's status, 2 also redo it when gone
    // TASK_GO_TO_COORD_ANY_MEANS's last float is maxRangeToShootTargets (GTA V's name, the same slot in this build's
    // _EXTRA_PARAMS form), not an arrival radius. Over 0 the task looks for targets every so often, and that check
    // reads through a null pointer when the task has no sub-task yet (larp-image+0x57CBE40, the crash at +0x57CBEE1:
    // it bails out at once when the range is 0). anymeans_range: 0 by default; the old values were 0.2-2.0.
    float anyMeansRange = 0.0f;
    bool aheadAdapt = false;                 // ahead_adapt=1: less ahead where the recorded path turns (corners, tight turns)
    int aheadMs = 500;                       // ahead_ms: the ped follows the pose this much later (0 off; 400-700 halve the error)
    bool noRate = false;                     // no_rate=1: never SET_PED_MOVE_RATE_OVERRIDE (crash suspect)
    int taskMs = 0;                          // task_ms: a new walk order this often (0: follow.h's 200 ms)
    float minRate = 0.8f;                    // min_rate: lead's slowest walk animation while ahead
    float retaskDeg = 0.0f;                  // retask_deg: lead gives a new walk order only past this turn (0: every 200 ms)
    float maxRate = 1.4f;                    // max_rate: lead's fastest walk animation while catching up (1.6 crashed the game while sprinting)
    bool blendAsSpeed = false;               // blend_as=speed (see drive)
    bool forceGait = true;                   // force_gait: lead holds the sender's gait every frame
    int leadMs = 700;                        // lead_ms: lead aims at the timeline this far ahead
    bool autotest = false;                   // autotest=1 (or VIMP_AUTOTEST=1): walk ourselves through a fixed route, measure
    bool dev =
#ifdef VIMP_TEST_BUILD
        true;  // test build: dev tools allowed unless dev=0
#else
        false;  // dev=1 (or VIMP_DEV=1): the test bench above may run; without it it is off
#endif
    bool debug = false;                      // debug=1: the panel and world marks
    bool promptDebug = false;                // prompt_debug=1: the game prompts' state and labels in vimp.log
    int debugKey = VK_F11;                   // debug_key=F11 shows and hides them (larp has F5-F10; ViceHook F4)
    // Animation sync (animsync.h, anim.h).
    bool pedGuard = true;                    // ped_guard=0: orders to remote peds without checking they can take them
    bool enterAnim = true;                   // enter_anim=0: remote players are put in and out of vehicles at once
    bool enterKeep = true;                   // enter_keep=0: a copy seated before its sender is pulled out again (as before)
    int leaveFlags = 1;                      // leave_flags: TASK_LEAVE_VEHICLE's flags for a remote getting out (1 or 0)
    float jumpVz = 2.5f;                     // jump_vz: rising faster than this on foot is a jump (0: IS_PED_JUMPING only)
    int jumpHoldMs = 800;                    // jump_hold_ms: jump_mode=15 leaves the jump alone this long
    bool downSync = false, duckSync = false, climbSync = false;  // stance_sync=1 (all) or down_sync, duck_sync, climb_sync
    int duckDetect = 0;                      // duck_detect: how we tell we crouch: 0 ducking (IS_PED_DUCKING), 1 crouch, 2 height
    float duckHeight = 0.70f;                // duck_height: duck_detect=height, crouched below this height above the ground
    bool meleeSync = true;                   // melee_sync: a remote's punches are played (TASK_COMBAT_PED: real AI); 0 off
    bool duckMoving = false;                 // duck_moving=slide: a crouched copy stays ducked moving too, slid along
    bool copyHitGuard = true;
    bool meleeAtUs = false;
    int copyHealthFloor = 100;               // copy_health_floor: with death_sync, a living player's copy has this much at least
    int respawnMs = 400;                     // respawn_ms: a respawned player's dead copy is made again this soon                  // melee_at_us=1: a copy fighting us gets the game's fighting AI (it killed)
    bool shotVehicle = true;                 // shot_vehicle: a remote's shots from a car are shown (0: skipped, as before)                // copy_hit_guard: what a copy's own blows or car take from us is given back
    int carControls = 0;                     // car_controls: 0 off, 1 the game's controls store, 2 (bias) steer bias only
    bool carControlsSend = true;             // car_controls_send=0: do not read or send our own controls
    std::string pad;                         // pad=: which controller this game sees (pads.h); empty: all
    bool jackGuard = true;                   // jack_guard=0: our ped may pull another player out of a seat
    bool jackSync = true;                    // jack_sync=0: the jack guard sends us to a free seat (the old way)
    int jackedLeave = 0;                     // jacked_leave: TASK_LEAVE_VEHICLE's flags when another player takes our seat
    // Ported from other projects (pendingguard.h).
    int pendingGuard = 1;                    // pending_guard: 0 off, 1 on, 2 (watch) look and log only
    // A vehicle's state and look between games (vehsync.h).
    bool vehState = true;                    // veh_state=0: the VEHSTATE node is neither sent nor applied
    bool vehLook = true;                     // veh_look=0: the preset (variant, paint, parts) is left alone
    bool vehParts = true;                    // veh_parts=0: doors, tyres, windows and health are left alone
    bool vehLights = true;                   // veh_lights=0: headlights and high beams are not read or put on
    bool vehBurnout = true;                  // veh_burnout=0: a copy does not burn out
    bool vehPaint = true;                    // veh_paint=0: custom paint item hashes are not synced (Kerosene)
    bool vehSiren = false;                   // veh_siren=1: copy gets police siren parts (Kerosene #70)
    // The weapon in a copy's hand (weaponsync.h).
    bool weaponGive = true;                  // weapon_give=0: a copy is only told SET_CURRENT_PED_WEAPON
    bool weaponGiveInternal = true;          // weapon_give_internal=0: no second way of giving (the game's give steps)
    // What a player wears, between games (outfitsync.h).
    bool outfitSync = true;                  // outfit_sync=0: our clothes are not sent, copies not dressed
    int outfitBody = 1;                      // outfit_body: 1 the copy's body first, items with a slot; 2 also fit; 0 all
    bool outfitAllow = true;                 // outfit_allow=0: the game's list of allowed bodies is left alone
    int outfitMode = 0;                      // outfit_mode: 0 pool, 1 metaped (Kerosene), 2 auto pool then metaped
    // PvP (combatsync.h).
    bool copyTarget = true;                  // copy_target=0: copies stay invincible and in their own group
    bool damageSync = true;                  // damage_sync=0: no hits sent, no hurts taken
    int damageByMe = 1;                      // damage_by_me: 1 the damage record or our shot's line, 2 the record only, 0 as before
    int hurtApply = 1;                       // hurt_apply: 1 APPLY_DAMAGE_TO_PED, then set if it did not take; 0 set
    bool shotSync = true;                    // shot_sync=0: the others' shots are only logged, not fired from their copy
    bool deathSync = true;                   // death_sync=0: a copy neither dies with its player nor is made again
    // Copies that aim (aimsync.h).
    bool aimSync = true;                     // aim_sync=0: an aiming copy is only turned to the aim, its weapon stays down
    bool shotTask = false;                   // shot_task=1: an aiming copy fires its own weapon (weapon task), not our bullet
    int aimExtrapMs = 80;                    // aim_extrap_ms: ahead along the last two aim points (0: as received)
    // Players on the map (blips.h).
    bool playerBlips = true;                 // player_blips=0: no blip of our own on other players (a resource may add them)
    // Where a copy is drawn between its poses (interp.h).
    bool interpHermite = true;               // interp=hermite (default): a curve through the poses and their speeds; linear: as before
    // A world with no one but players (population.h).
    bool emptyWorld = true;                  // empty_world=0: no population sphere, the vehicle generators left on
    // The server going quiet (netlost.h).
    int connLostAfterMs = 3000;              // conn_lost_after: seconds of silence before the box shows (0: never)
    int connLostSeconds = 15;                // conn_lost_countdown: seconds the box counts down before we disconnect
    bool connLostQuit = false;               // conn_lost_quit=1: the game closes at 0, as elaaabozak's VI-MP does
    bool connLostRetry = false;              // conn_lost_retry=1: after 0, try to join again (2, 4, 8, 16, 30 s apart)
    // Blows that hurt (combat.h, combatsync.h).
    bool meleeBlame = true;                  // melee_blame=0: a punch needs the game's damage record, as before
    int meleeReact = 1;                      // melee_react=1: a blow taken is felt (a cry, a small push); 0 nothing
    // Weapons on the ground (drops.h).
    bool logUpload = true;                   // log_upload=0: our log is not offered to servers that keep them
    bool weaponDropSync = true;              // weapon_drop_sync=0: no weapons dropped or picked up between players
    bool weaponDropOnDeath = true;           // weapon_drop_on_death=0: dying drops nothing
    int weaponDropKey = 0;                   // weapon_drop_key: lets the weapon in hand go (none by default)
    int weaponPickupKey = 'E';               // weapon_pickup_key: picks up the weapon at our feet (none: off)
} g_cfg;
// The game's phone (phone.h): disable_phone=1 keeps phone_key from the game (T: larp's dpad_up) and disables
// control action phone_action (-1: not known yet); disable_phone=2 also puts the phone away when it comes out.
bool g_phoneOff = true;
bool g_phonePutAway = false;
// phone_action: VI's controls are the joaat of V's names (the controls probe saw INPUT_PHONE = 0x4CF871D0 when the
// phone came out, 2026-12-10 19:57); a name, 0x<hash>, a number, or -1 for none.
uint32_t g_phoneAction = 0x4CF871D0u;
bool g_phoneActionOn = true;
std::vector<int> g_phoneKeys = {'T'};
uint32_t joaatName(const std::string& s) {
    uint32_t h = 0;
    for (unsigned char c : s) {
        h += static_cast<uint8_t>(std::tolower(c));
        h += h << 10;
        h ^= h >> 6;
    }
    h += h << 3;
    h ^= h >> 11;
    h += h << 15;
    return h;
}
// One key name of phone_key: a letter or digit, F1-F24, UP DOWN LEFT RIGHT; 0 when not one.
int keyByName(std::string k) {
    while (!k.empty() && k.front() == ' ') k.erase(0, 1);
    while (!k.empty() && k.back() == ' ') k.pop_back();
    for (auto& c : k) c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
    if (k.size() == 1 && std::isalnum(static_cast<unsigned char>(k[0]))) return k[0];
    if (k == "UP") return VK_UP;
    if (k == "DOWN") return VK_DOWN;
    if (k == "LEFT") return VK_LEFT;
    if (k == "RIGHT") return VK_RIGHT;
    if (k.size() > 1 && k[0] == 'F' && std::atoi(k.c_str() + 1) >= 1 && std::atoi(k.c_str() + 1) <= 24)
        return VK_F1 + std::atoi(k.c_str() + 1) - 1;
    return 0;
}
namespace phone { bool command(const std::string& line); }
bool gameInFront();
namespace drops {  // drops.h
void hello();
void reset();
bool onBlob(uint8_t kind, const std::vector<uint8_t>& b, uint64_t now);
void step(Ped me, uint64_t now);
}
namespace logsend {  // below, after drops.h
void hello();
void reset();
bool onBlob(uint8_t kind, uint64_t now);
void step(uint64_t now);
}
namespace clearworld { bool command(const std::string& line); }
namespace actionprobe { bool command(const std::string& line); }
namespace newcars {  // pendingguard.h
bool room(const char* what);
void made(Vehicle v);
void beforeDelete(Vehicle v);
}
namespace vsync {  // vehsync.h
void onNode(uint16_t net, uint16_t version, const std::vector<uint8_t>& d);
void forget(uint16_t net);
void reset();
}
namespace osync {  // outfitsync.h
void onNode(uint16_t net, uint8_t node, const std::vector<uint8_t>& d);
void reset();
}
namespace csync {  // combatsync.h
bool onBlob(uint8_t kind, const std::vector<uint8_t>& b, uint64_t now);
void hello();
}

FILE* g_log = nullptr;
const char* g_step = "";   // what tick() is doing now, for the "pause:" line
// vimp.log, or VIMP_LOG / log= (several games of one folder each keep their own, e.g. vimp-Larp 2.log).
std::string g_logName = "vimp.log";

// The server's clock now (ms), shared by every game, to line two games' logs up; false before it is known.
bool logServerTime(uint32_t& ms);

void logf(const char* fmt, ...) {
    char line[1024];
    va_list a;
    va_start(a, fmt);
    vsnprintf(line, sizeof line, fmt, a);
    va_end(a);
    if (!g_log) g_log = _fsopen((g_dir + g_logName).c_str(), "w", _SH_DENYNO);
    if (g_log) {
        SYSTEMTIME t;
        GetLocalTime(&t);
        uint32_t srv = 0;
        if (logServerTime(srv))
            fprintf(g_log, "[%02d:%02d:%02d.%03d s%u.%03u] %s\n", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds, srv / 1000,
                    srv % 1000, line);
        else
            fprintf(g_log, "[%02d:%02d:%02d.%03d] %s\n", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds, line);
        fflush(g_log);
    }
}

std::string iniString(const char* key, const std::string& def) {
    char buf[256];
    // VIMP_<KEY> (VIMP_NAME, VIMP_SERVER...) wins over vimp.ini.
    std::string env = "VIMP_";
    for (const char* c = key; *c; ++c) env += static_cast<char>(*c >= 'a' && *c <= 'z' ? *c - 32 : *c);
    DWORD got = GetEnvironmentVariableA(env.c_str(), buf, sizeof buf);
    if (got > 0 && got < sizeof buf) return buf;
    GetPrivateProfileStringA("vimp", key, def.c_str(), buf, sizeof buf, (g_dir + "vimp.ini").c_str());
    return buf;
}

// The install's key, said in HELLO: the server makes this player's `license:` identifier of it (FiveM
// scripts save and ban by that). Made once and kept in %LOCALAPPDATA%\VIMP\license.key, so that it
// outlives a reinstall of the mod; VIMP_LICENSE_KEY sets another one (tests). Empty: none is sent.
extern "C" BOOLEAN NTAPI SystemFunction036(PVOID buf, ULONG len);  // RtlGenRandom, advapi32
std::string g_installKey;

bool goodKey(const std::string& k) {
    if (k.size() < 16 || k.size() > 64) return false;
    for (char c : k)
        if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'))) return false;
    return true;
}

void loadInstallKey() {
    char buf[MAX_PATH] = {};
    DWORD got = GetEnvironmentVariableA("VIMP_LICENSE_KEY", buf, sizeof buf);
    if (got > 0 && got < sizeof buf && goodKey(buf)) {
        g_installKey = buf;
        return;
    }
    got = GetEnvironmentVariableA("LOCALAPPDATA", buf, sizeof buf);
    std::string dir = got > 0 && got < sizeof buf ? std::string(buf) + "\\VIMP\\" : g_dir;
    CreateDirectoryA(dir.c_str(), nullptr);
    std::string file = dir + "license.key";
    if (FILE* f = std::fopen(file.c_str(), "rb")) {
        char k[80] = {};
        size_t n = std::fread(k, 1, sizeof k - 1, f);
        std::fclose(f);
        std::string key(k, n);
        while (!key.empty() && (key.back() == '\n' || key.back() == '\r' || key.back() == ' ')) key.pop_back();
        if (goodKey(key)) {
            g_installKey = key;
            return;
        }
    }
    unsigned char rnd[20];
    if (!SystemFunction036(rnd, sizeof rnd)) return;
    std::string key;
    for (unsigned char c : rnd) {
        char h[3];
        std::snprintf(h, sizeof h, "%02x", c);
        key += h;
    }
    if (FILE* f = std::fopen(file.c_str(), "wb")) {
        std::fwrite(key.data(), 1, key.size(), f);
        std::fclose(f);
        g_installKey = key;  // only a key that was kept: one that changes every run identifies nobody
    }
}

// The player's key (identity.h): made once beside license.key, never sent; each answer to a CHALLENGE carries its
// public key and a signature, which the server turns into the identifier vimpkey:... (nobody can replay it).
identity::Key g_identity;

bool osRandom(unsigned char* p, size_t n) { return SystemFunction036(p, static_cast<ULONG>(n)) != 0; }

void loadIdentity() {
    char buf[MAX_PATH] = {};
    DWORD got = GetEnvironmentVariableA("LOCALAPPDATA", buf, sizeof buf);
    std::string dir = got > 0 && got < sizeof buf ? std::string(buf) + "\\VIMP\\" : g_dir;
    CreateDirectoryA(dir.c_str(), nullptr);
    g_identity = identity::loadOrMake(std::filesystem::path(dir + "identity.key"), osRandom);
}

void loadSettings() {
    char path[MAX_PATH] = {};
    GetModuleFileNameA(g_self, path, MAX_PATH);
    g_dir = path;
    g_dir = g_dir.substr(0, g_dir.find_last_of("\\/") + 1);
    loadInstallKey();
    loadIdentity();

    char pc[64] = "player";
    DWORD n = sizeof pc;
    GetComputerNameA(pc, &n);
    g_cfg.server = iniString("server", g_cfg.server);
    g_cfg.name = iniString("name", pc);
    // Each player's own log unless log= says otherwise: two games of one folder no longer share vimp.log.
    {
        std::string who;
        for (char c : g_cfg.name)
            if (std::isalnum(static_cast<unsigned char>(c)) || c == '-' || c == '_') who += c;
        g_logName = iniString("log", who.empty() ? "vimp.log" : "vimp-" + who + ".log");
    }
    g_cfg.password = iniString("password", "");
    // model = auto (our own ped's model, the default) or a key; fallback_model = what to show when a model can't be made.
    std::string model = iniString("model", "auto");
    g_cfg.sendRealModel = model == "auto" || model.empty();
    if (!g_cfg.sendRealModel) g_cfg.model = std::strtoull(model.c_str(), nullptr, 16);
    std::string fallback = iniString("fallback_model", "");
    if (!fallback.empty()) g_cfg.model = std::strtoull(fallback.c_str(), nullptr, 16);
    g_cfg.probe = iniString("probe", "0") == "1";
    g_cfg.mirror = iniString("mirror", "0") == "1";
    g_cfg.mirrorDelayMs = std::atoi(iniString("mirror_delay_ms", "1500").c_str());
    std::sscanf(iniString("mirror_offset", "2,0").c_str(), "%f,%f", &g_cfg.mirrorOffset[0], &g_cfg.mirrorOffset[1]);
    std::sscanf(iniString("mirror_vehicle_offset", "5,0").c_str(), "%f,%f", &g_cfg.mirrorVehOffset[0],
                &g_cfg.mirrorVehOffset[1]);
    g_cfg.record = iniString("record", "0") == "1";
    std::string jm = iniString("jump_mode", "5");
    g_cfg.jumpMode = jm == "test" ? -1 : (jm == "off" ? -2 : std::atoi(jm.c_str()) % 16);  // 0-15, see kJumpWayCount
    g_cfg.debug = iniString("debug", "0") == "1";
    {
        // car_rot: how a remote car's copy is turned. rad (default): SET_ENTITY_ROTATION gets the pose's pitch, roll
        // and heading as they come (radians in this build); deg: the same times 57.3, in case SET_ENTITY_ROTATION
        // wants degrees; flat: heading only (SET_ENTITY_HEADING), pitch and roll left to its wheels on our ground.
        std::string cr = iniString("car_rot", "rad");
        g_cfg.carRot = cr == "deg" ? 1 : cr == "flat" ? 2 : 0;
    }
    {
        std::string dp = iniString("disable_phone", "1");
        g_phoneOff = dp != "0";
        g_phonePutAway = dp == "2";
        std::string pa = iniString("phone_action", "INPUT_PHONE");
        g_phoneActionOn = pa != "-1" && pa != "none" && !pa.empty();
        if (pa.rfind("0x", 0) == 0 || pa.rfind("0X", 0) == 0) g_phoneAction = static_cast<uint32_t>(std::strtoul(pa.c_str(), nullptr, 16));
        else if (!pa.empty() && std::isdigit(static_cast<unsigned char>(pa[0]))) g_phoneAction = static_cast<uint32_t>(std::strtoul(pa.c_str(), nullptr, 10));
        else if (g_phoneActionOn) g_phoneAction = joaatName(pa);
        // phone_key: keys kept from the game, comma separated (T by default; none: no key kept).
        g_phoneKeys.clear();
        std::string keys = iniString("phone_key", "T");
        for (size_t at = 0; at <= keys.size();) {
            size_t comma = keys.find(',', at);
            if (comma == std::string::npos) comma = keys.size();
            if (int vk = keyByName(keys.substr(at, comma - at))) g_phoneKeys.push_back(vk);
            at = comma + 1;
        }
    }
    g_cfg.promptDebug = iniString("prompt_debug", "0") == "1";
    g_cfg.scripts = iniString("scripts", "1") != "0";
    g_cfg.voice = iniString("voice", "1") != "0";
    {
        std::string k = iniString("voice_key", "N");
        for (auto& c : k) c = static_cast<char>(toupper(static_cast<unsigned char>(c)));
        if (k.size() == 1) g_cfg.voiceKey = static_cast<unsigned char>(k[0]);
        else if (k.size() >= 2 && k[0] == 'F' && atoi(k.c_str() + 1) >= 1 && atoi(k.c_str() + 1) <= 12) g_cfg.voiceKey = VK_F1 + atoi(k.c_str() + 1) - 1;
        else if (k == "CAPSLOCK") g_cfg.voiceKey = VK_CAPITAL;
        else if (k == "LALT" || k == "ALT") g_cfg.voiceKey = VK_LMENU;
        else if (atoi(k.c_str()) > 0) g_cfg.voiceKey = atoi(k.c_str());
    }
    g_cfg.voiceOpen = iniString("voice_mode", "ptt") == "open";
    g_cfg.voiceRange = static_cast<float>(atof(iniString("voice_range", "15").c_str()));
    g_cfg.voiceVolume = static_cast<float>(atof(iniString("voice_volume", "1").c_str()));
    g_cfg.micGain = static_cast<float>(atof(iniString("mic_gain", "1").c_str()));
    g_cfg.vadLevel = static_cast<float>(atof(iniString("voice_vad", "0.02").c_str()));
    g_cfg.voiceIn = iniString("voice_input_device", "");
    g_cfg.voiceOut = iniString("voice_output_device", "");
    g_cfg.voiceHud = iniString("voice_hud", "1") != "0";
    g_cfg.voiceTestTone = iniString("voice_test_tone", "0") == "1";
    g_cfg.autotest = iniString("autotest", "0") == "1";
    g_cfg.observe = iniString("observe",
#ifdef VIMP_TEST_BUILD
                              "1"
#else
                              "0"
#endif
                              ) == "1";
    g_cfg.ragdoll = iniString("ragdoll", "0") == "1";
    g_cfg.carFallback = std::strtoull(iniString("car_fallback", "0xAB8A9425D879B1C4").c_str(), nullptr, 0);
    g_cfg.carClear = static_cast<float>(std::atof(iniString("car_clear", "4").c_str()));
    g_cfg.clearWorldEvery = std::atoi(iniString("clear_world_every", "0").c_str());
    g_cfg.carCommand = iniString("car_command", "1") != "0";
    g_cfg.carSnap = std::max(1.0f, static_cast<float>(std::atof(iniString("car_snap", "6").c_str())));
    g_cfg.carPull = std::clamp(static_cast<float>(std::atof(iniString("car_pull", "3").c_str())), 0.5f, 10.0f);
    g_cfg.carLeadMs = std::clamp(std::atoi(iniString("car_lead_ms", "80").c_str()), 0, 250);
    g_cfg.carAirPose = iniString("car_air", "pose") != "gravity";
    g_cfg.carLeadPastMs = std::clamp(std::atoi(iniString("car_lead_past_ms", "60").c_str()), 0, 250);
    g_cfg.carSnapLift = std::clamp(static_cast<float>(std::atof(iniString("car_snap_lift", "0.3").c_str())), 0.0f, 1.0f);
    g_cfg.carSnapLiftMoving = std::clamp(static_cast<float>(std::atof(iniString("car_snap_lift_moving", "0.05").c_str())), 0.0f, 1.0f);
    g_cfg.placeOffset = iniString("place_offset", "0") == "1";
    g_cfg.playersOnly = iniString("players_only", "1") != "0";
    g_cfg.autotestBump = iniString("autotest_bump", "0") == "1";
    g_cfg.carLift = std::clamp(static_cast<float>(std::atof(iniString("car_lift", "2").c_str())), 0.0f, 10.0f);
    g_cfg.autotestCar = iniString("autotest_car", "0") == "1";
    g_cfg.autotestEnter = iniString("autotest_enter", "0") == "1";
    g_cfg.carTry = iniString("car_try", "last");
    g_cfg.carRayFlags = std::atoi(iniString("car_ray_flags", "2").c_str());
    g_cfg.autotestWeapon = iniString("autotest_weapon", "0") == "1";
    g_cfg.autotestTp = iniString("autotest_tp", "0") == "1";
    g_cfg.autotestSweep = iniString("autotest_sweep", "0") == "1";
    g_cfg.topCam = static_cast<float>(std::atof(iniString("top_cam", "0").c_str()));
    g_cfg.vista = iniString("vista", "0") == "1";
    if (g_cfg.vista && g_cfg.topCam <= 0) g_cfg.topCam = 28.0f;  // about 32 m of ground top to bottom (60 deg)
    g_cfg.sweepNode = iniString("sweep_node", "1") != "0";
    g_cfg.noCollide = iniString("no_collide", "0") == "1";
    {
        std::string jp = iniString("jump_place", "clear");
        g_cfg.jumpPlace = jp == "coords" ? 0 : (jp == "clear" ? 2 : 1);
    }
    {
        std::string a = iniString("autotest_at", "-2283.9,-5936.5,2.9,0");
        g_cfg.autotestTeleport = a != "here" &&
            std::sscanf(a.c_str(), "%f,%f,%f,%f", &g_cfg.autotestAt[0], &g_cfg.autotestAt[1], &g_cfg.autotestAt[2], &g_cfg.autotestAt[3]) >= 3;
    }
    g_cfg.leadMs = std::atoi(iniString("lead_ms", "700").c_str());
    g_cfg.forceGait = iniString("force_gait", "0") == "1";
    g_cfg.retaskDeg = static_cast<float>(std::atof(iniString("retask_deg", "0").c_str()));
    g_cfg.minRate = static_cast<float>(std::atof(iniString("min_rate", "0.8").c_str()));
    g_cfg.taskMs = std::atoi(iniString("task_ms", "0").c_str());
    g_cfg.noRate = iniString("no_rate", "0") == "1";
    g_cfg.aheadMs = std::atoi(iniString("ahead_ms", "500").c_str());
    g_cfg.aheadAdapt = iniString("ahead_adapt", "0") == "1";
    g_cfg.anyMeansRange = static_cast<float>(std::atof(iniString("anymeans_range", "0").c_str()));
    g_cfg.taskCheck = std::atoi(iniString("task_check", "0").c_str());
    g_cfg.aimFace = iniString("aim_face", "1") != "0";
    g_cfg.placeClear = iniString("place_clear", "0") == "1";
    g_cfg.blendAsSpeed = iniString("blend_as", "gait") == "speed";
    g_cfg.maxRate = static_cast<float>(std::atof(iniString("max_rate", "1.4").c_str()));
    {
        std::string k = iniString("debug_key", "F11");
        int fnum = (k.size() > 1 && (k[0] == 'F' || k[0] == 'f')) ? std::atoi(k.c_str() + 1) : 0;
        if (fnum >= 1 && fnum <= 24) g_cfg.debugKey = VK_F1 + fnum - 1;
    }
    {
        std::string m = iniString("move", "lead");
        g_cfg.move = m == "set" ? follow::SET : (m == "task" ? follow::TASK : (m == "lead" ? follow::LEAD : follow::BLEND));
    }
    g_cfg.pedGuard = iniString("ped_guard", "1") != "0";
    g_cfg.enterAnim = iniString("enter_anim", "1") != "0";
    g_cfg.enterKeep = iniString("enter_keep", "1") != "0";
    g_cfg.leaveFlags = std::atoi(iniString("leave_flags", "1").c_str());
    g_cfg.jumpVz = static_cast<float>(std::atof(iniString("jump_vz", "2.5").c_str()));
    g_cfg.jumpHoldMs = std::max(100, std::atoi(iniString("jump_hold_ms", "800").c_str()));
    {
        bool all = iniString("stance_sync", "0") == "1";
        g_cfg.downSync = iniString("down_sync", all ? "1" : "0") == "1";
        g_cfg.duckSync = iniString("duck_sync", "1") == "1";
        g_cfg.duckMoving = iniString("duck_moving", "0") == "slide";  // on by default now (a crouched sender's copy ducks)
        (void)all;
        g_cfg.climbSync = iniString("climb_sync", all ? "1" : "0") == "1";
    }
    // On by default since 0.2.7-beta.5 (punches were not shown at all), with copy_hit_guard: the copy's own blows
    // take nothing from us, only its player's real hits (HURT) do.
    g_cfg.meleeSync = iniString("melee_sync", "1") == "1";
    g_cfg.copyHitGuard = iniString("copy_hit_guard", "1") != "0";
    g_cfg.meleeAtUs = iniString("melee_at_us", "0") == "1";
    g_cfg.respawnMs = std::clamp(std::atoi(iniString("respawn_ms", "400").c_str()), 0, 1500);
    g_cfg.copyHealthFloor = std::clamp(std::atoi(iniString("copy_health_floor", "100").c_str()), 0, 200);
    g_cfg.playerBlips = iniString("player_blips", "1") != "0";
    g_cfg.interpHermite = iniString("interp", "hermite") != "linear";
    g_cfg.emptyWorld = iniString("empty_world", "1") != "0";
    g_cfg.connLostAfterMs = std::max(0, std::min(60, std::atoi(iniString("conn_lost_after", "3").c_str()))) * 1000;
    g_cfg.connLostSeconds = std::max(1, std::min(300, std::atoi(iniString("conn_lost_countdown", "15").c_str())));
    g_cfg.connLostQuit = iniString("conn_lost_quit", "0") == "1";
    g_cfg.connLostRetry = iniString("conn_lost_retry", "0") == "1";
    g_cfg.meleeBlame = iniString("melee_blame", "1") != "0";
    g_cfg.meleeReact = iniString("melee_react", "1") == "0" ? 0 : 1;
    g_cfg.weaponDropSync = iniString("weapon_drop_sync", "1") != "0";
    g_cfg.logUpload = iniString("log_upload", "1") != "0";
    g_cfg.weaponDropOnDeath = iniString("weapon_drop_on_death", "1") != "0";
    g_cfg.weaponDropKey = keyByName(iniString("weapon_drop_key", "none"));
    g_cfg.weaponPickupKey = keyByName(iniString("weapon_pickup_key", "E"));
    {
        std::string dd = iniString("duck_detect", "ducking");
        g_cfg.duckDetect = dd == "crouch" || dd == "1" ? 1 : dd == "height" || dd == "2" ? 2 : 0;
        g_cfg.duckHeight = static_cast<float>(std::atof(iniString("duck_height", "0.70").c_str()));
    }
    {
        std::string cc = iniString("car_controls", "0");
        g_cfg.carControls = cc == "bias" ? 2 : cc == "1" ? 1 : 0;
    }
    g_cfg.carControlsSend = iniString("car_controls_send", "1") != "0";
    g_cfg.pad = iniString("pad", "");
    g_cfg.jackGuard = iniString("jack_guard", "1") != "0";
    g_cfg.jackSync = iniString("jack_sync", "1") != "0";
    g_cfg.jackedLeave = std::atoi(iniString("jacked_leave", "0").c_str());
    {
        std::string pg = iniString("pending_guard", "1");
        g_cfg.pendingGuard = pg == "0" ? 0 : pg == "watch" ? 2 : 1;
    }
    g_cfg.vehState = iniString("veh_state", "1") != "0";
    g_cfg.vehLook = iniString("veh_look", "1") != "0";
    g_cfg.vehParts = iniString("veh_parts", "1") != "0";
    g_cfg.vehBurnout = iniString("veh_burnout", "1") != "0";
    g_cfg.vehLights = iniString("veh_lights", "1") != "0";
    g_cfg.vehPaint = iniString("veh_paint", "1") != "0";
    g_cfg.vehSiren = iniString("veh_siren", "0") == "1";
    g_cfg.weaponGive = iniString("weapon_give", "1") != "0";
    g_cfg.weaponGiveInternal = iniString("weapon_give_internal", "1") != "0";
    g_cfg.outfitSync = iniString("outfit_sync", "1") != "0";
    g_cfg.outfitBody = std::clamp(std::atoi(iniString("outfit_body", "1").c_str()), 0, 2);
    g_cfg.outfitAllow = iniString("outfit_allow", "1") != "0";
    g_cfg.outfitMode = std::clamp(std::atoi(iniString("outfit_mode", "0").c_str()), 0, 2);
    g_cfg.copyTarget = iniString("copy_target", "1") != "0";
    g_cfg.damageSync = iniString("damage_sync", "1") != "0";
    g_cfg.damageByMe = std::clamp(std::atoi(iniString("damage_by_me", "1").c_str()), 0, 2);
    g_cfg.hurtApply = iniString("hurt_apply", "1") == "0" ? 0 : 1;
    g_cfg.shotSync = iniString("shot_sync", "1") != "0";
    g_cfg.shotVehicle = iniString("shot_vehicle", "1") != "0";
    g_cfg.deathSync = iniString("death_sync", "1") != "0";
    g_cfg.aimSync = iniString("aim_sync", "1") != "0";
    g_cfg.aimExtrapMs = std::clamp(std::atoi(iniString("aim_extrap_ms", "80").c_str()), 0, 250);
    g_cfg.shotTask = iniString("shot_task", "0") == "1";
    g_cfg.tags = iniString("tags", "1") != "0";
    g_cfg.tagHeight = static_cast<float>(std::atof(iniString("tag_height", "1.0").c_str()));
    g_cfg.delayMs = std::atoi(iniString("delay_ms", "70").c_str());
    g_cfg.adaptiveDelay = iniString("adaptive_delay", "1") != "0";
    g_cfg.delayMaxMs = std::max(g_cfg.delayMs, std::atoi(iniString("delay_max_ms", "400").c_str()));
    g_cfg.delayStallMs = std::max(0, std::atoi(iniString("delay_stall_ms", "150").c_str()));
    g_cfg.teleportM = static_cast<float>(std::atof(iniString("teleport_m", "8").c_str()));
    // The test bench (the mirror, the probe, the autotest...) only with dev=1 (or VIMP_DEV=1): an old vimp.ini
    // from the tests must not put a copy of us in a normal game.
    g_cfg.dev = iniString("dev",
#ifdef VIMP_TEST_BUILD
                          "1"
#else
                          "0"
#endif
                          ) == "1";
    if (!g_cfg.dev) {
        std::string off;
        auto drop = [&](bool& on, const char* what) { if (on) { off += std::string(" ") + what; on = false; } };
        drop(g_cfg.mirror, "mirror=1");
        drop(g_cfg.probe, "probe=1");
        drop(g_cfg.record, "record=1");
        drop(g_cfg.autotest, "autotest=1");
        drop(g_cfg.observe, "observe=1");
        drop(g_cfg.vista, "vista=1");
        drop(g_cfg.voiceTestTone, "voice_test_tone=1");
        if (g_cfg.topCam > 0) { off += " top_cam"; g_cfg.topCam = 0; }
        if (g_cfg.jumpMode == -1) { off += " jump_mode=test"; g_cfg.jumpMode = 5; }
        if (!off.empty()) logf("dev tools off: ignoring%s (set dev=1 to use them)", off.c_str());
    }
    logf("settings: server %s, name '%s', model 0x%016llX, move %s, delay %d ms%s", g_cfg.server.c_str(),
         g_cfg.name.c_str(), static_cast<unsigned long long>(g_cfg.model), follow::name(g_cfg.move),
         g_cfg.delayMs, g_cfg.adaptiveDelay ? (" (adaptive, up to " + std::to_string(g_cfg.delayMaxMs) + " ms)").c_str() : "");
    logf("build: vimp.asi commit %s, built %s %s; log %s%s", VIMP_COMMIT, __DATE__, __TIME__, g_logName.c_str(),
#ifdef VIMP_TEST_BUILD
         "; test build (dev/observe default on, mirror off)"
#else
         ""
#endif
    );
    logf("options: players_only %d, car_command %d, car_fallback 0x%llX, car_clear %.1f, car_snap %.1f, car_pull %.1f, "
         "ahead_ms %d, lead_ms %d, voice %d, debug %d, dev %d",
         (int)g_cfg.playersOnly, (int)g_cfg.carCommand, (unsigned long long)g_cfg.carFallback, g_cfg.carClear, g_cfg.carSnap,
         g_cfg.carPull, g_cfg.aheadMs, g_cfg.leadMs, (int)g_cfg.voice, (int)g_cfg.debug, (int)g_cfg.dev);
    logf("placing: place_offset %d, car_snap_lift %.2f, car_snap_lift_moving %.2f", (int)g_cfg.placeOffset, g_cfg.carSnapLift,
         g_cfg.carSnapLiftMoving);
    logf("anim options: ped_guard %d, enter_anim %d, enter_keep %d, leave_flags %d, jump_mode %d, jump_vz %.1f, jump_hold_ms %d, "
         "down_sync %d, duck_sync %d, climb_sync %d, melee_sync %d, car_controls %s, jack_guard %d",
         (int)g_cfg.pedGuard, (int)g_cfg.enterAnim, (int)g_cfg.enterKeep, g_cfg.leaveFlags, g_cfg.jumpMode, g_cfg.jumpVz, g_cfg.jumpHoldMs,
         (int)g_cfg.downSync, (int)g_cfg.duckSync, (int)g_cfg.climbSync, (int)g_cfg.meleeSync,
         g_cfg.carControls == 1 ? "1" : g_cfg.carControls == 2 ? "bias" : "0", (int)g_cfg.jackGuard);
    logf("jack options: jack_sync %d, jacked_leave %d", (int)g_cfg.jackSync, g_cfg.jackedLeave);
    logf("duck options: duck_detect %s, duck_height %.2f",
         g_cfg.duckDetect == 1 ? "crouch" : g_cfg.duckDetect == 2 ? "height" : "ducking", g_cfg.duckHeight);
    logf("port options: pending_guard %s, veh_state %d, veh_look %d, veh_parts %d, veh_burnout %d, veh_lights %d, veh_paint %d, veh_siren %d, car_controls_send %d, "
         "weapon_give %d, weapon_give_internal %d, outfit_sync %d, outfit_body %d, outfit_allow %d, outfit_mode %d",
         g_cfg.pendingGuard == 2 ? "watch" : g_cfg.pendingGuard ? "1" : "0", (int)g_cfg.vehState, (int)g_cfg.vehLook,
         (int)g_cfg.vehParts, (int)g_cfg.vehBurnout, (int)g_cfg.vehLights, (int)g_cfg.vehPaint, (int)g_cfg.vehSiren,
         (int)g_cfg.carControlsSend, (int)g_cfg.weaponGive,
         (int)g_cfg.weaponGiveInternal,
         (int)g_cfg.outfitSync, g_cfg.outfitBody, (int)g_cfg.outfitAllow, g_cfg.outfitMode);
    logf("pvp options: copy_target %d, damage_sync %d, damage_by_me %d, hurt_apply %d, shot_sync %d, death_sync %d, aim_sync %d, shot_task %d",
         (int)g_cfg.copyTarget, (int)g_cfg.damageSync, g_cfg.damageByMe, g_cfg.hurtApply, (int)g_cfg.shotSync, (int)g_cfg.deathSync, (int)g_cfg.aimSync, (int)g_cfg.shotTask);
}

// ---- network ------------------------------------------------------------------------------------
SOCKET g_sock = INVALID_SOCKET;
sockaddr_storage g_server{};
int g_serverLen = 0;

bool openPlainSocket();

// server=room:<code>@<introducer>: asks the introducer, from the socket the game then uses, where the server is
// (rendezvous.h). Up to 5 s, once at start. Sets g_sock and g_server.
// What is left until `until` (GetTickCount64), as select's timeout.
timeval msLeft(uint64_t until) {
    const uint64_t now = GetTickCount64(), left = until > now ? until - now : 0;
    return timeval{static_cast<long>(left / 1000), static_cast<long>((left % 1000) * 1000)};
}

// One question to the introducer (LOOKUP or RELAY_REQ), asked every 500 ms up to 10 times; its answer (INTRO or
// RELAY_OFFER), or one that is not valid when none came.
rdv::Intro askIntroducer(const std::vector<uint8_t>& ask, uint8_t answerType, const sockaddr_storage& intro, int introLen) {
    for (int attempt = 0; attempt < 10; ++attempt) {
        sendto(g_sock, reinterpret_cast<const char*>(ask.data()), static_cast<int>(ask.size()), 0,
               reinterpret_cast<const sockaddr*>(&intro), introLen);
        const uint64_t until = GetTickCount64() + 500;
        while (GetTickCount64() < until) {
            fd_set rd;
            FD_ZERO(&rd);
            FD_SET(g_sock, &rd);
            timeval tv = msLeft(until);
            if (select(0, &rd, nullptr, nullptr, &tv) <= 0) break;
            uint8_t buf[64];
            sockaddr_storage from{};
            int fromLen = sizeof from;
            const int n = recvfrom(g_sock, reinterpret_cast<char*>(buf), sizeof buf, 0, reinterpret_cast<sockaddr*>(&from), &fromLen);
            if (n <= 0) continue;
            const rdv::Intro r = rdv::parseIntro(buf, static_cast<size_t>(n), answerType);
            if (r.valid) return r;
        }
    }
    return rdv::Intro{};
}

// g_server from an INTRO or RELAY_OFFER; false if its IP family is not the socket's.
bool setServerFrom(const rdv::Intro& r, int family, const std::string& room, const char* what) {
    g_server = {};
    if (r.family == 4 && family == AF_INET) {
        auto* a = reinterpret_cast<sockaddr_in*>(&g_server);
        a->sin_family = AF_INET;
        std::memcpy(&a->sin_addr, r.ip, 4);
        a->sin_port = htons(r.port);
        g_serverLen = sizeof(sockaddr_in);
    } else if (r.family == 6 && family == AF_INET6) {
        auto* a = reinterpret_cast<sockaddr_in6*>(&g_server);
        a->sin6_family = AF_INET6;
        std::memcpy(&a->sin6_addr, r.ip, 16);
        a->sin6_port = htons(r.port);
        g_serverLen = sizeof(sockaddr_in6);
    } else {
        logf("room %s: %s is of another IP family than the introducer's", room.c_str(), what);
        return false;
    }
    char text[64] = {};
    inet_ntop(family, family == AF_INET ? static_cast<void*>(&reinterpret_cast<sockaddr_in*>(&g_server)->sin_addr)
                                        : static_cast<void*>(&reinterpret_cast<sockaddr_in6*>(&g_server)->sin6_addr),
              text, sizeof text);
    logf("room %s: %s at %s port %u", room.c_str(), what, text, r.port);
    return true;
}

bool sameAsServer(const sockaddr_storage& a) {
    if (a.ss_family != g_server.ss_family) return false;
    if (a.ss_family == AF_INET) {
        auto *x = reinterpret_cast<const sockaddr_in*>(&a), *y = reinterpret_cast<const sockaddr_in*>(&g_server);
        return x->sin_port == y->sin_port && std::memcmp(&x->sin_addr, &y->sin_addr, 4) == 0;
    }
    auto *x = reinterpret_cast<const sockaddr_in6*>(&a), *y = reinterpret_cast<const sockaddr_in6*>(&g_server);
    return x->sin6_port == y->sin6_port && std::memcmp(&x->sin6_addr, &y->sin6_addr, 16) == 0;
}

// server=room:<code>@<introducer>: asks the introducer, from the socket the game then uses, where the server is
// (rendezvous.h), then waits up to 1.5 s for the server's PUNCH; with none, asks for the introducer's relay and sends
// the game there. Once at start, up to about 12 s. Sets g_sock and g_server.
bool openRoomSocket(const std::string& room, const std::string& host, const std::string& port) {
    addrinfo hints{}, *res = nullptr;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    if (getaddrinfo(host.c_str(), port.c_str(), &hints, &res) != 0 || !res) {
        logf("room %s: cannot resolve the introducer %s", room.c_str(), host.c_str());
        return false;
    }
    sockaddr_storage intro{};
    std::memcpy(&intro, res->ai_addr, res->ai_addrlen);
    const int introLen = static_cast<int>(res->ai_addrlen);
    const int family = res->ai_family;
    freeaddrinfo(res);
    g_sock = socket(family, SOCK_DGRAM, IPPROTO_UDP);
    if (g_sock == INVALID_SOCKET) { logf("socket failed: %d", WSAGetLastError()); return false; }
    const rdv::Intro r = askIntroducer(rdv::lookup(room), rdv::kIntro, intro, introLen);
    if (!r.valid) {
        logf("room %s: the introducer %s did not answer in 5 s", room.c_str(), host.c_str());
        return false;
    }
    if (!r.found) {
        logf("room %s: the introducer %s knows no such server (is it running, with sv_introducer?)", room.c_str(), host.c_str());
        return false;
    }
    if (!setServerFrom(r, family, room, "the server")) return false;
    // The server punches toward us when the introducer tells it: its PUNCH coming through means the way is open.
    const uint64_t until = GetTickCount64() + rdv::kPunchWaitMs;
    while (GetTickCount64() < until) {
        fd_set rd;
        FD_ZERO(&rd);
        FD_SET(g_sock, &rd);
        timeval tv = msLeft(until);
        if (select(0, &rd, nullptr, nullptr, &tv) <= 0) break;
        uint8_t buf[64];
        sockaddr_storage from{};
        int fromLen = sizeof from;
        const int n = recvfrom(g_sock, reinterpret_cast<char*>(buf), sizeof buf, 0, reinterpret_cast<sockaddr*>(&from), &fromLen);
        if (n > 0 && rdv::isPunch(buf, static_cast<size_t>(n)) && sameAsServer(from)) {
            logf("room %s: the server's punch came through: joining it directly", room.c_str());
            return true;
        }
    }
    const rdv::Intro o = askIntroducer(rdv::relayRequest(room), rdv::kRelayOffer, intro, introLen);
    if (o.valid && o.found) return setServerFrom(o, family, room, "no punch from the server: through the introducer's relay");
    logf("room %s: no punch from the server and no relay offered: trying the server directly anyway", room.c_str());
    return true;
}

bool openSocket() {
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) { logf("WSAStartup failed"); return false; }
    std::string room, introHost, introPort;
    if (rdv::parseRoomAddress(g_cfg.server, room, introHost, introPort)) {
        if (!openRoomSocket(room, introHost, introPort)) {
            if (g_sock != INVALID_SOCKET) closesocket(g_sock);
            g_sock = INVALID_SOCKET;
            return false;
        }
    } else if (!openPlainSocket()) {
        return false;
    }
    u_long nb = 1;
    ioctlsocket(g_sock, FIONBIO, &nb);
    // Without this, an ICMP "port unreachable" (server not up yet) fails later receives.
    BOOL off = FALSE;
    DWORD ret = 0;
    WSAIoctl(g_sock, _WSAIOW(IOC_VENDOR, 12) /* SIO_UDP_CONNRESET */, &off, sizeof off, nullptr, 0, &ret, nullptr,
             nullptr);
    logf("socket ready for %s", g_cfg.server.c_str());
    return true;
}

bool openPlainSocket() {
    std::string host = g_cfg.server, port = "7788";
    size_t colon = host.rfind(':');
    if (colon != std::string::npos && host.find(':') == colon) {  // host:port (not a bare IPv6 address)
        port = host.substr(colon + 1);
        host = host.substr(0, colon);
    }
    addrinfo hints{}, *res = nullptr;
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    if (getaddrinfo(host.c_str(), port.c_str(), &hints, &res) != 0 || !res) {
        logf("cannot resolve %s", g_cfg.server.c_str());
        return false;
    }
    std::memcpy(&g_server, res->ai_addr, res->ai_addrlen);
    g_serverLen = static_cast<int>(res->ai_addrlen);
    g_sock = socket(res->ai_family, SOCK_DGRAM, IPPROTO_UDP);
    freeaddrinfo(res);
    if (g_sock == INVALID_SOCKET) { logf("socket failed: %d", WSAGetLastError()); return false; }
    return true;
}

// Per second, for the "net:" line: datagrams and bytes each way.
struct NetCount { uint32_t sent = 0, got = 0; uint64_t sentBytes = 0, gotBytes = 0; } g_net;

void sendMsg(const Writer& w) {
    if (g_sock == INVALID_SOCKET) return;
    ++g_net.sent;
    g_net.sentBytes += w.b.size();
    sendto(g_sock, reinterpret_cast<const char*>(w.b.data()), static_cast<int>(w.b.size()), 0,
           reinterpret_cast<const sockaddr*>(&g_server), g_serverLen);
}

// ---- state --------------------------------------------------------------------------------------

// Why another player's shot was not shown here (combatsync.h), counted per copy.
enum ShotSkip : uint8_t { SKIP_OFF, SKIP_NO_COPY, SKIP_DEAD, SKIP_VEHICLE, SKIP_BAD, SKIP_TOO_SOON, SKIP_LATE, SKIP_N };
const char* const kShotSkipName[SKIP_N] = {"shot_sync off", "no copy here", "copy dead", "copy in a vehicle", "bad target",
                                           "under 40 ms after the last", "over 2 s late"};

// What became of another player's weapon, aim and shots on its copy here: in all, and since the last report to the
// server (the ...New fields; syncreport.h).
struct SyncCounts {
    uint32_t got = 0, shown = 0, skipped = 0, fromHand = 0;  // its SHOOT events: arrived, shown, not shown, shown from the gun hand
    uint32_t skipWhy[SKIP_N] = {};
    uint32_t gotNew = 0, shownNew = 0, skippedNew = 0;
    uint32_t outfitWant = 0, outfitHave = 0, outfitMiss = 0;  // last outfit verify (Kerosene-style 1:1)
    uint32_t shotT = 0, lastShotT = 0;                        // the shot being played and the last one shown (their player's clock)
    uint32_t aimOrders = 0, aimFailed = 0, aimEnds = 0, gunMisses = 0;
    uint32_t aimFailedNew = 0;
    bool gunMiss = false;
    uint32_t held = 0;                                        // what the copy held at the last report
    bool compared = false;
    uint64_t said = 0;                                        // the summary line last written (a sum of the counts)
};

struct Remote {
    SyncCounts sync;
    std::string name;
    uint64_t model = 0;
    uint64_t nextTaskCheck = 0;  // task_check
    uint64_t delayedJumpAt = 0;  // jump ways 10-12: when the jump order goes
    int lastTaskStatus = -1, taskStatusLogs = 0, taskRedo = 0;
    bool haveInfo = false;
    uint16_t owner = 0;
    uint8_t kind = ENTITY_PLAYER;
    std::deque<std::pair<uint32_t, Pose>> samples;  // by the time they were taken (shared clock, or ours for the mirror)
    struct Ev { uint32_t t; uint8_t kind; std::vector<uint8_t> data; };
    std::deque<Ev> events;  // played when the timeline reaches their time
    bool localClock = false;                          // the mirror: times are our own nowMs()
    uint64_t lastSeen = 0;
    bool left = false;
    Ped ped;
    bool spawned = false;
    uint64_t nextSpawnTry = 0;
    int spawnFails = 0;
    uint64_t lastTask = 0;
    bool standing = false;
    uint64_t firstSeen = 0;
    uint64_t lastReport = 0;
    int delayMs = -1;          // -1: g_cfg.delayMs (the mirror uses its own)
    uint64_t lastJump = 0;
    int jumpVariant = -1;      // the way of jumping tried last (jump test), -1: none pending
    float jumpZ = 0;           // the ped's height when told to jump
    bool jumpSeen = false;
    bool jumpAnim = false;
    uint64_t spawnedModel = 0;
    // Stage 2. For a vehicle, `ped` is the vehicle.
    uint16_t vehNet = 0;       // the vehicle this player is in (0: on foot), and the seat (-1 driver)
    int8_t seat = 0;
    uint64_t lastSeatTry = 0, leaving = 0;
    bool hiddenNoCar = false;  // in a vehicle we have no copy of: hidden, not walking in the air (seatPed)
    uint64_t weapon = 0;
    bool aiming = false;
    float aimAt[3] = {};  // where it aims (the weapon node's 21-byte form), and when that came
    uint64_t aimAtWhen = 0;
    float aimPrev[3] = {};     // the aim point before the last (for aim_extrap_ms)
    uint64_t aimPrevWhen = 0;
    uint64_t weaponTried = 0;  // the weapon last put in the ped's hand
    arm::State arm;            // weapon_give: what its ped was given and holds (weaponsync.h), for ped armPed
    Ped armPed;
    int16_t health = 0;
    bool dead = false, haveHealth = false;
    uint64_t lastShot = 0;
    int shotsLogged = 0;
    float shotAt[3] = {};      // where its last shot went and when (aimsync.h: the copy keeps its weapon up at it)
    uint64_t shotAtWhen = 0;
    aim::State aimState;       // aim_sync: the aim order its ped has, for ped aimPed
    Ped aimPed;
    uint64_t aimCheckAt = 0;   // when to look whether the gun task took
    int jumpWay = -1;          // the way of the jump playing now
    follow::State follow;      // walk orders and standing (follow.h)
    float prevZ = 0;
    uint64_t prevZT = 0;
    float lastErr = 0;         // for the debug panel
    int eventsPlayed = 0;
    // A remote car's copy, measured each second (driveVehicle): off its pose across the ground, its height above
    // the ground here and its pose's, and how many times it was put back at once.
    struct CarStats {
        int n = 0, snaps = 0, wheels = 0, still = 0, rotSet = 0;  // frames on all wheels, left alone, rotation written
        double errSum = 0, errMax = 0, aglSum = 0, aglMax = 0, poseAglSum = 0, speedSum = 0;
    } car;
    // What the debug tools say about it (ents, the F11 panel, the marks over remote cars), logged when it changes.
    std::string state = "announced";
    uint64_t stateSince = 0, lastData = 0;
    int spawnTries = 0;
    int diagFrames = 0, starved = 0;      // frames measured this second, and those past its newest pose
    // On foot and moving, this second (drive): how far the ped is behind its pose along the motion (+ behind,
    // - ahead) and beside it, how often it was placed part of the way, and the walk animation's rate. Says whether
    // a copy that is "off" lags, runs ahead or cuts corners.
    struct MoveStats {
        int n = 0, places = 0, rateN = 0;
        double behindSum = 0, besideSum = 0, rateSum = 0;
    } diagMove;
    bool keptIn = false;                  // enter_keep: seated before its sender, left in (logged once)
    double diagErrSum = 0, diagErrMax = 0;
    float diagPrev[3] = {};               // where its ped or car was a second ago (the speed we show)
    uint64_t diagLast = 0;
    uint64_t carSince = 0, carPrevT = 0;
    float carPrevZ = 0;
    uint64_t carAirSince = 0;             // car_air: off its wheels since (0: on them)
    int carBoat = -1;                     // car_air: its model is a boat (-1 not asked)
    int carAirN = 0;                      // frames its height followed its pose (for the log)
    bool carPlaced = false;
    bool carStill = false;  // at rest at its pose: left to its own physics (driveVehicle; hysteresis)
    // Animation sync (animsync.h).
    anim::MotionNode motion;           // its NODE_MOTION (an older client sends none)
    bool haveMotion = false;
    uint64_t motionAt = 0;
    anim::BoardState board;            // getting in and out with the animation
    bool guardBlocked = false;         // ped guard: it cannot take orders now
    int guardBlocks = 0;
    uint8_t stance = 0;                // 0 none, 1 down (knocked out), 2 ducking, 3 climbing
    uint64_t stanceAt = 0, fallSince = 0, duckRenew = 0;
    uint8_t prevMotion = 0;
    anim::Melee melee;                 // its last EVENT_MELEE
    bool meleeFacedSaid = false;       // melee_at_us=0: "faces us" logged for this fight
    bool meleeOn = false;
    uint64_t meleeAt = 0, meleeTasked = 0;
    anim::Controls controls;           // a vehicle: its driver's controls (NODE_CONTROLS)
    uint64_t controlsAt = 0;
    // Network sync (jitter.h): how far behind the shared clock it is drawn (adaptive_delay), and the news it had.
    jitter::Delay delay;
    bool stale = false;                // no news for 5 s: its copy is gone, its record kept until news comes again
    uint64_t staleSince = 0;
    // player_blips (blips.h): the map blip on its copy, and the copy it is on.
    int blip = 0;
    Ped blipPed;
};

// Our own vehicles: one we drive (or drove) gets a network id from the server and we send its pose.
struct MyVehicle {
    Vehicle veh;
    uint16_t net = 0;
    uint64_t model = 0;
    bool modelSent = false;
    uint64_t lastNear = 0;
    float prev[3] = {0, 0, 0};
    uint64_t prevT = 0, rotSaid = 0;
    uint16_t epoch = 0;   // the server's count of hand-overs (KIND_OWNER): our MOVEs of it carry it
    bool handed = false;  // the server handed it to us (it was someone else's copy)
};
std::map<uint16_t, MyVehicle> g_myVehicles;  // by our own number for it (the CLAIM's local)

// Shared population (popshare.h, the server's vimp_population): our role, and as a host the game's own people and
// cars we share, by our number for them (0x4000 and up: never one of our vehicles').
popshare::Told g_pop;
bool popHost() { return g_pop.role == popshare::HOST; }
struct Npc {
    Entity e;
    uintptr_t ptr = 0;  // the game's pointer (its key: the same entity while it lives)
    bool car = false;
    uint16_t net = 0;
    uint64_t model = 0;
    bool modelSent = false;
    float prev[3] = {0, 0, 0};
    uint64_t prevT = 0;
    int32_t sentVeh = -1;  // the VEHICLE node said (net << 8 | seat), -1 none yet
};
std::map<uint16_t, Npc> g_npcs;
uint16_t g_npcNext = 0;
// ITEM_ENTITY for one of the people or cars we share: its network id. False: not one of them.
bool npcEntity(uint16_t local, uint16_t net) {
    auto f = g_npcs.find(local);
    if (f == g_npcs.end()) return false;
    f->second.net = net;
    return true;
}
// The mirror's copy of our vehicle `local`.
uint16_t mirrorVehNet(uint16_t local) { return static_cast<uint16_t>(0xFF00 | (local & 0xFF)); }

// The mirror (mirror=1): a remote of our own, fed with our pose `mirror_delay_ms` late and moved
// aside, driven exactly as a remote player is, so the sync can be measured with one game and no server.
constexpr uint16_t kMirrorId = 0xFFFF;
struct MirrorStats {
    uint64_t since = 0;
    int n = 0, gaitMatch = 0, placed = 0;
    double errSum = 0, errMax = 0, headSum = 0;
    int taskRedo = 0;  // task_check=2: walk orders given again because the ped had none
    int shotsOut = 0, shotsIn = 0, aimFrames = 0, weaponChanges = 0;  // our shots, the mirror's played ones, frames we aimed
    int vehFrames = 0, vehMatch = 0, carN = 0;  // frames we were in a vehicle, and the mirror in its copy's same seat
    double carErrSum = 0, carErrMax = 0;
    double carRiseMax = 0;        // the most a remote's car stood above its pose before we placed it (pushed up)
    int carDriverN = 0, carDriverIn = 0;  // frames a remote car had a driver pose, and its driver sat in it here
    int aimN = 0;           // frames the remote aimed and we had its aim point
    double aimErrSum = 0;   // degrees between the copy's facing and the way to the aim point
    int lagN = 0;
    double lagSum = 0;
    double speedSum = 0, wantSpeedSum = 0;  // moving: the ped's speed against the pose's
    int gm[4][4] = {};                      // frames by the pose's gait (row) and the ped's (column): 0 still, 1 walk, 2 run, 3 sprint
    int gs[4][4] = {};                      // the same with the ped's gait from its speed (IS_PED_RUNNING and co. say "still" for a tasked ped)
    int gaitSpeedMatch = 0;
} g_mstats, g_mtotal;

// "walk: 80% walk 15% run | run: ..." for the rows the run had.
std::string gaitMatrix(const MirrorStats& m, const MirrorStats* base = nullptr, bool bySpeed = false) {
    static const char* nm[4] = {"still", "walk", "run", "sprint"};
    std::string out;
    for (int w = 0; w < 4; ++w) {
        int row[4], tot = 0;
        for (int g = 0; g < 4; ++g) tot += row[g] = bySpeed ? m.gs[w][g] - (base ? base->gs[w][g] : 0) : m.gm[w][g] - (base ? base->gm[w][g] : 0);
        if (tot < 10) continue;
        char b[120];
        snprintf(b, sizeof b, "%s%s %d: %d/%d/%d/%d%%", out.empty() ? "" : " | ", nm[w], tot, row[0] * 100 / tot, row[1] * 100 / tot,
                 row[2] * 100 / tot, row[3] * 100 / tot);
        out += b;
    }
    return out.empty() ? "-" : out;
}  // g_mtotal: never reset (autotest parts)

int g_myId = -1;
// When the server last sent us something of the game (a welcome, a snapshot, a player's details).
uint64_t g_lastFromServer = 0;
// Our session's token (WELCOME): after 2 s with nothing from the server, sent once a second (REBIND), so a router
// that gave us another port does not cost us the session (the server moves it to where we now come from).
uint64_t g_token = 0, g_lastRebind = 0;
// The connection-lost box (netlost.h): when the server last sent anything at all (a pong too), whether it ever let us
// in since we started (or since we last left), and the countdown.
uint64_t g_lastHeard = 0;
bool g_everJoined = false;
netlost::Watch g_lost;
netlost::Retry g_retry;  // conn_lost_retry=1: when to try to join again after we left
uint64_t g_retryUntil = 0;  // and until when HELLOs go after a try (the CHALLENGE and its answer fit in it)
uint64_t g_lostAt = 0;  // when we left at the end of the countdown (the box stays a while)
std::atomic<bool> g_keepAlive{true};
std::string g_refused;
// The CHALLENGE (docs/PROTOCOL.md): the server sends a salt, we answer with its proof, which shows we get what is
// sent to our address and, with CH_PASSWORD, that we know the password (never sent itself). An older server that
// only asks for it ("this server needs a password") gets the password in clear, once asked.
uint8_t g_salt[16] = {};
bool g_haveSalt = false;
bool g_saltNeedsPassword = false;
bool g_passwordPlain = false;
std::string g_connecting;  // what the server's scripts show while they decide about us (CONNECTING)
std::map<uint16_t, Remote> g_remotes;
uint64_t g_lastHello = 0, g_lastPose = 0, g_lastPong = 0;
uint64_t g_nextPose = 0;  // when our next pose goes: every 50 ms on average, whatever the frame rate
// This start's session number, in HELLO and repeated in WELCOME: a new one each time we start over (our reliable
// lanes begin again), so the server opens a new session, and a WELCOME of an earlier start is not taken.
uint64_t g_session = 0;
uint64_t newSession() {
    LARGE_INTEGER c;
    QueryPerformanceCounter(&c);
    uint64_t h = static_cast<uint64_t>(c.QuadPart) ^ (static_cast<uint64_t>(GetCurrentProcessId()) << 32) ^ GetTickCount64();
    h ^= h >> 33;
    h *= 0xFF51AFD7ED558CCDull;
    h ^= h >> 33;
    return h ? h : 1;
}
uint32_t g_seq = 0;
RelSend g_relSend;
RelRecv g_relRecv;
ClockSync g_clock;
uint64_t g_sentModel = 0;   // the model our appearance node last said (0: say it again)
uint16_t g_nodeVersion = 0;
// A vehicle's CONTROLS node is versioned per vehicle: after a hand-over the new driver's has to be newer than the
// last driver's, and g_nodeVersion counts only our own.
std::map<uint16_t, uint16_t> g_controlsVersion;
int32_t g_sentVeh = -1;            // the VEHICLE node last sent: net << 8 | seat (-1: send again)
uint64_t g_sentWeapon = ~0ull;     // weapon | aiming << 63
aim::OwnAim g_ownAim;              // our aim flag as it is sent
struct OwnShots { uint32_t sent = 0, sentNew = 0, capped = 0; } g_ownShots;  // our SHOOT events (syncreport.h)
int32_t g_sentHealth = INT32_MIN;  // health | dead << 16
uint64_t g_lastHealthSent = 0, g_lastShotSent = 0;
uint8_t g_lastLocalFlags = 0;
float g_prevPos[3] = {0, 0, 0};
uint64_t g_prevPosT = 0;

// Milliseconds on GetTickCount64's scale, from the performance counter. GetTickCount64 moves in steps of 15.6 ms:
// our poses were stamped up to 15 ms off, their velocity (metres over those steps) was up to 30 % off at 20 Hz, a
// pose went every 62 ms instead of 50 (the next step past 50), and remotes were drawn at times that stood still one
// frame and jumped two the next (a car at 30 m/s: 0.5 m at once). The counter is exact to a microsecond.
uint64_t nowMs() {
    static const int64_t freq = [] { LARGE_INTEGER f; QueryPerformanceFrequency(&f); return f.QuadPart > 0 ? f.QuadPart : 1; }();
    static const int64_t base = [] { LARGE_INTEGER c; QueryPerformanceCounter(&c); return c.QuadPart; }();
    static const uint64_t tick0 = GetTickCount64();
    LARGE_INTEGER c;
    QueryPerformanceCounter(&c);
    int64_t d = c.QuadPart - base;
    if (d < 0) d = 0;
    return tick0 + static_cast<uint64_t>(d / freq) * 1000 + static_cast<uint64_t>((d % freq) * 1000 / freq);
}
// The shared clock as we draw and stamp with it (jitter.h ClockSlew: g_clock's estimate, reached a little at a time).
jitter::ClockSlew g_shownClock;
uint32_t sharedNow(uint64_t now) { return g_shownClock.have ? g_shownClock.serverNow(now) : g_clock.serverNow(now); }
// How late each sender's newest poses come, by the player whose game drives the entity (its car shares it).
std::map<uint16_t, jitter::Lateness> g_lateness;
// How long after the pass before this one began (ms): poses read after a pause of ours waited for us (delay_stall_ms).
uint64_t g_passGap = 0;
jitter::Params jitterParams() {
    jitter::Params k;
    k.minMs = g_cfg.delayMs;
    k.maxMs = std::max(g_cfg.delayMs, g_cfg.delayMaxMs);
    k.stallMs = g_cfg.delayStallMs;
    return k;
}

bool logServerTime(uint32_t& ms) {
    if (!g_clock.have) return false;
    ms = g_clock.serverNow(nowMs());
    return true;
}

bool badModel(uint64_t m);
void deletePed(Remote& rm);

// VEHICLE, WEAPON and HEALTH nodes (stage 2), for a remote or the mirror. false: not one of these.
bool applyNode(Remote& rm, uint8_t node, const std::vector<uint8_t>& d) {
    if (node == NODE_VEHICLE && d.size() >= 3) {
        uint16_t net;
        std::memcpy(&net, d.data(), 2);
        int8_t seat = static_cast<int8_t>(d[2]);
        if (net != rm.vehNet || seat != rm.seat)
            logf("%s: %s", rm.name.c_str(), net ? ("in vehicle " + std::to_string(net) + ", seat " + std::to_string(seat)).c_str() : "on foot");
        rm.vehNet = net;
        rm.seat = seat;
        rm.lastSeatTry = 0;
        return true;
    }
    if (node == NODE_WEAPON && d.size() >= 8) {
        std::memcpy(&rm.weapon, d.data(), 8);
        rm.aiming = d.size() > 8 && (d[8] & 1);
        if (d.size() >= 21) {
            if (rm.aimAtWhen) {
                std::memcpy(rm.aimPrev, rm.aimAt, 12);
                rm.aimPrevWhen = rm.aimAtWhen;
            }
            std::memcpy(rm.aimAt, d.data() + 9, 12);
            rm.aimAtWhen = nowMs();
        }
        return true;
    }
    if (node == anim::NODE_MOTION) {
        anim::MotionNode m;
        if (anim::readMotion(d, m)) {
            bool special = m.motion >= anim::M_JUMP || (rm.haveMotion && rm.motion.motion >= anim::M_JUMP);
            if (!rm.haveMotion || m.bits != rm.motion.bits || m.enterNet != rm.motion.enterNet || (special && m.motion != rm.motion.motion))
                logf("%s: motion %s%s%s", rm.name.c_str(), anim::motionName(m.motion), (m.bits & anim::MB_DUCK) ? " ducking" : "",
                     (m.bits & anim::MB_ENTERING) ? (" getting into vehicle " + std::to_string(m.enterNet) + " seat " +
                                                     std::to_string(m.enterSeat)).c_str() : "");
            rm.motion = m;
            rm.haveMotion = true;
            rm.motionAt = nowMs();
        }
        return true;
    }
    if (node == anim::NODE_CONTROLS) {
        if (anim::readControls(d, rm.controls)) rm.controlsAt = nowMs();
        return true;
    }
    if (node == NODE_HEALTH && d.size() >= 3) {
        std::memcpy(&rm.health, d.data(), 2);
        rm.dead = d[2] != 0;
        rm.haveHealth = true;
        return true;
    }
    return false;
}

// Adds a pose taken at `t`, in time order whatever order it arrived in (proto/src/timeline.rs).
// true: it was new (not a repeat, not older than all we keep).
bool pushSample(Remote& rm, uint32_t t, const Pose& p, size_t cap) {
    rm.lastData = nowMs();
    auto it = rm.samples.end();
    while (it != rm.samples.begin() && tdiff(std::prev(it)->first, t) > 0) --it;
    if (it != rm.samples.begin() && std::prev(it)->first == t) return false;  // a repeat
    if (it == rm.samples.begin() && rm.samples.size() >= cap) return false;  // older than all we keep
    rm.samples.insert(it, {t, p});
    while (rm.samples.size() > cap) rm.samples.pop_front();
    return true;
}

// The blob being put together (scripts: resource files, events, state).
std::vector<uint8_t> g_blob;
uint8_t g_blobKind = 0;

// A blob to the server in pieces of at most kMaxData bytes (proto/src/blob.rs, split).
void sendBlob(uint8_t kind, const std::vector<uint8_t>& body) {
    size_t off = 0;
    do {
        size_t n = std::min(kMaxData, body.size() - off);
        Item it;
        it.kind = ITEM_BLOB;
        it.blobKind = kind;
        it.more = off + n < body.size() ? 1 : 0;
        it.data.assign(body.begin() + off, body.begin() + off + n);
        g_relSend.push(it);
        off += n;
    } while (off < body.size());
}
namespace ui { void onChat(const std::vector<uint8_t>& body); }


// ---- vehicles the server hands over, and seats it checks (proto/src/blob.rs KIND_OWNER, KIND_SEAT) ------------
// With a server that answers HELLO_VEHICLES, the server decides whose game drives each vehicle: whoever sits at the
// wheel, else the nearest player. When it hands one to us, the copy we drew from the network becomes ours to simulate
// and report (its MOVEs carry the epoch); when it hands one of ours to someone else, our car becomes a copy moved by
// the network. Before getting into a vehicle of the network we ask for the seat; a refusal stops us getting in.
bool g_srvVehicles = false;  // the server answered HELLO_VEHICLES
struct VehInfo {
    uint16_t owner = 0, epoch = 0;   // owner 0: the server keeps it, still
    std::map<int8_t, uint16_t> seats;  // seat -> player
};
std::map<uint16_t, VehInfo> g_vehInfo;
struct SeatAsk {
    uint16_t net = 0;
    int8_t seat = 0;
    uint64_t at = 0;
    bool refused = false;      // to act on in the next frame (we need our ped)
    uint64_t refusedAt = 0;
    bool jack = false;         // asked to take it from the player in it (jack_sync)
} g_seatAsk;
// jack_sync: we pull another player's copy out of a seat. Until `until` its VEHICLE node may still name that seat
// (its game is getting it out): its copy is not put back in.
struct JackHold { uint16_t net = 0; int8_t seat = 0; uint16_t victim = 0; uint64_t until = 0; } g_jackHold;
// The jack guard's old way (a free seat) for this vehicle and seat until then: the server refused our jack.
struct JackRefused { Vehicle veh; int seat = -3; uint64_t until = 0; } g_jackRefused;
// Another player took our seat (KIND_SEAT, SEAT_JACKED): our ped gets out in the next frame.
struct Jacked { uint16_t net = 0; int8_t seat = 0; uint16_t by = 0; bool due = false; } g_jacked;
// The last time our own code stopped us getting into a car (seatStep on a refusal, the jack guard): for the line
// "seat: enter cancelled ..." to say who did it.
const char* g_enterStopBy = nullptr;
uint64_t g_enterStopAt = 0;
void noteEnterStop(const char* by) {
    g_enterStopBy = by;
    g_enterStopAt = nowMs();
}
// A car's doors, read and opened, guarded (these natives are untried in this build).
bool guardedLockStatus(Vehicle v, int& out) {
    __try {
        out = vh::invoke<int>(0xB0DB962C379802EBull, v);  // GET_VEHICLE_DOOR_LOCK_STATUS
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
// Beta 4b: getting into a car (our own /car one too, alone in the world) was cancelled 3 times in 4 and the ped hopped
// back; the game's own way when a car's doors are locked. Every car we make or copy is opened for everyone.
bool guardedUnlock(Vehicle v) {
    __try {
        vh::invoke<void>(0xF8A2AA2669087595ull, v, 1);       // SET_VEHICLE_DOORS_LOCKED, 1: unlocked
        vh::invoke<void>(0x56B70723DC7E6882ull, v, FALSE);   // SET_VEHICLE_DOORS_LOCKED_FOR_ALL_PLAYERS
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
void openDoors(Vehicle v, const char* what) {
    int before = -1;
    bool read = guardedLockStatus(v, before);
    if (!guardedUnlock(v)) {
        logf("%s: opening its doors failed (guarded)", what);
        return;
    }
    int after = -1;
    guardedLockStatus(v, after);
    logf("%s: doors lock status %d%s -> %d (1: unlocked)", what, before, read ? "" : " (not read)", after);
}
uint16_t g_nextLocal = 1;
// Our vehicles of the session before (we joined again: a new id). The server may still hold each under its old
// entity (kept, or handed to someone near). We ask for it back before claiming our car anew, or everyone would see
// two: old entity -> our local number, and when we started waiting (after RECLAIM_MS a CLAIM, as before).
uint32_t renderTime(const Remote& rm, uint64_t now);
bool poseAt(const Remote& rm, uint32_t t, Pose& out);

struct Reclaim {
    uint16_t local = 0;
    uint64_t since = 0;
};
std::map<uint16_t, Reclaim> g_reclaim;
constexpr uint64_t RECLAIM_MS = 4000;

void claimAnew(uint16_t local) {
    Item c;
    c.kind = ITEM_CLAIM;
    c.local = local;
    c.entityKind = ENTITY_VEHICLE;
    g_relSend.push(c);
}

void askWheel(uint16_t net) {
    std::vector<uint8_t> body{static_cast<uint8_t>(net & 0xFF), static_cast<uint8_t>(net >> 8), static_cast<uint8_t>(-1), 1};
    sendBlob(12, body);  // KIND_SEAT_REQUEST: the wheel, taking the car
}

// Entities that never came back (an older server, or it was removed): claimed anew.
void reclaimStep(uint64_t now) {
    for (auto it = g_reclaim.begin(); it != g_reclaim.end();) {
        if (now - it->second.since < RECLAIM_MS) {
            ++it;
            continue;
        }
        if (g_myVehicles.count(it->second.local)) {
            logf("our vehicle %u: entity %u did not come back in %llu ms: claimed anew", it->second.local, it->first,
                 (unsigned long long)RECLAIM_MS);
            claimAnew(it->second.local);
        }
        it = g_reclaim.erase(it);
    }
}

const char* ownerReason(uint8_t r) {
    switch (r) {
    case 1: return "its new driver";
    case 2: return "its driver got out: the nearest";
    case 3: return "its owner left";
    case 4: return "the last one sent no pose of it";
    case 5: return "its owner went far: the nearest";
    default: return "as it is";
    }
}

std::string vehInfoText(uint16_t net) {
    auto f = g_vehInfo.find(net);
    if (f == g_vehInfo.end()) return g_srvVehicles ? "owner ?" : "owner fixed (older server)";
    std::string t = "owner " + (f->second.owner ? "#" + std::to_string(f->second.owner) : std::string("server")) +
                    " epoch " + std::to_string(f->second.epoch);
    for (auto& [seat, p] : f->second.seats) t += " | seat " + std::to_string(seat) + ": #" + std::to_string(p);
    return t;
}

void setState(uint16_t id, Remote& rm, const std::string& st, uint64_t now);
Vehicle vehicleFor(uint16_t net);

// The server says who drives vehicle `net` now.
void onOwner(uint16_t net, uint16_t owner, uint16_t epoch, uint8_t reason, uint64_t now) {
    VehInfo& vi = g_vehInfo[net];
    bool changed = vi.owner != owner || vi.epoch != epoch;
    vi.owner = owner;
    vi.epoch = epoch;
    if (changed || reason)
        logf("owner: vehicle %u -> %s (epoch %u: %s)", net, owner ? ("#" + std::to_string(owner)).c_str() : "the server", epoch,
             ownerReason(reason));
    if (auto rc = g_reclaim.find(net); rc != g_reclaim.end()) {
        uint16_t local = rc->second.local;
        g_reclaim.erase(rc);
        auto mvit = g_myVehicles.find(local);
        if (mvit != g_myVehicles.end() && ENTITY::DOES_ENTITY_EXIST(mvit->second.veh)) {
            MyVehicle& mv = mvit->second;
            // The same car: its model, and where the server has it (near ours), when we know them.
            auto f = g_remotes.find(net);
            const char* notOurs = nullptr;
            if (f != g_remotes.end() && f->second.haveInfo && f->second.model && f->second.model != mv.model) notOurs = "another model";
            Pose p;
            if (!notOurs && f != g_remotes.end() && poseAt(f->second, renderTime(f->second, now), p)) {
                Vector3 c = ENTITY::GET_ENTITY_COORDS(mv.veh, FALSE);
                float dx = c.x - p.pos[0], dy = c.y - p.pos[1], dz = c.z - p.pos[2];
                if (dx * dx + dy * dy + dz * dz > 25.f * 25.f) notOurs = "more than 25 m from ours";
            }
            if (notOurs) {
                logf("our vehicle %u: entity %u is not it (%s): claimed anew", local, net, notOurs);
                claimAnew(local);
            } else {
                if (f != g_remotes.end()) {  // its copy, if one was made (spotTaken should have stopped it)
                    if (f->second.spawned && f->second.ped != mv.veh) deletePed(f->second);
                    g_remotes.erase(f);
                }
                mv.net = net;
                mv.modelSent = true;  // the server has its model
                mv.epoch = epoch;
                if (owner == static_cast<uint16_t>(g_myId)) {
                    logf("our vehicle %u is entity %u again (ours, epoch %u)", local, net, epoch);
                } else if (owner == 0) {
                    logf("our vehicle %u is entity %u again: the server keeps it, we ask for the wheel", local, net);
                    askWheel(net);
                    return;  // ours once the server says so (OWNER to us); until then our poses of it are dropped
                } else {
                    // Someone took it while we were away: it is theirs, we do not take it back. Our car becomes
                    // their copy (below) and we get out of it: one car for everyone, the one the server says.
                    logf("our vehicle %u was entity %u, which #%u drives now: it is theirs, we get out", local, net, owner);
                    Ped me = PLAYER::PLAYER_PED_ID();
                    if (PED::IS_PED_IN_VEHICLE(me, mv.veh, FALSE, FALSE, FALSE)) vh::invoke<void>(0xC090DDB8AFB2AB20ull, me, 0, 0);  // TASK_LEAVE_ANY_VEHICLE
                }
            }
        }
    }
    MyVehicle* mine = nullptr;
    uint16_t mineLocal = 0;
    for (auto& [l, mv] : g_myVehicles)
        if (mv.net == net) mine = &mv, mineLocal = l;
    if (owner == static_cast<uint16_t>(g_myId)) {
        if (mine) {  // ours already (we made it, or had it): the new epoch only
            mine->epoch = epoch;
            return;
        }
        auto f = g_remotes.find(net);
        if (f == g_remotes.end() || f->second.kind != ENTITY_VEHICLE || !f->second.spawned ||
            !ENTITY::DOES_ENTITY_EXIST(f->second.ped)) {
            logf("owner: vehicle %u is ours now but we have no copy of it: we send nothing and the server passes it on", net);
            return;
        }
        // Our copy is the vehicle now: simulated here, reported by us.
        Remote& rm = f->second;
        uint16_t local = g_nextLocal;
        g_nextLocal = static_cast<uint16_t>(g_nextLocal % 250 + 1);
        MyVehicle& mv = g_myVehicles[local];
        mv.veh = rm.ped;
        mv.net = net;
        mv.model = rm.spawnedModel ? rm.spawnedModel : rm.model;
        mv.modelSent = true;  // the server has its model from its maker
        mv.lastNear = now;
        mv.epoch = epoch;
        mv.handed = true;
        ENTITY::SET_ENTITY_INVINCIBLE(mv.veh, FALSE);
        ENTITY::SET_ENTITY_COLLISION(mv.veh, TRUE, TRUE, FALSE);
        g_remotes.erase(f);  // its copy stays: it is ours now
        logf("owner: vehicle %u: our copy is ours to drive now (our vehicle %u)", net, local);
        return;
    }
    if (mine) {
        // Ours goes to someone else: our car becomes a copy moved by the network (their poses come in snapshots).
        Remote& rm = g_remotes[net];
        rm.kind = ENTITY_VEHICLE;
        rm.owner = owner;
        rm.ped = mine->veh;
        rm.spawned = true;
        rm.model = rm.spawnedModel = mine->model;
        rm.haveInfo = true;
        rm.left = false;
        rm.firstSeen = rm.lastSeen = now;
        rm.carPlaced = true;  // it is where it is: steered from here, not put back at once
        rm.carPrevT = 0;
        rm.carBoat = -1;
        rm.carAirSince = 0;
        setState(net, rm, "made (was ours, now #" + std::to_string(owner) + "'s)", now);
        logf("owner: our vehicle %u (entity %u) is driven by %s now: we draw it from the network", mineLocal, net,
             owner ? ("#" + std::to_string(owner)).c_str() : "no one (the server keeps it still)");
        g_myVehicles.erase(mineLocal);
    }
}

// The server says who sits in a seat, or refuses one we asked for.
void onSeat(uint16_t net, int8_t seat, uint16_t player, uint8_t result, uint64_t now) {
    if (result == 4) {  // SEAT_JACKED: `player` took our seat
        g_jacked = Jacked{net, seat, player, true};
        logf("seat: player %u took our seat %d of vehicle %u (a jack): we get out", player, seat, net);
        auto it = g_remotes.find(player);
        std::string who = it != g_remotes.end() ? it->second.name : "#" + std::to_string(player);
        kit::chatLine("seat", (who + " took your seat").c_str(), kit::kSun);
        return;
    }
    if (result != 0) {
        const char* why = result == 1 ? "taken" : result == 2 ? "too far from it" : "no such vehicle";
        logf("seat: seat %d of vehicle %u refused: %s%s", seat, net, why,
             player ? (" (by #" + std::to_string(player) + ")").c_str() : "");
        if (net == g_seatAsk.net && seat == g_seatAsk.seat) {
            g_seatAsk.refused = true;
            g_seatAsk.refusedAt = now;
        }
        if (seat == -1)
            for (auto& [l, mv] : g_myVehicles)
                if (mv.net == net && g_vehInfo[net].owner != static_cast<uint16_t>(g_myId)) {
                    // Our car of the session before, which we asked back: refused (too far, or someone sits there).
                    logf("our vehicle %u: entity %u refused us: claimed anew", l, net);
                    mv.net = 0;
                    mv.modelSent = false;
                    claimAnew(l);
                }
        char b[96];
        snprintf(b, sizeof b, "that seat is %s", why);
        kit::chatLine("seat", b, kit::kSun);
        return;
    }
    VehInfo& vi = g_vehInfo[net];
    if (player) vi.seats[seat] = player;
    else vi.seats.erase(seat);
    logf("seat: vehicle %u seat %d: %s", net, seat, player ? ("#" + std::to_string(player)).c_str() : "free");
}

uint16_t rd16(const std::vector<uint8_t>& b, size_t at) { return static_cast<uint16_t>(b[at] | b[at + 1] << 8); }

// KIND_HELLO_VEHICLES (10), KIND_OWNER (11), KIND_SEAT (13); false: not one of these.
bool vehicleBlob(uint8_t kind, const std::vector<uint8_t>& b, uint64_t now) {
    if (kind == 10) {
        if (!g_srvVehicles) logf("owner: the server hands vehicles over and checks seats");
        g_srvVehicles = true;
        return true;
    }
    if (kind == 11) {
        if (b.size() >= 7) onOwner(rd16(b, 0), rd16(b, 2), rd16(b, 4), b[6], now);
        return true;
    }
    if (kind == 13) {
        if (b.size() >= 6) onSeat(rd16(b, 0), static_cast<int8_t>(b[2]), rd16(b, 3), b[5], now);
        return true;
    }
    if (kind == 30) {  // KIND_POPULATION
        popshare::Told t;
        if (popshare::parse(b, t)) {
            if (t.role != g_pop.role)
                logf("population: the server says %s (up to %d people and %d cars within %.0f m)",
                     t.role == popshare::HOST ? "we host this area's people and traffic"
                     : t.role == popshare::GUEST ? "another player hosts this area's people and traffic" : "a world with players only",
                     t.maxPeds, t.maxCars, t.radius);
            g_pop = t;
        }
        return true;
    }
    return false;
}

bool guardedEntering(Ped me, Vehicle& v, int& seat) {
    __try {
        v = vh::invoke<Entity>(0x27C85A0306D96E51ull, me, FALSE);  // GET_VEHICLE_PED_IS_ENTERING
        seat = vh::invoke<int>(0x29BE432D90B37A53ull, me);        // GET_SEAT_PED_IS_TRYING_TO_ENTER
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// Getting in and out, watched for the log (beta 4b: "it gets cancelled, why?"). Getting in: from the frame
// GET_VEHICLE_PED_IS_ENTERING names a car until we sit in it ("seat: got in ...") or it names none while we are still
// on foot ("seat: enter cancelled ..."), with what the server said, whether our code stopped it and what the game
// shows (lock status, trying a locked car, ragdoll, jumping, climbing). Getting out: a door of ours opening while we
// sit, then out ("seat: got out ...") or still in 4 s later ("seat: leave cancelled? ...").
bool guardedPedFlags(Ped me, bool& locked, bool& ragdoll, bool& jumping, bool& climbing) {
    __try {
        locked = vh::invoke<BOOL>(0x201A0973BB2D72A2ull, me) != 0;    // IS_PED_TRYING_TO_ENTER_A_LOCKED_VEHICLE
        ragdoll = vh::invoke<BOOL>(0xA7E3A4AAB81B1688ull, me) != 0;   // IS_PED_RAGDOLL
        jumping = vh::invoke<BOOL>(0xFF5F4068312543A6ull, me) != 0;   // IS_PED_JUMPING
        climbing = vh::invoke<BOOL>(0xB74019DCAC1734B0ull, me) != 0;  // IS_PED_CLIMBING
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool guardedDoorOpen(Vehicle v, int door, bool& open) {
    __try {
        open = vh::invoke<BOOL>(0xC3856EF8851E6EEBull, v, door) != 0;  // IS_VEHICLE_DOOR_FULLY_OPEN
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
namespace freeroam {
std::string intruderText(uint64_t now);
void setKillMs(int ms);
}
uint16_t netOfLocal(Vehicle v) {
    for (auto& [n, rm] : g_remotes)
        if (rm.kind == ENTITY_VEHICLE && rm.spawned && rm.ped == v && n < 0xFF00) return n;
    for (auto& [l, mv] : g_myVehicles)
        if (mv.veh == v) return mv.net;
    return 0;
}
void enterWatch(Ped me, uint64_t now, Vehicle v, int seat, bool inCar) {
    static struct {
        bool on = false;
        Vehicle veh;
        uint16_t net = 0;
        int seat = -3, lock = -1;
        uint64_t since = 0;
        bool locked = false, ragdoll = false, jumping = false, climbing = false;
        bool enterKey = false, moveKey = false;  // F or E, W A S D: seen down while getting in
        uint64_t enterKeyUp = 0;                 // when F and E were both up again
    } w;
    static struct {
        bool on = false;
        Vehicle veh;
        uint64_t since = 0;
    } out;
    static bool flagsBroken = false;
    if (v.valid() && !inCar) {
        if (!w.on || w.veh != v) {
            w = {};
            w.on = true;
            w.veh = v;
            w.net = netOfLocal(v);
            w.seat = seat;
            w.since = now;
            guardedLockStatus(v, w.lock);
            logf("seat: getting into vehicle %u seat %d (doors lock status %d)", w.net, seat, w.lock);
        }
        bool l = false, r = false, j = false, c = false;
        if (!flagsBroken && !guardedPedFlags(me, l, r, j, c)) {
            flagsBroken = true;
            logf("seat: reading the ped's flags failed (guarded); the enter lines go without them");
        }
        // The keys (larp's controls.ini: enter_vehicle = F, E; W A S D move), as Windows has them.
        bool ek = (GetAsyncKeyState('F') & 0x8000) || (GetAsyncKeyState('E') & 0x8000);
        if (ek) w.enterKey = true, w.enterKeyUp = 0;
        else if (w.enterKey && !w.enterKeyUp) w.enterKeyUp = now;
        for (int k : {'W', 'A', 'S', 'D'})
            if (GetAsyncKeyState(k) & 0x8000) w.moveKey = true;
        w.locked |= l;
        w.ragdoll |= r;
        w.jumping |= j;
        w.climbing |= c;
    } else if (w.on) {
        uint64_t took = now - w.since;
        if (inCar) {
            logf("seat: got in vehicle %u seat %d after %llu ms", w.net, w.seat, (unsigned long long)took);
        } else {
            std::string server = "not asked (not a network car, or asked before)";
            if (w.net && g_seatAsk.net == w.net && g_seatAsk.at + 1000 >= w.since)
                server = g_seatAsk.refusedAt >= w.since ? "refused" : "asked; now " + vehInfoText(w.net);
            else if (w.net)
                server = "not asked this time; " + vehInfoText(w.net);
            std::string ours = g_enterStopBy && g_enterStopAt >= w.since ? g_enterStopBy : "nothing";
            int lock = -1;
            if (ENTITY::DOES_ENTITY_EXIST(w.veh)) guardedLockStatus(w.veh, lock);
            char keys[96];
            if (!w.enterKey) snprintf(keys, sizeof keys, "F/E not seen down, W A S D %d", w.moveKey);
            else if (w.enterKeyUp) snprintf(keys, sizeof keys, "F/E up after %llu ms, W A S D %d", (unsigned long long)(w.enterKeyUp - w.since), w.moveKey);
            else snprintf(keys, sizeof keys, "F/E still down, W A S D %d", w.moveKey);
            logf("seat: enter cancelled after %llu ms: vehicle %u seat %d | server: %s | our code: %s | game: doors lock "
                 "status %d (then %d), trying a locked car %d, ragdoll %d, jumping %d, climbing %d | keys: %s | story script: %s",
                 (unsigned long long)took, w.net, w.seat, server.c_str(), ours.c_str(), w.lock, lock, w.locked, w.ragdoll,
                 w.jumping, w.climbing, keys, freeroam::intruderText(now).c_str());
        }
        w.on = false;
    }
    // Getting out: a front or back door of ours fully open while we sit.
    if (inCar) {
        Vehicle cur = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
        bool open = false;
        for (int d = 0; d < 4 && cur.valid(); ++d) {
            bool o = false;
            if (guardedDoorOpen(cur, d, o) && o) open = true;
        }
        if (open && !out.on) {
            out.on = true;
            out.veh = cur;
            out.since = now;
            logf("seat: a door of vehicle %u is open while we sit (getting out?)", netOfLocal(cur));
        } else if (out.on && now - out.since > 4000) {
            logf("seat: leave cancelled? still in vehicle %u 4 s after its door opened | our code: %s", netOfLocal(out.veh),
                 g_enterStopBy && g_enterStopAt >= out.since ? g_enterStopBy : "nothing");
            out.on = false;
        }
    } else if (out.on) {
        logf("seat: got out of vehicle %u %llu ms after its door opened", netOfLocal(out.veh), (unsigned long long)(now - out.since));
        out.on = false;
    }
}

// Every frame: getting into a network vehicle (someone's copy, or one of ours with an id), ask for the seat; a
// refusal stops us getting in (or gets us out, if we sat down before the answer came).
void seatStep(Ped me, uint64_t now) {
    if (!g_srvVehicles || g_myId < 0 || !me.valid()) return;
    static bool broken = false;
    if (broken) return;
    // Just out of a car, GET_VEHICLE_PED_IS_ENTERING still gives it for a moment: asking then took the seat back (beta
    // 4: the driver got out, asked again 0.2 s later, was given the wheel and the others saw them get in and out again).
    static uint64_t lastInCar = 0, lastNote = 0;
    bool inCar = PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE);
    if (inCar) lastInCar = now;
    Vehicle v;
    int seat = -3;
    if (!guardedEntering(me, v, seat)) {
        logf("seat: GET_VEHICLE_PED_IS_ENTERING failed; seats are not asked for");
        broken = true;
        return;
    }
    enterWatch(me, now, v, seat, inCar);
    if (g_jacked.due) {
        g_jacked.due = false;
        Vehicle mine = vehicleFor(g_jacked.net);
        if (mine.valid() && PED::IS_PED_IN_VEHICLE(me, mine, FALSE, FALSE, FALSE)) {
            TASK::TASK_LEAVE_VEHICLE(me, mine, g_cfg.jackedLeave, Entity{}, 0, 0);
            noteEnterStop("seatStep: another player took our seat");
            logf("seat: getting out of vehicle %u (seat %d taken by #%u), flags %d", g_jacked.net, g_jacked.seat, g_jacked.by,
                 g_cfg.jackedLeave);
        } else {
            logf("seat: vehicle %u: seat %d taken by #%u, and we are not in it here", g_jacked.net, g_jacked.seat, g_jacked.by);
        }
    }
    if (g_seatAsk.refused && g_seatAsk.jack) {
        // Our jack was refused (jacking off, or an older server): the jack guard sends us to a free seat instead.
        g_seatAsk.refused = false;
        g_jackRefused = JackRefused{vehicleFor(g_seatAsk.net), g_seatAsk.seat, now + 5000};
        g_jackHold = JackHold{};
        logf("seat: our jack of seat %d of vehicle %u was refused: the jack guard's way (a free seat)", g_seatAsk.seat, g_seatAsk.net);
        return;
    }
    if (g_seatAsk.refused) {
        g_seatAsk.refused = false;
        Vehicle asked = vehicleFor(g_seatAsk.net);
        if (asked.valid() && PED::IS_PED_IN_VEHICLE(me, asked, FALSE, FALSE, FALSE)) {
            TASK::TASK_LEAVE_VEHICLE(me, asked, 0, Entity{}, 0, 0);
            noteEnterStop("seatStep: the server refused the seat, we get out");
            logf("seat: refused after we sat down: getting out of vehicle %u", g_seatAsk.net);
        } else {
            TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
            noteEnterStop("seatStep: the server refused the seat");
            logf("seat: refused: we stop getting into vehicle %u", g_seatAsk.net);
        }
        return;
    }
    if (!v.valid() || seat < -1 || seat > 14) return;
    uint16_t net = 0;
    for (auto& [n, rm] : g_remotes)
        if (rm.kind == ENTITY_VEHICLE && rm.spawned && rm.ped == v && n < 0xFF00) net = n;
    if (!net)
        for (auto& [l, mv] : g_myVehicles)
            if (mv.veh == v) net = mv.net;
    if (!net) return;  // not a network vehicle: it becomes ours when we are in it (a CLAIM)
    if (!inCar && lastInCar && now - lastInCar < 1500) {
        if (now - lastNote > 2000) {
            logf("seat: not asking for seat %d of vehicle %u: we just got out (%llu ms ago)", seat, net,
                 (unsigned long long)(now - lastInCar));
            lastNote = now;
        }
        return;
    }
    // Refused a moment ago: getting in again is stopped again, without asking again for 3 s.
    if (net == g_seatAsk.net && seat == g_seatAsk.seat && g_seatAsk.refusedAt && now - g_seatAsk.refusedAt < 3000) {
        TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
        noteEnterStop("seatStep: refused a moment ago, not tried again for 3 s");
        return;
    }
    if (net == g_seatAsk.net && seat == g_seatAsk.seat && now - g_seatAsk.at < 5000) return;
    g_seatAsk = SeatAsk{net, static_cast<int8_t>(seat), now, false, 0};
    std::vector<uint8_t> body{static_cast<uint8_t>(net & 0xFF), static_cast<uint8_t>(net >> 8),
                              static_cast<uint8_t>(static_cast<int8_t>(seat)), 1};
    sendBlob(12, body);  // KIND_SEAT_REQUEST
    logf("seat: asking for seat %d of vehicle %u (%s)", seat, net, vehInfoText(net).c_str());
}

void onItem(const Item& it, uint64_t now) {
    switch (it.kind) {
    case ITEM_ENTITY: {
        vsync::forget(it.net);
        g_controlsVersion.erase(it.net);  // its nodes follow
        if (it.owner == g_myId && it.local) {
            if (npcEntity(it.local, it.net)) break;
            auto mv = g_myVehicles.find(it.local);
            if (mv != g_myVehicles.end()) {
                mv->second.net = it.net;
                // Its maker drives it until the server says otherwise (it sends OWNER only on a hand-over): without
                // this, a SEAT line first would leave it at "owner server" in ents and the log.
                auto& vi = g_vehInfo[it.net];
                if (!vi.owner && !vi.epoch) vi.owner = static_cast<uint16_t>(g_myId);
                logf("our vehicle %u is entity %u", it.local, it.net);
            }
            break;
        }
        if (it.net == g_myId) break;
        Remote& rm = g_remotes[it.net];
        if (rm.left || rm.stale) {
            // Back in range in the frame it left (GONE then ENTITY), or after no news: its old poses are from before
            // (300 m away, or seconds ago); drawn between them and the new ones it would glide across the map.
            rm.samples.clear();
            rm.events.clear();
            rm.stale = false;
        }
        rm.owner = it.owner;
        rm.kind = it.entityKind;
        rm.left = false;
        if (!rm.firstSeen) rm.firstSeen = now;
        rm.lastSeen = now;
        logf("entity %u: kind %u, owner %u", it.net, it.entityKind, it.owner);
        break;
    }
    case ITEM_GONE: {
        auto f = g_remotes.find(it.net);
        if (f != g_remotes.end() && !f->second.left) {
            f->second.left = true;
            logf("entity %u (%s) gone", it.net, f->second.name.c_str());
        }
        break;
    }
    case ITEM_NODE: {
        if (it.node == vehstate::NODE_VEHSTATE) {
            vsync::onNode(it.net, it.version, it.data);
            break;
        }
        if (outfit::isNode(it.node)) {
            osync::onNode(it.net, it.node, it.data);
            break;
        }
        if (it.node == anim::NODE_CONTROLS) g_controlsVersion[it.net] = it.version;
        auto f = g_remotes.find(it.net);
        if (f == g_remotes.end()) break;
        Remote& rm = f->second;
        if (applyNode(rm, it.node, it.data)) {
        } else if (it.node == NODE_IDENTITY) {
            rm.name.assign(it.data.begin(), it.data.end());
        } else if (it.node == NODE_APPEARANCE && it.data.size() >= 8) {
            uint64_t model;
            std::memcpy(&model, it.data.data(), 8);
            logf("entity %u (%s): model 0x%016llX", it.net, rm.name.c_str(), (unsigned long long)model);
            // A new model on a ped already made: make it again.
            if (rm.spawned && model != rm.spawnedModel && !(badModel(model) && rm.spawnedModel == g_cfg.model)) {
                deletePed(rm);
                rm.nextSpawnTry = now;
            }
            rm.model = model;
            rm.haveInfo = true;
        }
        break;
    }
    case ITEM_BLOB: {
        // Pieces of a blob arrive in order: append until one says there are no more.
        if (g_blobKind != it.blobKind) {
            g_blob.clear();
            g_blobKind = it.blobKind;
        }
        g_blob.insert(g_blob.end(), it.data.begin(), it.data.end());
        if (!it.more) {
            std::vector<uint8_t> body;
            body.swap(g_blob);
            g_blobKind = 0;
            if (it.blobKind == 8) ui::onChat(body);  // KIND_CHAT
            else if (vehicleBlob(it.blobKind, body, now)) {
            }
            else if (csync::onBlob(it.blobKind, body, now)) {
            }
            else if (drops::onBlob(it.blobKind, body, now)) {
            }
            else if (logsend::onBlob(it.blobKind, now)) {
            }
            else if (g_cfg.scripts) scripts::onBlob(it.blobKind, body);  // scripts=0: none of their blobs
        }
        break;
    }
    case ITEM_EVENT: {
        auto f = g_remotes.find(it.net);
        if (f == g_remotes.end()) break;
        f->second.events.push_back({it.t, it.event, it.data});
        if (it.event == EVENT_SHOOT) {
            ++f->second.sync.got;
            ++f->second.sync.gotNew;
        }
        while (f->second.events.size() > 32) {
            // More than its copy plays (no copy here, or it is not driven): the oldest goes, counted if it is a shot.
            if (f->second.events.front().kind == EVENT_SHOOT) {
                SyncCounts& sc = f->second.sync;
                ++sc.skipped;
                ++sc.skippedNew;
                ++sc.skipWhy[SKIP_NO_COPY];
            }
            f->second.events.pop_front();
        }
        break;
    }
    default:
        break;
    }
}

namespace freeroam { void onInfo(const uint8_t* b, size_t n); }

// ---- voice chat ---------------------------------------------------------------------------------
voice::Core g_voice;
bool g_voiceOn = false;
uint64_t g_voiceStateAt = 0;
int32_t g_voiceChannelSent = 0;
std::vector<int32_t> g_voiceListensSent;

void voiceStart() {
    if (!g_cfg.voice || g_voiceOn) return;
    g_voice.send = [](const std::vector<uint8_t>& d) {
        if (g_sock == INVALID_SOCKET || g_myId < 0) return;
        sendto(g_sock, reinterpret_cast<const char*>(d.data()), static_cast<int>(d.size()), 0,
               reinterpret_cast<const sockaddr*>(&g_server), g_serverLen);
    };
    g_voice.openMic = g_cfg.voiceOpen;
    g_voice.vadLevel = g_cfg.vadLevel;
    g_voice.volume = g_cfg.voiceVolume;
    g_voice.micGain = g_cfg.micGain;
    g_voice.fakeMic = g_cfg.voiceTestTone;
    g_voice.setDevices(g_cfg.voiceIn, g_cfg.voiceOut);
    voice::talkingFn = [](int id) {
        uint64_t now = nowMs();
        if (id == g_myId) return g_voice.selfTalking(now);
        return id >= 0 && g_voice.talking(static_cast<uint16_t>(id), now);
    };
    g_voiceOn = voice::startDevices(g_voice, [](const char* line) { logf("%s", line); });
    logf("voice: %s, push to talk on key 0x%02X, heard at %.0f m", g_cfg.voiceOpen ? "open microphone" : "push to talk",
         g_cfg.voiceKey, g_cfg.voiceRange);
}

float camYawRad();

// Once a frame: talk or not, who our voice is for, what we listen to, and where each speaker is.
void voiceFrame(Ped me, uint64_t now, bool focused) {
    if (!g_voiceOn) return;
    voice::Scripted& sc = voice::scripted();
    bool keyDown = focused && g_cfg.voice && (GetAsyncKeyState(g_cfg.voiceKey) & 0x8000);
    if (keyDown || (g_cfg.voice && now < sc.pttUntil)) g_voice.transmitFor(now, keyDown ? 120 : 60);
    if (g_cfg.voiceTestTone && g_cfg.voice && now % 5000 < 3000) g_voice.transmitFor(now, 60);  // tests: talk 3 s of 5
    // The settings menu changes these while playing; voice=0 there mutes both ways.
    g_voice.muted = (sc.active && sc.muted) || !g_cfg.voice;
    g_voice.openMic = g_cfg.voiceOpen;
    g_voice.volume = g_cfg.voice ? g_cfg.voiceVolume : 0.f;
    g_voice.micGain = g_cfg.micGain;

    voice::Route r;
    if (sc.active && sc.hasTarget) {
        r.flags = 0;  // the script says who: channels (pma-voice puts nearby players in) and players
        r.range = sc.proximity;
        r.channels = sc.targetChannels;
        r.players = sc.targetPlayers;
    } else {
        r.flags = voice::kProximity;
        r.range = sc.active && sc.proximity > 0 ? sc.proximity : g_cfg.voiceRange;
    }
    g_voice.setRoute(r);

    // Our channel and what we listen to: when it changes, and every second (the line may drop it).
    if (g_myId >= 0 && (sc.channel != g_voiceChannelSent || sc.listens != g_voiceListensSent || now - g_voiceStateAt > 1000)) {
        Writer w(voice::kVoiceState);
        w.put<int32_t>(sc.channel);
        size_t n = std::min(sc.listens.size(), voice::kMaxTargets);
        w.put<uint8_t>(static_cast<uint8_t>(n));
        for (size_t i = 0; i < n; ++i) w.put<int32_t>(sc.listens[i]);
        sendMsg(w);
        g_voiceChannelSent = sc.channel;
        g_voiceListensSent = sc.listens;
        g_voiceStateAt = now;
    }

    static uint64_t lastLog = 0;
    if (now - lastLog >= 10000) {
        lastLog = now;
        std::string who;
        for (auto& [id, range] : g_voice.speakers()) who += " " + std::to_string(id) + (g_voice.talking(id, now) ? "(talking)" : "");
        logf("voice: mic %.4f, sent %u, played %u, made up %u, %s, speakers:%s", g_voice.micLevel.load(), g_voice.framesSent.load(),
             g_voice.framesPlayed.load(), g_voice.framesLost.load(), sc.active && sc.hasTarget ? "script route" : "proximity",
             who.empty() ? " none" : who.c_str());
    }

    // Speakers: a script's volume (a radio or a call) plays flat; else by distance and side.
    Vector3 mine = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    float yaw = camYawRad();
    float right[2] = {std::cos(yaw), std::sin(yaw)};
    for (auto& [id, range] : g_voice.speakers()) {
        voice::Placement p;
        p.radio = sc.radio.count(id) > 0;
        auto ov = sc.overrides.find(id);
        if (ov != sc.overrides.end()) {
            p.gain = ov->second;
        } else {
            auto f = g_remotes.find(id);
            if (f != g_remotes.end() && f->second.spawned) {
                Vector3 at = ENTITY::GET_ENTITY_COORDS(f->second.ped, FALSE);
                float d[3] = {at.x - mine.x, at.y - mine.y, at.z - mine.z};
                float dist = std::sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
                float rr = range > 1.f ? range : 1.f;
                p.gain = std::max(0.25f, std::min(1.f, 1.f - 0.6f * dist / rr));
                float h = std::sqrt(d[0] * d[0] + d[1] * d[1]);
                if (h > 0.5f) p.pan = 0.8f * (d[0] * right[0] + d[1] * right[1]) / h;
            }
        }
        g_voice.place(id, p);
    }
}

void onDatagram(const uint8_t* b, size_t n, uint64_t now) {
    if (n < 3 || b[0] != 'V' || b[1] != 'M') return;
    g_lastHeard = now;
    if (b[2] == 13 /* INFO_REPLY */) return freeroam::onInfo(b, n);
    if (b[2] == voice::kVoiceFrom) {
        Reader v{b + 3, n - 3};
        uint16_t from = v.get<uint16_t>(), seq = v.get<uint16_t>();
        float range = v.get<float>();
        std::vector<uint8_t> data = v.bytes();
        if (v.ok) g_voice.onFrom(from, seq, range, data.data(), data.size(), now);
        return;
    }
    if (b[2] == voice::kVoiceAck) {
        Reader v{b + 3, n - 3};
        uint16_t seq = v.get<uint16_t>(), heardBy = v.get<uint16_t>();
        uint8_t flags = v.get<uint8_t>();
        if (v.ok) g_voice.onAck(seq, heardBy, flags, now);
        return;
    }
    Reader r{b + 3, n - 3};
    switch (b[2]) {
    case WELCOME: {
        uint16_t id = r.get<uint16_t>();
        r.get<uint16_t>();  // tick rate
        uint64_t serverMs = r.get<uint64_t>();
        if (!r.ok) break;
        if (r.n >= 8) {  // the session number of the HELLO it answers (an older server sends none)
            uint64_t session = r.get<uint64_t>();
            if (session != g_session) {
                logf("welcome: for an earlier start of ours (id %u): not taken", id);
                break;
            }
        }
        g_token = r.n >= 8 ? r.get<uint64_t>() : 0;  // then the session's REBIND token (an older server sends none)
        g_lastFromServer = now;
        g_everJoined = true;
        g_connecting.clear();
        if (g_lost.dropped) {  // back after we left (conn_lost_retry=1)
            logf("net: joined again after %d tr%s", g_retry.tries + 1, g_retry.tries ? "ies" : "y");
            g_lost = netlost::Watch{};
            g_retry.stop();
        }
        if (g_myId != id) {
            g_myId = id;
            // A new session: the server sends the resources again once we say we run scripts.
            scripts::reset();
            g_blob.clear();
            g_blobKind = 0;
            if (g_cfg.scripts) {
                sendBlob(14, {});                 // KIND_HELLO_LATENT: before the scripts, so none is sent whole
                sendBlob(27, scripts::helloCache());  // KIND_HELLO_CACHE: the files we keep, so they are not sent again
                sendBlob(1, {});                  // KIND_HELLO_SCRIPTS
            }
            sendBlob(9, {});                     // KIND_HELLO_CHAT: send us chat lines
            g_srvVehicles = false;               // until this server answers:
            g_vehInfo.clear();
            sendBlob(10, {});                    // KIND_HELLO_VEHICLES: we take vehicles handed over
            csync::hello();                      // KIND_HELLO_COMBAT: we report hits and take hurts
            drops::hello();                      // KIND_HELLO_DROPS: weapons on the ground
            logsend::hello();                    // KIND_HELLO_LOGS: we can send our log
            if (!g_clock.have) {
                g_clock.offset = static_cast<int64_t>(serverMs) - static_cast<int64_t>(now);
                g_clock.have = true;
            }
            g_sentModel = 0;  // tell this server our model
            g_sentVeh = -1;
            g_sentWeapon = ~0ull;
            g_sentHealth = INT32_MIN;
            osync::reset();  // our clothes to this server, and copies anew
            g_reclaim.clear();
            for (auto& [local, mv] : g_myVehicles) {  // and our vehicles: back under their old entity, else anew
                uint16_t was = mv.net;
                mv.net = 0;
                mv.modelSent = false;
                if (was && was < 0xFF00) {
                    g_reclaim[was] = Reclaim{local, now};
                    logf("our vehicle %u was entity %u: asking for it back before claiming it anew", local, was);
                    continue;
                }
                claimAnew(local);
            }
            logf("welcome: we are player %u", id);
        }
        break;
    }
    case CHALLENGE: {  // our next HELLO carries the proof for this salt, at once
        if (g_myId >= 0 || !g_refused.empty()) break;
        uint8_t salt[16];
        for (auto& x : salt) x = r.get<uint8_t>();
        if (!r.ok) break;
        const bool needs = r.n && (r.get<uint8_t>() & CH_PASSWORD);
        if (needs && g_cfg.password.empty()) {
            g_refused = "this server needs a password";
            logf("refused: %s (set password= in vimp.ini)", g_refused.c_str());
            break;
        }
        if (!g_haveSalt || std::memcmp(salt, g_salt, sizeof salt) != 0)
            logf("challenge: answering with the proof%s", needs ? " of the password" : "");
        std::memcpy(g_salt, salt, sizeof salt);
        g_haveSalt = true;
        g_saltNeedsPassword = needs;
        g_lastHello = 0;
        break;
    }
    case REFUSE: {
        std::string why = r.str();
        if (r.ok && r.n >= 2) {  // then the whole reason (an older server sends none)
            const size_t len = r.get<uint16_t>();
            if (len && len <= r.n && len <= 512) why.assign(reinterpret_cast<const char*>(r.p), len);
        }
        // An older server: it never challenges and asks for the password. Then in clear, once.
        if (g_myId < 0 && why == "this server needs a password" && !g_cfg.password.empty() && !g_haveSalt && !g_passwordPlain) {
            logf("password: an older server (no challenge): sending it in clear");
            g_passwordPlain = true;
            g_lastHello = 0;
            break;
        }
        if (r.ok && g_refused != why) logf("refused: %s", why.c_str());
        g_refused = why;
        g_connecting.clear();
        break;
    }
    case CONNECTING: {  // not let in yet (playerConnecting): the session of our HELLO, then a text
        const uint64_t session = r.get<uint64_t>();
        const size_t len = r.get<uint16_t>();
        if (!r.ok || session != g_session || g_myId >= 0 || !g_refused.empty() || len > r.n || len > 512) break;
        std::string text(reinterpret_cast<const char*>(r.p), len);
        if (g_connecting != text) logf("connecting: %s", text.c_str());
        g_connecting = std::move(text);
        break;
    }
    case PONG: {
        uint64_t t = r.get<uint64_t>(), serverMs = r.get<uint64_t>();
        if (r.ok) g_clock.onPong(t, serverMs, now);
        g_lastPong = now;
        break;
    }
    case SNAPSHOT: {
        g_lastFromServer = now;
        r.get<uint32_t>();  // server tick
        uint8_t count = r.get<uint8_t>();
        // The remotes whose newest pose this snapshot brought (a server may send several poses of one, oldest first).
        uint16_t newer[32];
        int newerN = 0;
        for (int i = 0; i < count && r.ok; ++i) {
            uint16_t net = r.get<uint16_t>();
            uint32_t t = r.get<uint32_t>();
            Pose p = r.pose();
            if (!r.ok || net == g_myId) continue;
            auto f = g_remotes.find(net);
            if (f == g_remotes.end() || f->second.left) continue;  // not told about it yet
            Remote& rm = f->second;
            if (rm.stale) {
                // News again after none for 5 s: the server still has it in our range (it sends no ENTITY again), so
                // it is made again from the record we kept. Before, it was forgotten and never shown again.
                logf("player %u (%s): news again after %llu s: shown again", net, rm.name.c_str(),
                     (unsigned long long)((now - rm.staleSince) / 1000));
                rm.stale = false;
                rm.samples.clear();
                rm.events.clear();
                rm.nextSpawnTry = now;
            }
            bool fresh = pushSample(rm, t, p, 64);
            rm.lastSeen = now;
            if (fresh && rm.samples.back().first == t && newerN < 32 &&
                std::find(newer, newer + newerN, net) == newer + newerN)
                newer[newerN++] = net;
        }
        // How late each sender's newest pose came (adaptive_delay): once per snapshot, the newest only (the ones
        // before it in the same snapshot waited at the server for its tick, which the next pose will not).
        if (g_clock.have && !jitter::ownStall(g_passGap, jitterParams())) {
            uint32_t sn = sharedNow(now);
            jitter::Params k = jitterParams();
            for (int i = 0; i < newerN; ++i) {
                auto f = g_remotes.find(newer[i]);
                if (f == g_remotes.end() || f->second.localClock || f->second.samples.empty()) continue;
                g_lateness[f->second.owner].add(tdiff(sn, f->second.samples.back().first), now, k.window);
            }
        }
        break;
    }
    case REL: {
        g_lastFromServer = now;
        uint32_t seq = r.get<uint32_t>();
        Item it = r.item();
        if (!r.ok) break;
        for (const Item& got : g_relRecv.onRel(seq, std::move(it))) onItem(got, now);
        break;
    }
    case ACK: {
        uint32_t upto = r.get<uint32_t>(), mask = r.get<uint32_t>();
        if (r.ok) g_relSend.onAck(upto, mask, now);
        break;
    }
    default:
        break;
    }
}

void receiveAll(uint64_t now) {
    uint8_t buf[1500];
    for (int i = 0; i < 256; ++i) {
        int n = recv(g_sock, reinterpret_cast<char*>(buf), sizeof buf, 0);
        if (n <= 0) break;
        ++g_net.got;
        g_net.gotBytes += static_cast<uint64_t>(n);
        onDatagram(buf, static_cast<size_t>(n), now);
    }
}

// ---- interpolation ------------------------------------------------------------------------------
// Angles are radians in this build (headings, and the rotations GET_ENTITY_ROTATION gives). This used to wrap in
// degrees: a slightly negative pitch (-0.02) came out as 359.98, which SET_ENTITY_ROTATION took as 359.98 rad =
// 1.84 rad (105 degrees): a remote car stood on its tail whenever its pitch was below zero (2026-12-10, 19:58).
float angleLerp(float a, float b, float t) {
    float d = std::remainder(b - a, 6.2831853f);  // the short way round, in (-pi, pi]
    return a + d * t;
}

// Where the remote is drawn now on its timeline: `delay_ms` behind the shared clock
// (the mirror: `mirror_delay_ms` behind our own clock).
// With adaptive_delay (the default) that is its own delay (jitter.h), never under delay_ms.
uint32_t renderTime(const Remote& rm, uint64_t now) {
    if (rm.localClock) return static_cast<uint32_t>(now - static_cast<uint64_t>(g_cfg.mirrorDelayMs));
    int d = g_cfg.adaptiveDelay && rm.delay.ms >= 0 ? static_cast<int>(std::lround(rm.delay.ms)) : g_cfg.delayMs;
    return sharedNow(now) - static_cast<uint32_t>(d);
}

// Once a frame, for every remote: its delay toward what its sender's poses need.
void delayStep(Remote& rm, uint64_t now) {
    if (rm.localClock || !g_cfg.adaptiveDelay) return;
    jitter::Params k = jitterParams();
    auto f = g_lateness.find(rm.owner);
    float target = static_cast<float>(f != g_lateness.end() ? f->second.target(k) : k.minMs);
    rm.delay.step(target, now, k);
}

// The pose at timeline time `t`: between the samples around it (on a Hermite curve with interp=hermite, interp.h), or
// the last one carried forward by its velocity (at most 250 ms). Same as proto/src/timeline.rs with interp=linear.
bool poseAt(const Remote& rm, uint32_t t, Pose& out) {
    if (rm.samples.empty()) return false;
    const auto& last = rm.samples.back();
    if (tdiff(t, last.first) >= 0) {
        int32_t ms = tdiff(t, last.first);
        float dt = static_cast<float>(ms > 250 ? 250 : ms) / 1000.0f;
        out = last.second;
        for (int k = 0; k < 3; ++k) out.pos[k] += last.second.vel[k] * dt;
        return true;
    }
    if (tdiff(t, rm.samples.front().first) <= 0) {
        out = rm.samples.front().second;
        return true;
    }
    for (size_t i = rm.samples.size() - 1; i > 0; --i) {
        const auto& a = rm.samples[i - 1];
        const auto& b = rm.samples[i];
        if (tdiff(t, a.first) >= 0) {
            int32_t span = tdiff(b.first, a.first);
            float f = static_cast<float>(tdiff(t, a.first)) / static_cast<float>(span > 0 ? span : 1);
            out = b.second;
            // interp=hermite: a curve through both poses with their velocities (interp.h); a span it does not trust,
            // and interp=linear, straight.
            if (!g_cfg.interpHermite || !interp::hermite(a.second.pos, a.second.vel, b.second.pos, b.second.vel,
                                                         static_cast<float>(span) / 1000.0f, f, out.pos, out.vel))
                for (int k = 0; k < 3; ++k) {
                    out.pos[k] = a.second.pos[k] + (b.second.pos[k] - a.second.pos[k]) * f;
                    out.vel[k] = a.second.vel[k] + (b.second.vel[k] - a.second.vel[k]) * f;
                }
            out.heading = angleLerp(a.second.heading, b.second.heading, f);
            out.rot[0] = angleLerp(a.second.rot[0], b.second.rot[0], f);
            out.rot[1] = angleLerp(a.second.rot[1], b.second.rot[1], f);
            out.flags = f < 0.5f ? a.second.flags : b.second.flags;
            return true;
        }
    }
    out = rm.samples.front().second;
    return true;
}

Vector3 vec(float x, float y, float z) {
    Vector3 v;
    v.x = x;
    v.y = y;
    v.z = z;
    return v;
}

// ---- our own state ------------------------------------------------------------------------------
// Pose flags (protocol v1 left them 0, so an old client simply ignores them):
// bits 0-1 gait (0 still, 1 walk, 2 run, 3 sprint), 2 jumping, 3 falling or ragdoll, 4 ducking,
// 5 in a vehicle, 6 swimming, 7 climbing.
enum : uint8_t {
    GAIT_MASK = 3, F_JUMP = 1 << 2, F_FALL = 1 << 3, F_DUCK = 1 << 4, F_VEHICLE = 1 << 5, F_SWIM = 1 << 6,
    F_CLIMB = 1 << 7,
};

// GET_ENTITY_MODEL: natives.h types it as a 32-bit Hash, but GTA VI's model keys are 64-bit.
uint64_t modelOf(Entity e) { return vh::invoke<uint64_t>(0x6DEF2C9A2589560Cull, e); }

uint8_t stateFlags(Ped me) {
    uint8_t f = 0;
    if (TASK::IS_PED_SPRINTING(me)) f |= 3;
    else if (TASK::IS_PED_RUNNING(me)) f |= 2;
    else if (TASK::IS_PED_WALKING(me)) f |= 1;
    if (PED::IS_PED_JUMPING(me)) f |= F_JUMP;
    if (PED::IS_PED_FALLING(me) || PED::IS_PED_RAGDOLL(me)) f |= F_FALL;
    if (PED::IS_PED_DUCKING(me)) f |= F_DUCK;
    if (PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) f |= F_VEHICLE;
    if (PED::IS_PED_SWIMMING(me)) f |= F_SWIM;
    if (PED::IS_PED_CLIMBING(me)) f |= F_CLIMB;
    return f;
}

std::string flagText(uint8_t f) {
    static const char* gait[] = {"still", "walk", "run", "sprint"};
    std::string s = gait[f & GAIT_MASK];
    if (f & F_JUMP) s += "+jump";
    if (f & F_FALL) s += "+cae";
    if (f & F_DUCK) s += "+agachado";
    if (f & F_VEHICLE) s += "+vehiculo";
    if (f & F_SWIM) s += "+nada";
    if (f & F_CLIMB) s += "+trepa";
    return s;
}

// ---- crouching: which native tells it in this build ------------------------------------------------------------
// IS_PED_DUCKING's name is only inferred in the native table, and in a session (23:08) it never said we crouched.
// Every change of it, of GET_PED_CROUCH_MOVEMENT (also inferred) and of our height above the ground goes to the log
// ("crouch: ..."), so one crouch in a game shows which one moves. duck_detect picks what sets the ducking flag:
// ducking (default, as before), crouch (also GET_PED_CROUCH_MOVEMENT not 0) or height (on foot, below duck_height).
bool guardedCrouchMove(Ped me, int& out) {
    __try {
        out = vh::invoke<int>(0x294D59B6750719B8ull, me, 0);  // GET_PED_CROUCH_MOVEMENT
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool guardedHeightAboveGround(Ped me, float& out) {
    __try {
        out = vh::invoke<float>(0x5F709C16F2C4A451ull, me, FALSE);  // GET_ENTITY_HEIGHT_ABOVE_GROUND
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
uint8_t duckWatch(Ped me, uint8_t f, uint64_t now) {
    static bool crouchBroken = false, heightBroken = false;
    static int lastDuck = -1, lastCrouch = -12345, lines = 0;
    static float lastH = -1;
    static uint64_t lastLine = 0;
    int crouch = 0;
    bool haveCrouch = false;
    if (!crouchBroken) {
        haveCrouch = guardedCrouchMove(me, crouch);
        if (!haveCrouch) {
            crouchBroken = true;
            logf("crouch: GET_PED_CROUCH_MOVEMENT failed (guarded): not read again");
        }
    }
    float h = -1;
    if (!heightBroken && !guardedHeightAboveGround(me, h)) {
        heightBroken = true;
        h = -1;
        logf("crouch: GET_ENTITY_HEIGHT_ABOVE_GROUND failed (guarded): not read again");
    }
    bool onFoot = !(f & (F_VEHICLE | F_JUMP | F_FALL | F_CLIMB | F_SWIM));
    bool duck = (f & F_DUCK) != 0;
    bool changed = static_cast<int>(duck) != lastDuck || (haveCrouch && crouch != lastCrouch) ||
                   (onFoot && h > 0 && std::fabs(h - lastH) > 0.15f);
    if (changed && lines < 80 && now - lastLine >= 200) {
        ++lines;
        lastLine = now;
        logf("crouch: IS_PED_DUCKING %d, GET_PED_CROUCH_MOVEMENT %d%s, height above ground %.2f m, %s%s", (int)duck, crouch,
             haveCrouch ? "" : " (not read)", h, flagText(f).c_str(), lines == 80 ? " (last crouch line)" : "");
        lastDuck = duck;
        lastCrouch = crouch;
        lastH = h;
    }
    if (onFoot && g_cfg.duckDetect == 1 && haveCrouch && crouch != 0) f |= F_DUCK;
    if (onFoot && g_cfg.duckDetect == 2 && h > 0.05f && h < g_cfg.duckHeight) f |= F_DUCK;
    return f;
}

// Models the game would not make this session: spawnPed holds the script up to 300 frames
// each time, so a model is tried once and then the fallback is used.
std::vector<uint64_t> g_badModels;
bool badModel(uint64_t m) { return std::find(g_badModels.begin(), g_badModels.end(), m) != g_badModels.end(); }

// The persistent-character natives (Jason and Lucia are "perschars" in this game: their outfit may be
// one of these). Their arguments are guessed, so each call is guarded: a crash here only loses the probe.
uint64_t guarded(uint64_t id, Entity a, bool withArg, bool& ok) {
    __try {
        ok = true;
        return withArg ? vh::invoke<uint64_t>(id, a) : 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        ok = false;
        return 0;
    }
}

void probePerschar(Ped me) {
    bool ok1 = false, ok2 = false, ok3 = false, ok4 = false;
    uint64_t pc = guarded(0xC2AFEF69CD5E1C47ull, me, true, ok1);  // _GET_PERSCHAR_INDEX_FROM_PED_INDEX(ped)
    uint64_t charHash = guarded(0xE14D40F7F7B2B95Dull, me, true, ok2);  // VI_GET_PERSCHAR_CHARACTER_HASH(ped)
    Entity pcE{};
    std::memcpy(&pcE, &pc, sizeof pc);
    uint64_t outfit = guarded(0x8213FCAC2369AA2Bull, pcE, true, ok3);  // _GET_PERSCHAR_OUTFIT(perschar)
    uint64_t name = guarded(0x39FE8C2E5FF208F9ull, pcE, true, ok4);    // _GET_PERSCHAR_MODEL_NAME(perschar)
    logf("probe: perschar index 0x%llX (%s), character hash 0x%llX (%s), outfit 0x%llX (%s), model name 0x%llX (%s)",
         (unsigned long long)pc, ok1 ? "ok" : "crashed", (unsigned long long)charHash, ok2 ? "ok" : "crashed",
         (unsigned long long)outfit, ok3 ? "ok" : "crashed", (unsigned long long)name, ok4 ? "ok" : "crashed");
    // The same, with the character hash in place of the index (the natives may take either).
    Entity chE{};
    std::memcpy(&chE, &charHash, sizeof charHash);
    uint64_t outfit2 = guarded(0x8213FCAC2369AA2Bull, chE, true, ok3);
    logf("probe: outfit by character hash 0x%llX (%s)", (unsigned long long)outfit2, ok3 ? "ok" : "crashed");
}

// ---- natives probe (hito 2) ----------------------------------------------------------------------
// For the first 20 s in the world, twice a second, what each state native answers about us: shows
// which of them this build implements and what they mean, before the sync relies on them.
void probe(Ped me, uint64_t now) {
    static uint64_t start = 0, last = 0;
    static bool done = false;
    if (done || !g_cfg.probe) return;
    if (!start) {
        start = now;
        struct { const char* name; uint64_t id; } ids[] = {
            {"GET_ENTITY_MODEL", 0x6DEF2C9A2589560Cull}, {"IS_PED_WALKING", 0xD464F8E521B3E7B4ull},
            {"IS_PED_RUNNING", 0xE890D75D3AD79003ull}, {"IS_PED_SPRINTING", 0xD3F03E97A81BA832ull},
            {"IS_PED_JUMPING", 0xFF5F4068312543A6ull}, {"IS_PED_CLIMBING", 0xB74019DCAC1734B0ull},
            {"IS_PED_FALLING", 0x0E3B205C046D5EFDull}, {"IS_PED_RAGDOLL", 0xA7E3A4AAB81B1688ull},
            {"IS_PED_DUCKING", 0x4A3A181499F79EF6ull}, {"IS_PED_SWIMMING", 0xED6A4B3D621CD89Cull},
            {"IS_PED_IN_ANY_VEHICLE", 0xE2DA35F466854298ull}, {"IS_PED_SHOOTING", 0x32F80E5ECB9E97D7ull},
            {"IS_PED_IN_MELEE_COMBAT", 0xE152AEA6B1DF64D3ull}, {"GET_ENTITY_HEALTH", 0x158C3F087DC97878ull},
            {"GET_ENTITY_SPEED", 0x5ACC207E04945AEFull}, {"VI_GET_SECONDARY_PLAYER_PED", 0xDA47D31E9BE29968ull},
            {"GET_VEHICLE_PED_IS_USING", 0xE5D157829F6B52FEull}, {"TASK_JUMP", 0xFB1F984EF51BF79Eull},
            {"SET_PED_DESIRED_MOVE_BLEND_RATIO", 0x8E96ED3AE167D537ull},
        };
        std::string have, missing;
        for (auto& n : ids) (nativeExists(n.id) ? have : missing) += std::string(" ") + n.name;
        logf("probe: natives found:%s", have.c_str());
        if (!missing.empty()) logf("probe: natives NOT in this build:%s", missing.c_str());
        Entity second = vh::invoke<Entity>(0xDA47D31E9BE29968ull);
        probePerschar(me);
        logf("probe: our model 0x%016llX; the other protagonist %s, model 0x%016llX", (unsigned long long)modelOf(me),
             second.valid() ? "exists" : "absent", second.valid() ? (unsigned long long)modelOf(second) : 0ull);
    }
    if (now - start > 20000) {
        done = true;
        logf("probe: done (walk, run, jump, duck and get in a car during those 20 s to see every flag)");
        return;
    }
    if (now - last < 500) return;
    last = now;
    Entity veh = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);
    logf("probe: speed %.2f health %d flags %s | walk %d run %d sprint %d jump %d climb %d fall %d ragdoll %d duck %d swim %d veh %d (model 0x%016llX) shoot %d melee %d",
         ENTITY::GET_ENTITY_SPEED(me), ENTITY::GET_ENTITY_HEALTH(me), flagText(stateFlags(me)).c_str(),
         (int)TASK::IS_PED_WALKING(me), (int)TASK::IS_PED_RUNNING(me), (int)TASK::IS_PED_SPRINTING(me),
         (int)PED::IS_PED_JUMPING(me), (int)PED::IS_PED_CLIMBING(me), (int)PED::IS_PED_FALLING(me),
         (int)PED::IS_PED_RAGDOLL(me), (int)PED::IS_PED_DUCKING(me), (int)PED::IS_PED_SWIMMING(me),
         (int)PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE),
         veh.valid() ? (unsigned long long)modelOf(veh) : 0ull, (int)PED::IS_PED_SHOOTING(me),
         (int)PED::IS_PED_IN_MELEE_COMBAT(me));
}

// ---- recording (hito 2) --------------------------------------------------------------------------
FILE* g_rec = nullptr;
void recordPose(uint64_t now, const Pose& p, uint64_t model) {
    if (!g_cfg.record) return;
    if (!g_rec) {
        std::string safe;
        for (char c : g_cfg.name) safe += (isalnum(static_cast<unsigned char>(c)) || c == '-' || c == '_') ? c : '_';
        g_rec = _fsopen((g_dir + "vimp-rec-" + safe + ".csv").c_str(), "w", _SH_DENYNO);
        if (!g_rec) return;
        fprintf(g_rec, "t_ms,x,y,z,heading,vx,vy,vz,flags,model\n");
        logf("record: writing vimp-rec-%s.csv", safe.c_str());
    }
    fprintf(g_rec, "%llu,%.3f,%.3f,%.3f,%.2f,%.3f,%.3f,%.3f,%u,0x%016llX\n", (unsigned long long)now, p.pos[0],
            p.pos[1], p.pos[2], p.heading, p.vel[0], p.vel[1], p.vel[2], p.flags, (unsigned long long)model);
    static uint64_t lastFlush = 0;
    if (now - lastFlush > 1000) { fflush(g_rec); lastFlush = now; }
}

void feedMirror(uint64_t now, Pose p, uint64_t model) {
    if (!g_cfg.mirror) return;
    Remote& rm = g_remotes[kMirrorId];
    if (rm.firstSeen == 0) {
        rm.firstSeen = now;
        rm.name = "espejo";
        rm.model = model;
        rm.haveInfo = true;
        rm.localClock = true;
        logf("mirror: on, %d ms behind, %.1f %.1f m aside, model 0x%016llX", g_cfg.mirrorDelayMs, g_cfg.mirrorOffset[0],
             g_cfg.mirrorOffset[1], (unsigned long long)model);
    }
    p.pos[0] += g_cfg.mirrorOffset[0];
    p.pos[1] += g_cfg.mirrorOffset[1];
    pushSample(rm, static_cast<uint32_t>(now), p, 200);  // 10 s at 20 Hz: room for the delay
    rm.lastSeen = now;
}

// ---- remote peds --------------------------------------------------------------------------------
// REMOVE_BLIP takes the address of the variable that holds the blip, and clears it (a cell of our own).
bool guardedRemoveBlip(int blip) {
    alignas(16) int64_t cell[8] = {blip};
    __try {
        vh::invoke<void>(0xB8555AB50D3C3625ull, reinterpret_cast<Any>(cell));  // REMOVE_BLIP
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// The map blip on a copy (blips.h), taken off before the copy goes.
void dropBlip(Remote& rm) {
    if (rm.blip) guardedRemoveBlip(rm.blip);
    rm.blip = 0;
    rm.blipPed = Ped{};
}

void deletePed(Remote& rm) {
    dropBlip(rm);
    if (!rm.spawned) return;
    if (ENTITY::DOES_ENTITY_EXIST(rm.ped)) {
        ENTITY::SET_ENTITY_AS_MISSION_ENTITY(rm.ped, TRUE, TRUE);
        Entity ref = rm.ped;  // the DELETE_* natives take the address of a reference and clear it
        if (rm.kind == ENTITY_VEHICLE) {
            newcars::beforeDelete(rm.ped);
            vh::invoke<void>(0x73B58F071DF56F62ull, reinterpret_cast<Any>(&ref));  // DELETE_VEHICLE
        } else if (rm.kind == ENTITY_OBJECT) {
            vh::invoke<void>(0x78DD3D9C6CE6EBD9ull, reinterpret_cast<Any>(&ref));  // DELETE_OBJECT
        }
        else PED::DELETE_PED(reinterpret_cast<Any>(&ref));
        if (ENTITY::DOES_ENTITY_EXIST(rm.ped)) {
            ref = rm.ped;
            ENTITY::DELETE_ENTITY(reinterpret_cast<Any>(&ref));
        }
    }
    rm.spawned = false;
    rm.ped = Ped{};
}

// ---- stage 2: vehicles, weapons, health (remote side) ---------------------------------------
Entity pedInSeat(Vehicle v, int seat) { return vh::invoke<Entity>(0x8F49AC9944BF22DDull, v, seat); }  // GET_PED_IN_VEHICLE_SEAT

// This game's handle of vehicle `net`: a remote's copy we made, or one of our own.
Vehicle vehicleFor(uint16_t net) {
    if (!net) return Vehicle{};
    auto f = g_remotes.find(net);
    if (f != g_remotes.end() && f->second.kind == ENTITY_VEHICLE && f->second.spawned) return f->second.ped;
    for (auto& [local, mv] : g_myVehicles)
        if (mv.net == net) return mv.veh;
    return Vehicle{};
}

// CLEAR_AREA (VI: position, radius, flags), guarded: the flags are a guess.
bool clearArea(const float at[3], float radius) {
    __try {
        vh::invoke<void>(0x15882A4EC477D569ull, vec(at[0], at[1], at[2]), radius, 0);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

// Where a remote's copy appears, the game may have its own car: the same parked car exists in every game, and
// the one the remote took is still parked here. Two cars in one place push each other apart (seen as the
// remote flying with its car), so that spot is cleared first. Mission entities (copies, our own cars, remote
// peds) are not the game's to clear; we skip it when we stand there ourselves.
void clearForCopy(uint16_t id, const float at[3]) {
    if (g_cfg.carClear <= 0) return;
    Ped me = PLAYER::PLAYER_PED_ID();
    Vector3 m = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    float dx = m.x - at[0], dy = m.y - at[1], dz = m.z - at[2];
    if (std::sqrt(dx * dx + dy * dy + dz * dz) < g_cfg.carClear + 3.0f) {
        logf("vehicle %u: not clearing its spot, we are %.1f m from it", id, std::sqrt(dx * dx + dy * dy + dz * dz));
        return;
    }
    // Every copy we make is a mission entity, which CLEAR_AREA should leave be; in case this game's does not,
    // no clearing with another remote player or car there. The one getting into this car (it stands at the
    // spot) does not count: it is why the spot is cleared.
    for (auto& [oid, o] : g_remotes) {
        if (oid == id || !o.spawned || !ENTITY::DOES_ENTITY_EXIST(o.ped)) continue;
        if ((o.kind == ENTITY_PLAYER || o.kind == ENTITY_PED) && o.vehNet == id) continue;
        Vector3 c = ENTITY::GET_ENTITY_COORDS(o.ped, FALSE);
        float ox = c.x - at[0], oy = c.y - at[1], oz = c.z - at[2];
        if (std::sqrt(ox * ox + oy * oy + oz * oz) < g_cfg.carClear + 3.0f) {
            logf("vehicle %u: not clearing its spot, %s %u is there", id, o.kind == ENTITY_VEHICLE ? "remote car" : "player", oid);
            return;
        }
    }
    bool ok = clearArea(at, g_cfg.carClear);
    logf("vehicle %u: cleared %.1f m around its spot%s", id, g_cfg.carClear, ok ? "" : " (CLEAR_AREA failed, guarded)");
}

void setState(uint16_t id, Remote& rm, const std::string& st, uint64_t now) {
    if (rm.state == st) return;
    logf("entity %u (%s): %s -> %s", id, rm.kind == ENTITY_VEHICLE ? "car" : rm.name.c_str(), rm.state.c_str(), st.c_str());
    rm.state = st;
    rm.stateSince = now;
}

// Someone where a remote car's copy would appear: the game's create task then waits for the spot and never ends
// (two tries of 12 s each, 15:07 on 2026-12-10, with us 0.9 m away; ViceHook gives up after 300 ticks and our
// script stands still meanwhile). Its own driver does not count.
const char* spotTaken(uint16_t id, const float at[3]) {
    auto near3 = [&](const Vector3& c) {
        float dx = c.x - at[0], dy = c.y - at[1], dz = c.z - at[2];
        return dx * dx + dy * dy + dz * dz < 3.0f * 3.0f;
    };
    if (near3(ENTITY::GET_ENTITY_COORDS(PLAYER::PLAYER_PED_ID(), FALSE))) return "we stand there";
    // One of our own cars: after we joined again (a new session), the server may still hold our car under its old
    // id (kept, or handed to someone near) while we claim it anew; a copy of the old one would be made inside it.
    for (auto& [l, mv] : g_myVehicles)
        if (ENTITY::DOES_ENTITY_EXIST(mv.veh) && near3(ENTITY::GET_ENTITY_COORDS(mv.veh, FALSE))) return "our own car is there";
    for (auto& [oid, o] : g_remotes) {
        if (oid == id || !o.spawned || !ENTITY::DOES_ENTITY_EXIST(o.ped)) continue;
        if ((o.kind == ENTITY_PLAYER || o.kind == ENTITY_PED) && o.vehNet == id) continue;
        if (o.kind == ENTITY_OBJECT) continue;  // a prop: the car comes anyway
        if (near3(ENTITY::GET_ENTITY_COORDS(o.ped, FALSE))) return o.kind == ENTITY_VEHICLE ? "another car is there" : "a player stands there";
    }
    return nullptr;
}

// ViceHook's spawnVehicle and spawnPed give up after 300 frames (10 s at 30 fps) and the model may still be streaming
// in then (ronda 2, 2026-12-10: larp refused tens of millions of streaming requests a minute with --stream-budget 1536,
// and /car failed while a car whose model was already in made in 140 ms). So the model is asked for first
// (REQUEST_MODEL) and the create waits until HAS_MODEL_LOADED, up to 60 s, a log line a second. On the worker's fiber.
bool guardedHasModel(uint64_t model, bool& out) {
    __try {
        out = vh::invoke<BOOL>(0x622A2E49ED7C4747ull, model) != 0;  // HAS_MODEL_LOADED
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool guardedRequestModel(uint64_t model) {
    __try {
        vh::invoke<void>(0x9DB903CF05D701C5ull, model, FALSE);  // REQUEST_MODEL
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool g_modelNativesBroken = false;
constexpr uint64_t kModelWaitMs = 60000;

// True when the model is in (or the natives failed: then spawnVehicle's own wait is all there is).
bool waitModel(uint64_t model, const char* what) {
    if (g_modelNativesBroken) return true;
    bool in = false;
    if (!guardedHasModel(model, in)) {
        g_modelNativesBroken = true;
        logf("%s: HAS_MODEL_LOADED failed; creating without waiting for the model from now on", what);
        return true;
    }
    if (in) return true;
    uint64_t t0 = nowMs(), said = t0;
    if (!guardedRequestModel(model)) {
        g_modelNativesBroken = true;
        logf("%s: REQUEST_MODEL failed; creating without waiting for the model from now on", what);
        return true;
    }
    logf("%s: model 0x%016llX not loaded yet: asked for it", what, (unsigned long long)model);
    while (true) {
        WAIT(0);
        uint64_t now = nowMs();
        if (!guardedHasModel(model, in)) {
            g_modelNativesBroken = true;
            return true;
        }
        if (in) {
            logf("%s: model 0x%016llX loaded after %llu ms", what, (unsigned long long)model, (unsigned long long)(now - t0));
            return true;
        }
        if (now - t0 >= kModelWaitMs) {
            logf("%s: model 0x%016llX still not loaded after %llu s: given up", what, (unsigned long long)model,
                 (unsigned long long)((now - t0) / 1000));
            return false;
        }
        if (now - said >= 1000) {
            said = now;
            guardedRequestModel(model);
            logf("%s: model 0x%016llX loading, %llu s", what, (unsigned long long)model, (unsigned long long)((now - t0) / 1000));
        }
    }
}

// Remote copies are made on spawnWorker's script fiber: spawnVehicle and spawnPed wait frames (up to 300), and our
// pass (poses, the interface, notices) must go on meanwhile. One at a time. trySpawn* asks (state "creating"), the
// worker makes it, and the next trySpawn* for that remote takes the result. A remote that left (or came back as a
// new one: firstSeen) while its copy was being made gets it deleted instead, so none is ever made twice.
struct SpawnJob {
    int state = 0;            // 0 free, 1 asked, 2 being made, 3 made or refused
    uint16_t id = 0;
    uint64_t firstSeen = 0;   // the remote it is for
    bool vehicle = false, fallback = false;
    bool object = false;      // an object (CreateObject on the server), not a ped
    uint64_t model = 0;
    Vector3 pos{};
    float heading = 0;
    BOOL ok = FALSE;
    Entity out{};
    uint64_t asked = 0, done = 0;
} g_job;

void askSpawn(uint16_t id, const Remote& rm, bool vehicle, uint64_t model, const float pos[3], float heading, bool fallback,
              uint64_t now) {
    g_job = SpawnJob{};
    g_job.state = 1;
    g_job.id = id;
    g_job.firstSeen = rm.firstSeen;
    g_job.vehicle = vehicle;
    g_job.fallback = fallback;
    g_job.model = model;
    g_job.pos = vec(pos[0], pos[1], pos[2]);
    g_job.heading = heading;
    g_job.asked = now;
}

// The job's result for this remote: true and the job freed when it is there (ok, out, asked, done copied out).
bool spawnResult(uint16_t id, const Remote& rm, SpawnJob& got) {
    if (g_job.state != 3 || g_job.id != id || g_job.firstSeen != rm.firstSeen) return false;
    got = g_job;
    g_job = SpawnJob{};
    return true;
}

// Called by the worker, on its fiber.
void spawnJobStep() {
    if (g_job.state != 1) return;
    g_job.state = 2;
    Entity e{};
    char what[48];
    snprintf(what, sizeof what, "%s %u", g_job.vehicle ? "vehicle" : g_job.object ? "object" : "player", g_job.id);
    if (!waitModel(g_job.model, what)) g_job.ok = FALSE;
    else if (g_job.object)
        g_job.ok = spawnObject(g_job.model, g_job.pos, &e);
    else
        g_job.ok = g_job.vehicle ? spawnVehicle(g_job.model, g_job.pos, g_job.heading, &e)
                                 : spawnPed(g_job.model, g_job.pos, g_job.heading, &e);
    g_job.out = e;
    g_job.done = nowMs();
    g_job.state = 3;
}

// A made copy nobody is waiting for any more (its remote left): deleted, and the job freed.
void spawnOrphans() {
    if (g_job.state != 3) return;
    auto f = g_remotes.find(g_job.id);
    // A remote with no news (stale) takes no copy until its news comes again: its job would hold every other one.
    if (f != g_remotes.end() && f->second.firstSeen == g_job.firstSeen && !f->second.spawned && !f->second.stale) return;
    if (g_job.ok && g_job.out.valid() && ENTITY::DOES_ENTITY_EXIST(g_job.out)) {
        Remote gone;
        gone.kind = g_job.vehicle ? ENTITY_VEHICLE : ENTITY_PLAYER;
        gone.ped = g_job.out;
        gone.spawned = true;
        deletePed(gone);
        logf("%s %u: its copy was made after it left; deleted", g_job.vehicle ? "vehicle" : "player", g_job.id);
    }
    g_job = SpawnJob{};
}

// The remote's model, then (every third try) car_fallback or, when that is the same model, another of /car's;
// never given up: every 3 s, then every 10 s after four failures. Not while someone stands where it goes.
bool trySpawnVehicle(uint16_t id, Remote& rm, uint64_t now) {
    SpawnJob got;
    if (!spawnResult(id, rm, got)) {
        if (g_job.state) return false;  // one being made (this one or another): one at a time
        if (!rm.haveInfo) return false;  // its model first
        Pose p;
        if (!poseAt(rm, renderTime(rm, now), p)) return false;
        float at[3] = {p.pos[0], p.pos[1], p.pos[2]};
        if (const char* why = spotTaken(id, p.pos)) {
            // Beta 4b: a car whose owner stood beside it waited 84 s for a player joining late ("a player stands
            // there": its owner's copy) and only came when its owner got in. A remote player's copy at the spot: the
            // car is made 4 m above it (out of the spot) and put at its pose on its first frame, where its body
            // pushes the copy aside. Our own ped, or a car, at the spot: still waited for.
            if (std::strcmp(why, "a player stands there") != 0) {
                setState(id, rm, std::string("waiting: ") + why, now);
                rm.nextSpawnTry = now + 1000;
                return true;
            }
            at[2] += 4.0f;
            float above[3] = {at[0], at[1], at[2]};
            if (spotTaken(id, above)) {
                setState(id, rm, std::string("waiting: ") + why, now);
                rm.nextSpawnTry = now + 1000;
                return true;
            }
            logf("vehicle %u: a player's copy stands where it goes: made 4 m above, then put in place", id);
        }
        uint64_t other = g_cfg.carFallback && g_cfg.carFallback != rm.model ? g_cfg.carFallback
                       : rm.model != 0xC90B5928E300DA7Full ? 0xC90B5928E300DA7Full : 0xAB8A9425D879B1C4ull;
        bool fallback = rm.spawnFails % 3 == 2;
        uint64_t model = fallback ? other : rm.model;
        if (!newcars::room("a player's car copy")) {
            rm.nextSpawnTry = now + 500;
            return false;
        }
        if (rm.spawnFails == 0) clearForCopy(id, p.pos);
        ++rm.spawnTries;
        char st[48];
        snprintf(st, sizeof st, "creating (try %d%s)", rm.spawnTries, fallback ? ", fallback" : "");
        setState(id, rm, st, now);
        askSpawn(id, rm, true, model, at, p.heading, fallback, now);
        return true;
    }
    now = got.asked;
    bool fallback = got.fallback;
    uint64_t model = got.model;
    char st[48];
    Vehicle v = got.out;
    BOOL ok = got.ok;
    uint64_t after = got.done;
    if (!ok || !v.valid()) {
        ++rm.spawnFails;
        rm.nextSpawnTry = after + (rm.spawnFails >= 4 ? 10000 : 3000);
        logf("vehicle %u: spawnVehicle 0x%016llX%s failed after %llu ms (try %d); trying again in %d s, its driver hidden meanwhile",
             id, (unsigned long long)model, fallback ? " (fallback)" : "", (unsigned long long)(after - now), rm.spawnTries,
             rm.spawnFails >= 4 ? 10 : 3);
        snprintf(st, sizeof st, "failed %d times (%llu ms)", rm.spawnFails, (unsigned long long)(after - now));
        setState(id, rm, st, after);
        return true;
    }
    rm.ped = v;
    rm.spawned = true;
    rm.spawnedModel = model;
    {
        char what[32];
        snprintf(what, sizeof what, "vehicle %u", id);
        openDoors(v, what);
    }
    rm.carPlaced = false;  // put at its pose at once on the first frame (driveVehicle)
    rm.carPrevT = 0;
    rm.carBoat = -1;
    rm.carAirSince = 0;
    rm.spawnFails = 0;
    newcars::made(v);
    setState(id, rm, "made", after);
    if (fallback) logf("vehicle %u: its model 0x%016llX would not load; made 0x%016llX instead", id, (unsigned long long)rm.model,
                       (unsigned long long)model);
    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(v, TRUE, TRUE);
    ENTITY::SET_ENTITY_INVINCIBLE(v, TRUE);
    vh::invoke<void>(0x3465D18749B305EBull, v, TRUE, TRUE, FALSE);  // SET_VEHICLE_ENGINE_ON
    logf("vehicle %u (owner %u): 0x%016llX created in %llu ms", id, rm.owner, (unsigned long long)model,
         (unsigned long long)(after - now));
    return true;
}

// A remote vehicle: placed on its timeline every frame (position, pitch, roll, heading), with its
// velocity so it moves between placings.
// car_lead_ms: a car is steered by its velocity and its physics smooths its way, so it needs no pose on both sides of
// its moment: it aims car_lead_ms past the time the others are shown at, never more than car_lead_past_ms past its
// newest pose (a car carried on by its velocity). At 30 m/s each 10 ms is 30 cm nearer where its driver is.
uint32_t carTime(const Remote& rm, uint64_t now) {
    uint32_t rt = renderTime(rm, now);
    if (g_cfg.carLeadMs <= 0 || rm.localClock || rm.samples.empty()) return rt;
    uint32_t t = rt + static_cast<uint32_t>(g_cfg.carLeadMs);
    uint32_t cap = rm.samples.back().first + static_cast<uint32_t>(g_cfg.carLeadPastMs);
    if (tdiff(t, cap) > 0) t = cap;
    return tdiff(t, rt) > 0 ? t : rt;
}

void driveVehicle(uint16_t id, Remote& rm, uint64_t now) {
    if (!ENTITY::DOES_ENTITY_EXIST(rm.ped)) {
        logf("vehicle %u: the game removed our copy; creating it again", id);
        rm.spawned = false;
        rm.ped = Vehicle{};
        rm.nextSpawnTry = now + 1000;
        return;
    }
    Pose p;
    if (!poseAt(rm, carTime(rm, now), p)) return;
    Vector3 cur = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
    float dx = p.pos[0] - cur.x, dy = p.pos[1] - cur.y, dz = p.pos[2] - cur.z;
    float err = std::sqrt(dx * dx + dy * dy + dz * dz), errH = std::sqrt(dx * dx + dy * dy);
    if (rm.localClock || g_cfg.observe) {
        // A real remote's driver: the player whose vehicle node names this car, seat -1.
        int driver = -1;
        for (auto& [pid, pr] : g_remotes)
            if (pr.kind == ENTITY_PLAYER && pr.vehNet == id && pr.seat < 0) driver = pr.spawned && pedInSeat(rm.ped, -1) == pr.ped ? 1 : 0;
        for (MirrorStats* m : {&g_mstats, &g_mtotal}) {
            ++m->carN;
            m->carErrSum += err;
            if (err > m->carErrMax) m->carErrMax = err;
            if (-dz > m->carRiseMax) m->carRiseMax = -dz;
            if (driver >= 0) { ++m->carDriverN; m->carDriverIn += driver; }
        }
    }
    // Driven like a car, not put there every frame. SET_ENTITY_COORDS every frame (the old way) lifted the car by
    // the game's placing offset (0.81 m in the mirror test of 11:21) and fought its physics: a car in the air,
    // jumping. Now: put at its pose once (and again only when far off), with SET_ENTITY_COORDS_NO_OFFSET, then
    // steered there by its velocity, the pose's plus a pull toward where it should be; up and down left to its
    // own physics (gravity, its wheels on our ground) unless far off. Pitch, roll and heading follow the pose.
    // Beta 4b: standing, the copy was left alone (no velocity written) and still sat 0.21 m below its driver's car
    // (0.57 m above our ground against 0.79 m, 70 measures) and IS_VEHICLE_ON_ALL_WHEELS was false in all 98: on its
    // body, not its wheels, put each time exactly at the driver's car's height (its wheels start in the road) and
    // its pitch, roll and heading written every frame against its springs: the thud. Now it is put 0.3 m above its
    // pose and drops onto its wheels, and its rotation is written only when it is off by more than 2 degrees.
    bool snap = !rm.carPlaced || errH > g_cfg.carSnap || std::fabs(dz) > 3.0f;
    if (snap) {
        // car_snap_lift (standing) and car_snap_lift_moving: a moving car put back 0.3 m up came down off its wheels
        // (0 % on all wheels, 1.1-1.2 m above the ground against its pose's 0.8, 21:25 with a real player at 15 m/s):
        // a bounce every time it was put back.
        float lift = std::hypot(p.vel[0], p.vel[1]) > 2.0f ? g_cfg.carSnapLiftMoving : g_cfg.carSnapLift;
        ENTITY::SET_ENTITY_COORDS_NO_OFFSET(rm.ped, vec(p.pos[0], p.pos[1], p.pos[2] + lift), FALSE, FALSE, FALSE, -1.0f);
        if (rm.carPlaced) ++rm.car.snaps;
        rm.carPlaced = true;
        rm.carStill = false;
    }
    bool rotOff = true;
    if (!snap && g_cfg.carRot != 2) {
        Vector3 r = vh::invoke<Vector3>(0x3CD34B701F635079ull, rm.ped, 2);  // GET_ENTITY_ROTATION
        float k = g_cfg.carRot == 1 ? 57.29578f : 1.0f, lim = 2.0f / 57.29578f * k, full = 6.2831853f / 57.29578f * k;
        auto off = [&](float a, float b) {
            float d = std::fmod(std::fabs(a - b), full);
            return std::min(d, full - d) > lim;
        };
        rotOff = off(r.x, p.rot[0] * k) || off(r.y, p.rot[1] * k) || off(r.z, p.heading * k);
    }
    if (g_cfg.carRot == 2) {
        ENTITY::SET_ENTITY_HEADING(rm.ped, p.heading);
    } else if (rotOff) {
        float k = g_cfg.carRot == 1 ? 57.29578f : 1.0f;
        vh::invoke<void>(0x0121BBE16337CEB2ull, rm.ped, vec(p.rot[0] * k, p.rot[1] * k, p.heading * k), 2, TRUE);  // SET_ENTITY_ROTATION
        ++rm.car.rotSet;
    }
    // Beta 4: the copy sat about 0.2 m lower than its driver's car and, standing, hit the ground and bounced with a
    // thud. Every frame its velocity was written with our own gravity added (-0.32 m/s), even with its wheels on
    // the ground, pushing it into its springs. Now: on all four wheels, no gravity of ours (its springs hold it); at
    // rest where it should be (pose under 0.3 m/s, within 0.3 m), its velocity is not written at all.
    bool wheels = vh::invoke<BOOL>(0xD69AB11FF2A2EE6Aull, rm.ped) != 0;  // IS_VEHICLE_ON_ALL_WHEELS
    float poseSpeed = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] + p.vel[2] * p.vel[2]);
    // At rest: in under 0.3 m/s and 0.3 m, out over 0.6 m/s or 0.6 m (no flicker between the two each frame).
    if (snap) rm.carStill = false;
    else if (rm.carStill) rm.carStill = poseSpeed < 0.6f && err < 0.6f;
    else rm.carStill = poseSpeed < 0.3f && err < 0.3f;
    bool still = rm.carStill;
    float vx = p.vel[0], vy = p.vel[1], vz = p.vel[2];
    if (!snap) {
        float pull = g_cfg.carPull, cx = dx * pull, cy = dy * pull, c = std::sqrt(cx * cx + cy * cy);
        if (c > 12.f) { cx *= 12.f / c; cy *= 12.f / c; }
        vx += cx;
        vy += cy;
        // Its own fall or climb, from its height last frame (this build has no GET_ENTITY_VELOCITY in our table).
        float own = rm.carPrevT && now > rm.carPrevT ? (cur.z - rm.carPrevZ) * 1000.f / static_cast<float>(now - rm.carPrevT) : 0.f;
        vz = std::fabs(dz) > 1.0f ? p.vel[2] + dz * pull : wheels ? own : own - 9.8f * 0.033f;  // near: its wheels, else gravity
        // car_air=pose: a helicopter, a plane or a boat is never on its wheels, and our gravity each frame sank its
        // copy until a metre off, then pulled it back up: it bobbed a metre under its driver's. Off its wheels over
        // 0.5 s (no car's jump is cut short by that), or a boat: its height follows the pose's. gravity: as before.
        if (g_cfg.carAirPose) {
            if (rm.carBoat < 0) rm.carBoat = vh::invoke<BOOL>(0xA48BC4EA86630383ull, static_cast<uint32_t>(modelOf(rm.ped))) ? 1 : 0;  // IS_THIS_MODEL_A_BOAT
            if (wheels) rm.carAirSince = 0;
            else if (!rm.carAirSince) rm.carAirSince = now;
            if (rm.carBoat == 1 || (rm.carAirSince && now - rm.carAirSince > 500)) {
                vz = p.vel[2] + std::clamp(dz * pull, -6.0f, 6.0f);
                ++rm.carAirN;
            }
        }
        // Beta 4c: moving, the copy rode about 8 cm lower than its driver's car (a wheel sunk in the road): on its
        // wheels nothing took it to its pose's height. Now a gentle pull there, 2/s and 1 m/s at most, past 5 cm.
        if (std::fabs(dz) <= 1.0f && wheels && std::fabs(dz) > 0.05f) vz += std::clamp(dz * g_cfg.carLift, -1.0f, 1.0f);
    }
    if (!still) vh::invoke<void>(0x91692E90E3664484ull, rm.ped, vec(vx, vy, vz));  // SET_ENTITY_VELOCITY
    rm.carPrevZ = cur.z;
    rm.carPrevT = now;
    rm.lastErr = err;
    // The measure, once a second per car: "car N: off its pose ... above the ground ...".
    float agl = ENTITY::GET_ENTITY_HEIGHT_ABOVE_GROUND(rm.ped, FALSE);
    auto& cs = rm.car;
    ++cs.n;
    cs.errSum += errH;
    if (errH > cs.errMax) cs.errMax = errH;
    cs.aglSum += agl;
    if (agl > cs.aglMax) cs.aglMax = agl;
    cs.poseAglSum += agl + dz;  // the pose's height above our ground here (near enough over a metre or two)
    cs.speedSum += std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
    cs.wheels += wheels ? 1 : 0;
    cs.still += still ? 1 : 0;
    if (!rm.carSince) rm.carSince = now;
    if (now - rm.carSince >= 1000 && cs.n) {
        {
            Vector3 r = vh::invoke<Vector3>(0x3CD34B701F635079ull, rm.ped, 2);  // GET_ENTITY_ROTATION
            logf("car %u: rot sent p/r/y %.3f/%.3f/%.3f vs shown %.3f/%.3f/%.3f (heading %.3f, car_rot=%s)", id, p.rot[0],
                 p.rot[1], p.heading, r.x, r.y, r.z, ENTITY::GET_ENTITY_HEADING(rm.ped),
                 g_cfg.carRot == 1 ? "deg" : g_cfg.carRot == 2 ? "flat" : "rad");
        }
        double speed = cs.speedSum / cs.n;
        // Every second, moving or standing (standing too: is it at its driver's height, does it bounce?).
        logf("car %u: off its pose %.2f m (max %.2f) across, %.2f m above our ground (max %.2f), its pose %.2f m; "
             "%d put back at once; %.1f m/s; on all wheels %d%%, left alone (still) %d%%, rotation written %d%%",
             id, cs.errSum / cs.n, cs.errMax, cs.aglSum / cs.n, cs.aglMax, cs.poseAglSum / cs.n, cs.snaps, speed,
             cs.wheels * 100 / cs.n, cs.still * 100 / cs.n, cs.rotSet * 100 / cs.n);
        if (rm.carAirN)
            logf("car %u: height as its pose's %d frames (car_air=pose: %s)", id, rm.carAirN, rm.carBoat == 1 ? "a boat" : "off its wheels");
        rm.carAirN = 0;
        cs = {};
        rm.carSince = now;
    }
}

void showAgain(uint16_t id, Remote& rm) {
    if (!rm.hiddenNoCar) return;
    rm.hiddenNoCar = false;
    ENTITY::SET_ENTITY_VISIBLE(rm.ped, TRUE);
    ENTITY::SET_ENTITY_COLLISION(rm.ped, TRUE, TRUE, FALSE);
    logf("player %u (%s): shown again", id, rm.name.c_str());
    setState(id, rm, "made", nowMs());
}

// A remote player in a vehicle (its VEHICLE node): put in its seat, once the vehicle exists here.
// true: it is in a vehicle, nothing else moves it. Out of one: it gets out, then walks.
bool seatPed(uint16_t id, Remote& rm, uint64_t now) {
    bool inAny = PED::IS_PED_IN_ANY_VEHICLE(rm.ped, FALSE, FALSE, FALSE);
    if (!rm.vehNet) {
        showAgain(id, rm);
        if (!inAny) {
            rm.leaving = 0;
            rm.keptIn = false;
            return false;
        }
        // enter_keep: its copy sat down (getting in with the animation) before its sender did: its VEHICLE node is
        // still to come. Pulled out here, it was told to get in again (twice in a row, the car leaving meanwhile).
        // Left in while its MOTION node says it is getting in (6 s at most, as long as the animation is given).
        bool gettingIn = rm.haveMotion && (rm.motion.bits & anim::MB_ENTERING) && rm.motion.enterNet && now - rm.motionAt < 6000;
        if (g_cfg.enterKeep && g_cfg.enterAnim && gettingIn && !rm.leaving) {
            if (!rm.keptIn) {
                rm.keptIn = true;
                logf("enter anim: player %u (%s) sat down before its sender: left in until its VEHICLE node comes", id, rm.name.c_str());
            }
            return true;
        }
        rm.keptIn = false;
        if (!rm.leaving) {
            vh::invoke<void>(0xC090DDB8AFB2AB20ull, rm.ped, 0, 0);  // TASK_LEAVE_ANY_VEHICLE
            rm.leaving = now;
        }
        return now - rm.leaving < 2500;
    }
    rm.leaving = 0;
    Vehicle v = vehicleFor(rm.vehNet);
    if (!v.valid()) {
        // No copy of its vehicle (not made yet, or it would not load): walking to the pose looks like flying at
        // seat height beside a car that is not there. Hidden and without collision instead, kept at its pose
        // so it shows up in place once the car exists.
        Pose p;
        if (!rm.hiddenNoCar) {
            rm.hiddenNoCar = true;
            ENTITY::SET_ENTITY_VISIBLE(rm.ped, FALSE);
            ENTITY::SET_ENTITY_COLLISION(rm.ped, FALSE, FALSE, FALSE);
            logf("player %u (%s): in vehicle %u, which we have no copy of: hidden until it exists", id, rm.name.c_str(), rm.vehNet);
            setState(id, rm, "hidden: no copy of car " + std::to_string(rm.vehNet), now);
        }
        if (poseAt(rm, renderTime(rm, now), p))
            ENTITY::SET_ENTITY_COORDS_NO_OFFSET(rm.ped, vec(p.pos[0], p.pos[1], p.pos[2]), FALSE, FALSE, FALSE, -1.0f);
        return true;
    }
    showAgain(id, rm);
    Entity in = pedInSeat(v, rm.seat);
    // We are pulling it out of that seat (jack_sync): its VEHICLE node is late, it is not put back in.
    if (g_jackHold.victim == id && g_jackHold.net == rm.vehNet && g_jackHold.seat == rm.seat && now < g_jackHold.until && in != rm.ped)
        return true;
    if (in != rm.ped && now - rm.lastSeatTry > 1000) {
        bool first = rm.lastSeatTry == 0;
        rm.lastSeatTry = now;
        if (in.valid()) {
            if (first) logf("player %u (%s): seat %d of vehicle %u is taken", id, rm.name.c_str(), rm.seat, rm.vehNet);
        } else {
            vh::invoke<void>(0x61E3F9C208A4F29Dull, rm.ped, v, static_cast<int>(rm.seat));  // SET_PED_INTO_VEHICLE
            logf("player %u (%s): put in vehicle %u, seat %d", id, rm.name.c_str(), rm.vehNet, rm.seat);
        }
    }
    return true;
}

// The weapon a remote holds: this build has no GIVE_WEAPON_TO_PED native, so with weapon_give=0 it is only put
// in hand (works if the ped has it; weaponsync.h gives it first); guarded, as the arguments are a guess.
bool guardedSetWeapon(Ped ped, uint64_t weapon) {
    __try {
        vh::invoke<void>(0xAB6883F352096D4Dull, ped, weapon, TRUE, 0, FALSE, FALSE, 0);  // SET_CURRENT_PED_WEAPON
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

// The game's entity pools (layout from RAGEngineer/GTAVI-Classes, checked against this build: the ped and
// vehicle create handlers sit at the RVAs it gives). fwEntityPoolTable at +0xABBE7C0 holds a pool per entity
// type (2 vehicle, 3 ped, 4 object); an entity's +0x20 is its dynamic data, whose +0x60 is the model info, whose
// +0x60 is the 64-bit model key and +0x68 the name's joaat. Every read is guarded.
struct KeyPath { int depth = 0, a = 0, b = 0, c = 0; };
KeyPath g_keyPath;  // the first path scanForKey found (depth 0: none)
bool plausiblePtr(uint64_t v) { return v > 0x10000 && v < 0x7FFFFFFFFFFFull && (v & 7) == 0; }
// The model info from a model index: the game's own lookup (+0x4E929D0, reads two tables, no side effects), as
// GET_ENTITY_MODEL does it in this build (disassembled 2026-12-10): entity +0x20 -> dynamic data, its +0x5C (u32)
// -> model index -> this lookup -> model info, whose +0x60 is the 64-bit key.
uint64_t modelInfoOf(uint32_t index) {
    uintptr_t base = reinterpret_cast<uintptr_t>(getGameBase());
    if (!base) return 0;
    using Fn = uint64_t (*)(uint32_t);
    __try { return reinterpret_cast<Fn>(base + 0x4E929D0)(index); } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}
struct PoolModel { uint64_t key; uint32_t nameHash; int count; };
bool readU64(uintptr_t a, uint64_t& v) {
    __try { v = *reinterpret_cast<const uint64_t*>(a); return true; } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool readU32(uintptr_t a, uint32_t& v) {
    __try { v = *reinterpret_cast<const uint32_t*>(a); return true; } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
std::vector<PoolModel> poolModels(int type, int maxSlots, int& used, int& valid) {
    std::vector<PoolModel> out;
    used = valid = 0;
    uintptr_t base = reinterpret_cast<uintptr_t>(getGameBase());
    uint64_t pool = 0, entries = 0, flagsPtr = 0;
    uint32_t item = 0, usedCount = 0, mask = 0;
    if (!base || !readU64(base + 0xABBE7C0 + 8 * (type & 0x1F), pool) || !pool) return out;
    if (!readU64(pool, entries) || !readU32(pool + 8, item) || !readU32(pool + 0x10, usedCount) || !readU64(pool + 0x28, flagsPtr) ||
        !readU32(pool + 0x30, mask) || !entries || !item || !flagsPtr)
        return out;
    used = static_cast<int>(usedCount);
    for (int i = 0; i < maxSlots && valid < used; ++i) {
        uint32_t fl = 0;
        if (!readU32(flagsPtr + 4ull * i, fl)) break;
        if (!mask || (fl & mask) != mask) continue;
        uintptr_t e = entries + static_cast<uintptr_t>(i) * item;
        uint32_t et = 0;
        uint64_t dyn = 0, mi = 0, key = 0;
        uint32_t nh = 0;
        if (!readU32(e + 0x30, et) || (et & 0xFF) != static_cast<uint32_t>(type)) continue;
        ++valid;
        uint32_t idx = 0;
        if (readU64(e + 0x20, dyn) && dyn && readU32(dyn + 0x5C, idx)) mi = modelInfoOf(idx);
        if (!mi || !readU64(mi + 0x60, key) || !readU32(mi + 0x68, nh) || !key) {
            // Else the path found on our own ped (scanForKey), if any.
            uint64_t p1 = 0, p2 = 0;
            key = 0;
            bool ok = g_keyPath.depth == 1 ? readU64(e + g_keyPath.a, key)
                    : g_keyPath.depth == 2 ? readU64(e + g_keyPath.a, p1) && plausiblePtr(p1) && readU64(p1 + g_keyPath.b, key)
                    : g_keyPath.depth == 3 ? readU64(e + g_keyPath.a, p1) && plausiblePtr(p1) && readU64(p1 + g_keyPath.b, p2) &&
                                                 plausiblePtr(p2) && readU64(p2 + g_keyPath.c, key)
                                           : false;
            if (!ok || !key) continue;
        }
        bool seen = false;
        for (auto& m : out)
            if (m.key == key) { ++m.count; seen = true; }
        if (!seen) out.push_back({key, nh, 1});
    }
    return out;
}

// The entities in a pool (2 vehicles, 3 peds), as the game's own pointers (population.h counts the ones near us).
std::vector<uintptr_t> poolEntries(int type, int maxSlots) {
    std::vector<uintptr_t> out;
    uintptr_t base = reinterpret_cast<uintptr_t>(getGameBase());
    uint64_t pool = 0, entries = 0, flagsPtr = 0;
    uint32_t item = 0, usedCount = 0, mask = 0;
    if (!base || !readU64(base + 0xABBE7C0 + 8 * (type & 0x1F), pool) || !pool) return out;
    if (!readU64(pool, entries) || !readU32(pool + 8, item) || !readU32(pool + 0x10, usedCount) || !readU64(pool + 0x28, flagsPtr) ||
        !readU32(pool + 0x30, mask) || !entries || !item || !flagsPtr)
        return out;
    for (int i = 0; i < maxSlots && out.size() < usedCount; ++i) {
        uint32_t fl = 0, et = 0;
        if (!readU32(flagsPtr + 4ull * i, fl)) break;
        if (!mask || (fl & mask) != mask) continue;
        uintptr_t e = entries + static_cast<uintptr_t>(i) * item;
        if (!readU32(e + 0x30, et) || (et & 0xFF) != static_cast<uint32_t>(type)) continue;
        out.push_back(e);
    }
    return out;
}

bool readF32(uintptr_t a, float& v) {
    __try { v = *reinterpret_cast<const float*>(a); return true; } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}

// Where the model key sits: resolve our own ped (fwEntity* from its 16-byte handle: +0xC51680, what GET_ENTITY_MODEL uses)
// and look for a known key up to three pointer steps away. Logs every path found (tests only).
uintptr_t resolveEntity(const void* handle) {
    uintptr_t base = reinterpret_cast<uintptr_t>(getGameBase());
    if (!base) return 0;
    using Fn = uintptr_t (*)(const void*);
    __try { return reinterpret_cast<Fn>(base + 0xC51680)(handle); } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}
// The 64-bit model key of any entity, read the way GET_ENTITY_MODEL does it in this build (checked in game on
// 2026-12-10: 482 vehicles, 109 models, our ped's key found). 0 if the entity does not resolve.
uint64_t modelKeyOf(Entity ent) {
    uintptr_t e = resolveEntity(&ent);
    uint64_t dyn = 0, mi = 0, key = 0;
    uint32_t idx = 0;
    if (!e || !readU64(e + 0x20, dyn) || !dyn || !readU32(dyn + 0x5C, idx)) return 0;
    mi = modelInfoOf(idx);
    if (!mi || !readU64(mi + 0x60, key)) return 0;
    return key;
}

// The model of a car we are in, to send: GET_ENTITY_MODEL, checked with IS_MODEL_A_VEHICLE; if that gives no
// vehicle model, the key read from the entity itself.
uint64_t vehicleModelOf(Vehicle veh) {
    uint64_t byNative = modelOf(veh);
    if (byNative && vh::invoke<BOOL>(0xD21824F5CAB09D98ull, byNative)) return byNative;  // IS_MODEL_A_VEHICLE
    uint64_t byReader = modelKeyOf(veh);
    logf("vehicle model: GET_ENTITY_MODEL gave 0x%016llX (not a vehicle model), the entity reader 0x%016llX",
         (unsigned long long)byNative, (unsigned long long)byReader);
    return byReader ? byReader : byNative;
}

void scanForKey(uintptr_t e, uint64_t key, const char* what) {
    int found = 0;
    logf("keyscan %s: entity at %p", what, reinterpret_cast<void*>(e));
    for (int o = 0; o < 0x60; o += 8) {
        uint64_t v = 0;
        readU64(e + o, v);
        logf("keyscan %s:   +0x%02X = 0x%016llX", what, o, (unsigned long long)v);
    }
    for (int a = 0; a < 0x400 && found < 24; a += 8) {
        uint64_t v1 = 0;
        if (!readU64(e + a, v1)) break;
        if (v1 == key) { logf("keyscan %s: key at +0x%X", what, a); if (!found++) g_keyPath = {1, a, 0, 0}; }
        if (!plausiblePtr(v1)) continue;
        for (int b = 0; b < 0x400 && found < 24; b += 8) {
            uint64_t v2 = 0;
            if (!readU64(v1 + b, v2)) break;
            if (v2 == key) { logf("keyscan %s: key at [+0x%X]+0x%X", what, a, b); if (!found++) g_keyPath = {2, a, b, 0}; }
            if (!plausiblePtr(v2) || a >= 0x200) continue;
            for (int c = 0; c < 0x200 && found < 24; c += 8) {
                uint64_t v3 = 0;
                if (!readU64(v2 + c, v3)) break;
                if (v3 == key) { logf("keyscan %s: key at [[+0x%X]+0x%X]+0x%X", what, a, b, c); if (!found++) g_keyPath = {3, a, b, c}; }
            }
        }
    }
    logf("keyscan %s: %d paths", what, found);
}

// Black box: every order, placing and clearing on a remote ped, one line each, flushed (vimp-cajanegra.log
// beside vimp.log): if the game closes, the last lines say what was done to which ped just before.
void bb(uint16_t id, const char* what, const float* at = nullptr, float extra = 0) {
    static FILE* f = nullptr;
    static bool tried = false;
    if (!tried) {
        tried = true;
        std::string name = g_logName;  // vimp-xxx.log -> vimp-xxx-cajanegra.log
        size_t dot = name.rfind('.');
        name = (dot == std::string::npos ? name : name.substr(0, dot)) + "-cajanegra.log";
        f = _fsopen((g_dir + name).c_str(), "w", _SH_DENYNO);
    }
    if (!f) return;
    uint64_t t = nowMs();
    if (at) std::fprintf(f, "%llu %u %s %.2f %.2f %.2f %.2f\n", (unsigned long long)t, id, what, at[0], at[1], at[2], extra);
    else std::fprintf(f, "%llu %u %s %.2f\n", (unsigned long long)t, id, what, extra);
    std::fflush(f);
}

namespace wsync { bool apply(uint16_t id, Remote& rm, uint64_t now); }  // weaponsync.h

void applyWeapon(uint16_t id, Remote& rm) {
    if (wsync::apply(id, rm, nowMs())) return;  // weapon_give: given, drawn and put away there
    if (rm.weapon == rm.weaponTried) return;
    rm.weaponTried = rm.weapon;
    bool ok = guardedSetWeapon(rm.ped, rm.weapon);
    logf("player %u (%s): weapon 0x%016llX%s, put in hand: %s", id, rm.name.c_str(), (unsigned long long)rm.weapon,
         rm.aiming ? " (aiming)" : "", ok ? "asked" : "crashed (guarded)");
}

// At most one creation per frame: spawnPed waits a few frames itself.
namespace csync { void tame(uint16_t id, Remote& rm); }  // combatsync.h

// An object a server script made (CreateObject): made once at its pose (spawnObject), turned, frozen; it never moves.
bool trySpawnObject(uint16_t id, Remote& rm, uint64_t now) {
    SpawnJob got;
    if (!spawnResult(id, rm, got)) {
        if (now < rm.nextSpawnTry || g_job.state || !rm.haveInfo || !rm.model) return false;
        Pose p;
        if (!poseAt(rm, renderTime(rm, now), p)) return false;
        askSpawn(id, rm, false, rm.model, p.pos, p.heading, false, now);
        g_job.object = true;
        setState(id, rm, "creating", now);
        return true;
    }
    if (!got.ok || !got.out.valid()) {
        ++rm.spawnFails;
        rm.nextSpawnTry = got.done + (rm.spawnFails >= 4 ? 30000 : 5000);
        logf("object %u: spawnObject 0x%016llX failed (try %d)", id, (unsigned long long)got.model, rm.spawnFails);
        setState(id, rm, "failed", got.done);
        return true;
    }
    rm.ped = got.out;
    rm.spawned = true;
    rm.spawnedModel = got.model;
    rm.spawnFails = 0;
    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(rm.ped, TRUE, TRUE);
    ENTITY::SET_ENTITY_HEADING(rm.ped, got.heading);
    vh::invoke<void>(0x294E68AB82610485ull, rm.ped, TRUE);  // FREEZE_ENTITY_POSITION
    setState(id, rm, "made", got.done);
    logf("object %u: 0x%016llX made in %llu ms", id, (unsigned long long)got.model, (unsigned long long)(got.done - got.asked));
    return true;
}

bool trySpawn(uint16_t id, Remote& rm, uint64_t now) {
    if (rm.spawned) return false;
    if (rm.kind == ENTITY_VEHICLE) return now >= rm.nextSpawnTry || g_job.id == id ? trySpawnVehicle(id, rm, now) : false;
    if (rm.kind == ENTITY_OBJECT) return trySpawnObject(id, rm, now);
    // A player's copy, and a person's (a population host's, or one a server script made): made the same way.
    if (rm.kind != ENTITY_PLAYER && rm.kind != ENTITY_PED) return false;
    SpawnJob got;
    if (!spawnResult(id, rm, got)) {
        if (now < rm.nextSpawnTry || g_job.state) return false;  // one being made: one at a time
        // Wait up to 2 s for the name and model; then go with ours.
        if (!rm.haveInfo && now - rm.firstSeen < 2000) return false;
        Pose p;
        if (!poseAt(rm, renderTime(rm, now), p)) return false;
        // Their own model (Jason, Lucia, a skin...) unless it already failed this session; then ours.
        uint64_t model = (rm.model && !badModel(rm.model)) ? rm.model : g_cfg.model;
        setState(id, rm, "creating", now);
        askSpawn(id, rm, false, model, p.pos, p.heading, false, now);
        return true;
    }
    now = got.asked;
    uint64_t model = got.model;
    Ped ped = got.out;
    BOOL ok = got.ok;
    uint64_t after = got.done;
    float asked[3] = {got.pos.x, got.pos.y, got.pos.z};
    if (!ok || !ped.valid()) {
        ++rm.spawnFails;
        if (model != g_cfg.model && !badModel(model)) {
            g_badModels.push_back(model);
            logf("model 0x%016llX can't be made here (%llu ms): players with it show as 0x%016llX", (unsigned long long)model,
                 (unsigned long long)(after - now), (unsigned long long)g_cfg.model);
            return true;  // the fallback model on the next frame
        }
        rm.nextSpawnTry = after + 3000;
        logf("player %u (%s): spawnPed 0x%016llX refused (try %d), again in 3 s", id, rm.name.c_str(),
             (unsigned long long)model, rm.spawnFails);
        return true;
    }
    rm.ped = ped;
    rm.spawned = true;
    rm.spawnedModel = model;
    rm.follow.standing = false;
    rm.follow.lastTask = 0;
    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(ped, TRUE, TRUE);
    ENTITY::SET_ENTITY_INVINCIBLE(ped, TRUE);
    PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(ped, TRUE);
    if (!g_cfg.ragdoll) {
        // Running into the copy with the keyboard crashed the game (0xc0000005, 8 of 11 runs with it 2 m away,
        // 0 of 2 without it near): no ragdoll for remote peds.
        PED::SET_PED_CAN_RAGDOLL(ped, FALSE);
        PED::SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT(ped, FALSE);
    }
    // A created ped is not always drawn: gta6-coop had to make it visible and opaque itself.
    ENTITY::SET_ENTITY_VISIBLE(ped, TRUE);
    ENTITY::SET_ENTITY_ALPHA(ped, 255, FALSE);
    csync::tame(id, rm);  // copy_target: can be aimed at, and hurt while the server's PvP is on
    Vector3 at = ENTITY::GET_ENTITY_COORDS(ped, FALSE);
    logf("player %u (%s): ped 0x%016llX created in %llu ms at %.1f %.1f %.1f (asked %.1f %.1f %.1f), visible %d", id,
         rm.name.c_str(), (unsigned long long)model, (unsigned long long)(after - now), at.x, at.y, at.z, asked[0], asked[1], asked[2],
         (int)ENTITY::IS_ENTITY_VISIBLE(ped));
    setState(id, rm, "made", after);
    return true;
}

// The jump test: ways of making a ped jump, tried in turn (this build's TASK_JUMP has no documented
// arguments; in GTA V it was ped, usePlayerLaunchForce, doSuperJump, useFullSuperJumpForce).
// Ways 0-3 (TASK_JUMP) did nothing in the first test (0 of 6); 4 and 5 are tried now.
constexpr int kJumpWayCount = 16;
const char* kJumpWays[kJumpWayCount] = {"TASK_JUMP(ped,0)", "TASK_JUMP(ped,1)", "clear tasks + TASK_JUMP(ped,0)",
                                        "clear tasks + TASK_JUMP(ped,1,0,0)", "push up (SET_ENTITY_VELOCITY z 5.5)",
                                        "follow the sender's height (coords each frame)", "TASK_CLIMB(ped,0)",
                                        "_TASK_JUMP_2(ped, point ahead)", "_TASK_JUMP_2 + follow the height",
                                        "TASK_CLIMB + follow the height", "10", "11", "12", "13", "14",
                                        "move rate 1 + TASK_JUMP(ped,0), no clearing, hold jump_hold_ms"};
struct JumpStats { int tried = 0, jumped = 0, anim = 0; } g_jumps[kJumpWayCount];
uint32_t g_jumpTurn = 0;

void doJump(Ped ped, int way, const Pose& p) {
    if (way == 4) {
        vh::invoke<void>(0x91692E90E3664484ull, ped, vec(p.vel[0], p.vel[1], 5.5f));  // SET_ENTITY_VELOCITY
        return;
    }
    if (way == 5) return;  // drive() places it on the sender's arc while the jump lasts
    if (way == 6 || way == 9) {
        TASK::CLEAR_PED_TASKS(ped, FALSE, FALSE);
        TASK::TASK_CLIMB(ped, FALSE);
        return;
    }
    if (way == 7 || way == 8) {
        Vector3 to = vec(p.pos[0] + p.vel[0] * 0.8f, p.pos[1] + p.vel[1] * 0.8f, p.pos[2]);
        TASK::CLEAR_PED_TASKS(ped, FALSE, FALSE);
        TASK::_TASK_JUMP_2(ped, to, Entity{});
        return;
    }
    if (way >= 2) TASK::CLEAR_PED_TASKS_IMMEDIATELY(ped, FALSE, FALSE);
    if (way == 3) vh::invoke<void>(0xFB1F984EF51BF79Eull, ped, TRUE, FALSE, FALSE);
    else TASK::TASK_JUMP(ped, way == 1 || way == 3 ? TRUE : FALSE);
}

std::string jumpSummary() {
    std::string s;
    char b[48];
    for (int i = 0; i < kJumpWayCount; ++i) {
        if (!g_jumps[i].tried) continue;
        snprintf(b, sizeof b, " way%d anim %d rose %d of %d", i, g_jumps[i].anim, g_jumps[i].jumped, g_jumps[i].tried);
        s += b;
    }
    return s;
}

// How far the mirror's ped is from where it should be, its heading and gait against ours (as they
// were `mirror_delay_ms` ago); every 10 s a line in the log. This is the number to improve.
void mirrorMeasure(const Remote& rm, const Pose& want, float err, uint64_t now) {
    float h = ENTITY::GET_ENTITY_HEADING(rm.ped);
    float dh = std::fabs(std::fmod((h - want.heading) * 57.29578f + 540.0f, 360.0f) - 180.0f);  // radians in this build
    int gotGait = stateFlags(rm.ped) & GAIT_MASK, wantGait = want.flags & GAIT_MASK;
    bool gaitOk = gotGait == wantGait;
    float sp = std::sqrt(want.vel[0] * want.vel[0] + want.vel[1] * want.vel[1]);
    double lag = 0;
    // The ped's speed from its own positions (no GET_ENTITY_SPEED on it: one suspect of a crash).
    static float lastXY[2] = {0, 0};
    static uint64_t lastT = 0;
    Vector3 here = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
    float pedSpeed = 0.f;
    if (lastT && now > lastT && now - lastT < 500)
        pedSpeed = std::hypot(here.x - lastXY[0], here.y - lastXY[1]) / ((now - lastT) / 1000.0f);
    lastXY[0] = here.x;
    lastXY[1] = here.y;
    lastT = now;
    // The ped's gait from its speed, smoothed over ~0.3 s (one frame's step is noisy).
    static float smooth = 0.f;
    static uint64_t smoothAt = 0;
    int speedGait = -1;
    if (lastT == now && smoothAt && now - smoothAt < 500) {
        float a = std::fmin((now - smoothAt) / 300.0f, 1.0f);
        smooth += (pedSpeed - smooth) * a;
        speedGait = smooth < 0.4f ? 0 : (smooth < 2.4f ? 1 : (smooth < 4.4f ? 2 : 3));
    }
    smoothAt = now;
    if (sp > 1.0f) {
        Vector3 c = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
        lag = ((c.x - want.pos[0]) * want.vel[0] + (c.y - want.pos[1]) * want.vel[1]) / sp;
    }
    for (MirrorStats* m : {&g_mstats, &g_mtotal}) {
        if (!m->since) m->since = now;
        ++m->n;
        m->errSum += err;
        if (err > m->errMax) m->errMax = err;
        m->headSum += dh;
        if (gaitOk) ++m->gaitMatch;
        ++m->gm[wantGait][gotGait];
        if (speedGait >= 0) {
            // Rows by the pose's own speed (same bins): the sender's flags are no measure, its speed under
            // "run" is 27 % walk, 22 % run and 47 % sprint by these bins (turns, the gait's own range).
            int wantSpeedGait = sp < 0.4f ? 0 : (sp < 2.4f ? 1 : (sp < 4.4f ? 2 : 3));
            ++m->gs[wantSpeedGait][speedGait];
            if (std::abs(speedGait - wantSpeedGait) <= (wantSpeedGait >= 2 ? 1 : 0)) ++m->gaitSpeedMatch;
        }
        if (sp > 1.0f) {
            m->lagSum += lag;
            ++m->lagN;
            m->speedSum += pedSpeed;
            m->wantSpeedSum += sp;
        }
    }
}

// Every 10 s, the mirror's numbers: on foot, and in a vehicle.
std::string g_mirrorLine = "mirror: waiting for 10 s of data";

void mirrorReport(uint64_t now) {
    MirrorStats& m = g_mstats;
    if (!g_cfg.mirror && !g_cfg.observe) return;
    if (!m.since) m.since = now;
    if (now - m.since < 10000) return;
    char line[200];
    snprintf(line, sizeof line, "mirror (10 s): off avg %.2f m max %.2f m | gait %d%% | car same seat %d%%, car off %.2f m",
             m.n ? m.errSum / m.n : 0.0, m.errMax, m.n ? m.gaitMatch * 100 / m.n : 0,
             m.vehFrames ? m.vehMatch * 100 / m.vehFrames : 0, m.carN ? m.carErrSum / m.carN : 0.0);
    g_mirrorLine = line;
    if (m.n)
        logf("mirror: %d frames | position off avg %.2f m, max %.2f m | heading off avg %.0f deg | gait matches %d%% | placed %d times | jumps%s",
             m.n, m.errSum / m.n, m.errMax, m.headSum / m.n, m.gaitMatch * 100 / m.n, m.placed, jumpSummary().c_str());
    if (m.vehFrames || m.carN)
        logf("mirror: in a vehicle %d ticks, mirror in its copy's same seat %d%% | its car off avg %.2f m, max %.2f m (%d frames)",
             m.vehFrames, m.vehFrames ? m.vehMatch * 100 / m.vehFrames : 0, m.carN ? m.carErrSum / m.carN : 0.0,
             m.carErrMax, m.carN);
    m = MirrorStats{};
    m.since = now;
}


uint64_t currentWeapon(Ped me);
void pushNode(uint16_t net, uint8_t node, const std::vector<uint8_t>& data);
void pushControls(uint16_t net, const std::vector<uint8_t>& data);
void pushEvent(uint8_t event, const std::vector<uint8_t>& data, uint64_t now);
}  // namespace
#include "animsync.h"
namespace {

#include "pendingguard.h"
#include "vehsync.h"
#include "weaponsync.h"
#include "outfitsync.h"
#include "aimsync.h"
#include "combatsync.h"
#include "blips.h"
#include "syncreport.h"

void drive(uint16_t id, Remote& rm, uint64_t now) {
    if (rm.kind == ENTITY_VEHICLE) {
        carControlsRemote(id, rm, now);
        driveVehicle(id, rm, now);
        return;
    }
    if (!ENTITY::DOES_ENTITY_EXIST(rm.ped)) {
        logf("player %u (%s): the game removed our ped; creating it again", id, rm.name.c_str());
        rm.spawned = false;
        rm.ped = Ped{};
        rm.nextSpawnTry = now + 1000;
        return;
    }
    if (csync::holdDead(id, rm)) return;  // death_sync: a dead player's copy lies where it fell
    // death_sync: a copy dead here while its player lives is made again soon (respawn_ms); a dead ped is not moved by
    // placing it, and was "placed" every frame meanwhile (41 lines at 300 m off, 12-12 11:34).
    if (g_cfg.deathSync && id != kMirrorId && rm.kind == ENTITY_PLAYER && ENTITY::IS_ENTITY_DEAD(rm.ped)) return;
    Pose p;
    if (!poseAt(rm, renderTime(rm, now), p)) return;
    if (!remoteOrdersOk(id, rm, now)) {
        // ped_guard: it would close the game with an order. Only put at its pose when far off (no part is read).
        Vector3 c = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
        if (std::hypot(p.pos[0] - c.x, p.pos[1] - c.y) > g_cfg.teleportM && !PED::IS_PED_IN_ANY_VEHICLE(rm.ped, FALSE, FALSE, FALSE)) {
            bb(id, "guard-place", p.pos);
            ENTITY::SET_ENTITY_COORDS_NO_OFFSET(rm.ped, vec(p.pos[0], p.pos[1], p.pos[2]), FALSE, FALSE, FALSE, -1.0f);
        }
        return;
    }
    applyWeapon(id, rm);
    if (boardRemote(id, rm, now)) return;  // getting in or out with the animation: left alone
    if (seatPed(id, rm, now)) return;  // in a vehicle: the vehicle carries it
    Vector3 cur = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
    if (now - rm.lastReport >= 5000) {
        rm.lastReport = now;
        Vector3 mine = ENTITY::GET_ENTITY_COORDS(PLAYER::PLAYER_PED_ID(), FALSE);
        float mx = cur.x - mine.x, my = cur.y - mine.y, mz = cur.z - mine.z;
        BOOL vis = ENTITY::IS_ENTITY_VISIBLE(rm.ped);
        logf("player %u (%s): ped at %.1f %.1f %.1f, %.1f m from us (dz %.1f), pose %.1f %.1f %.1f, visible %d", id,
             rm.name.c_str(), cur.x, cur.y, cur.z, std::sqrt(mx * mx + my * my + mz * mz), mz, p.pos[0], p.pos[1],
             p.pos[2], (int)vis);
        if (!vis) {
            ENTITY::SET_ENTITY_VISIBLE(rm.ped, TRUE);
            ENTITY::SET_ENTITY_ALPHA(rm.ped, 255, FALSE);
        }
    }
    float dx = p.pos[0] - cur.x, dy = p.pos[1] - cur.y, dz = p.pos[2] - cur.z;
    float err = std::sqrt(dx * dx + dy * dy + dz * dz);
    float speed = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
    Vector3 target = vec(p.pos[0], p.pos[1], p.pos[2]);
    if (id == kMirrorId || (g_cfg.observe && rm.kind == ENTITY_PLAYER)) mirrorMeasure(rm, p, err, now);
    rm.lastErr = err;
    if (speed > 0.5f) {
        // For the log: the error along the motion (+ the ped is behind) and across it.
        ++rm.diagMove.n;
        rm.diagMove.behindSum += (dx * p.vel[0] + dy * p.vel[1]) / speed;
        rm.diagMove.besideSum += std::fabs(dx * p.vel[1] - dy * p.vel[0]) / speed;
    }
    if (g_cfg.aheadMs > 0 && speed > 1.0f) {
        // ahead_ms: follow the pose this much later (the ped runs ~0.4 s behind what it is given); measured
        // above against the real one. For a player past its newest pose this is poseAt's extrapolation.
        Pose pf;
        uint32_t ahead = static_cast<uint32_t>(g_cfg.aheadMs);
        if (g_cfg.aheadAdapt && poseAt(rm, renderTime(rm, now) + ahead, pf)) {
            // Where the path turns between now and the point ahead, going straight to that point cuts the corner:
            // take the angle between the motion now and the motion there, and aim nearer (down to a fifth) the
            // sharper it is. Slow motion gets less ahead too.
            float v0 = std::hypot(p.vel[0], p.vel[1]), v1 = std::hypot(pf.vel[0], pf.vel[1]);
            float turn = 0;
            if (v0 > 0.5f && v1 > 0.5f) {
                float c = (p.vel[0] * pf.vel[0] + p.vel[1] * pf.vel[1]) / (v0 * v1);
                turn = std::acos(std::max(-1.0f, std::min(1.0f, c)));  // radians
            } else if (v1 <= 0.5f) {
                turn = 3.1416f;  // it stops there: no point going past where it stops
            }
            float k = std::max(0.2f, 1.0f - turn / 1.5708f);
            if (speed < 2.0f) k = std::min(k, 0.6f);
            ahead = static_cast<uint32_t>(ahead * k);
        }
        if (poseAt(rm, renderTime(rm, now) + ahead, pf) &&
            std::hypot(pf.pos[0] - p.pos[0], pf.pos[1] - p.pos[1]) < 8.0f) {
            p.pos[0] = pf.pos[0];
            p.pos[1] = pf.pos[1];
            p.vel[0] = pf.vel[0];
            p.vel[1] = pf.vel[1];
        }
    }

    // A jump: on the flag's rising edge (the sender's IS_PED_JUMPING), once a second at most.
    // Did the last jump order make the ped jump? (IS_PED_JUMPING, or it rose 30 cm) Judged within 1 s.
    if (rm.jumpVariant >= 0) {
        if (PED::IS_PED_JUMPING(rm.ped) || PED::IS_PED_CLIMBING(rm.ped)) rm.jumpAnim = true;
        if (cur.z - rm.jumpZ > 0.3f) rm.jumpSeen = true;
        if (now - rm.lastJump > 1000) {
            JumpStats& js = g_jumps[rm.jumpVariant];
            ++js.tried;
            if (rm.jumpSeen) ++js.jumped;
            if (rm.jumpAnim) ++js.anim;
            logf("jump test: way %d (%s) %s | so far:%s", rm.jumpVariant, kJumpWays[rm.jumpVariant],
                 rm.jumpAnim ? (rm.jumpSeen ? "JUMPED with the jump animation" : "jump animation, no height")
                             : (rm.jumpSeen ? "rose (no jump animation)" : "did not jump"),
                 jumpSummary().c_str());
            rm.jumpVariant = -1;
        }
    }
    // Events, when the timeline reaches the moment they happened (one too late by 2 s is dropped).
    // A jump: jump_mode=test (the default for now) tries each way in turn and the log says which works.
    uint32_t rt = renderTime(rm, now);
    bool jumpNow = false;
    while (!rm.events.empty() && tdiff(rt, rm.events.front().t) >= 0) {
        auto ev = rm.events.front();
        rm.events.pop_front();
        if (tdiff(rt, ev.t) > 2000) {
            if (ev.kind == EVENT_SHOOT) csync::shotSkipped(id, rm, SKIP_LATE);
            continue;
        }
        ++rm.eventsPlayed;
        if (ev.kind == EVENT_JUMP) jumpNow = true;
        if (ev.kind == anim::EVENT_MELEE) meleeEvent(id, rm, ev.data, now);
        if (ev.kind == EVENT_SHOOT) {
            rm.lastShot = now;
            if (ev.data.size() >= 12) {
                float at[3];
                std::memcpy(at, ev.data.data(), 12);
                rm.sync.shotT = ev.t;
                csync::shotPlay(id, rm, at, now);  // shot_sync: a bullet of 0 damage from the copy
            } else if (id != kMirrorId && rm.kind == ENTITY_PLAYER) {
                csync::shotSkipped(id, rm, SKIP_BAD);
            }
            if (id == kMirrorId || (g_cfg.observe && rm.kind == ENTITY_PLAYER)) ++g_mtotal.shotsIn;
            if (rm.shotsLogged++ < 20 && ev.data.size() >= 12) {
                float at[3];
                std::memcpy(at, ev.data.data(), 12);
                logf("player %u (%s) shoots at %.1f %.1f %.1f", id, rm.name.c_str(), at[0], at[1], at[2]);
            }
        }
        if (ev.kind == EVENT_ENTER_VEHICLE || ev.kind == EVENT_LEAVE_VEHICLE)
            logf("player %u (%s) %s a vehicle", id, rm.name.c_str(), ev.kind == EVENT_ENTER_VEHICLE ? "gets into" : "gets out of");
    }
    if (jumpNow && g_cfg.jumpMode == -2) jumpNow = false;  // jump_mode=off: remote jumps are not played at all
    if (jumpNow && now - rm.lastJump > 500 && !(p.flags & F_VEHICLE)) {
        static const int kTry[] = {6, 7, 8, 9, 5, 15};  // jump_mode=test: the candidates in turn
        int way = g_cfg.jumpMode >= 0 ? g_cfg.jumpMode : kTry[g_jumpTurn++ % 6];
        bb(id, "jump", p.pos, static_cast<float>(way));
        if (way == 15) {
            jumpWay15(id, rm);
        } else if (way >= 13) {
            // 13-14: no clearing (the copy keeps its run: 11 and 12 jumped with the animation only while running,
            // 23:52/23:56); 13 _TASK_JUMP_2 to 1 s ahead now, 14 TASK_JUMP(ped, TRUE) now.
            rm.delayedJumpAt = now;
        } else if (way >= 10) {
            // 10-12: clear now, jump order a few frames later (an order in the frame of the clearing may be lost):
            // 10 TASK_JUMP(ped, TRUE); 11 the 4-argument form; 12 _TASK_JUMP_2 to 1 s ahead. No placing over it.
            TASK::CLEAR_PED_TASKS(rm.ped, FALSE, FALSE);
            rm.delayedJumpAt = now + 60;
            rm.follow.lastIssued = 0;
        } else {
            doJump(rm.ped, way, p);
        }
        if (way == 5 && g_cfg.jumpPlace == 2) {
            TASK::CLEAR_PED_TASKS(rm.ped, FALSE, FALSE);  // no walk order under the placing
            rm.follow.lastIssued = 0;  // and a new one right after it (retask_deg would think the old one still runs)
        }
        rm.jumpVariant = way;
        rm.jumpWay = way;
        rm.jumpZ = cur.z;
        rm.jumpSeen = false;
        rm.jumpAnim = false;
        rm.lastJump = now;
        rm.follow.lastTask = now;
        rm.follow.standing = false;
    }
    if (rm.delayedJumpAt && now >= rm.delayedJumpAt) {
        rm.delayedJumpAt = 0;
        bb(id, "jump-order", p.pos, static_cast<float>(rm.jumpWay));
        if (rm.jumpWay == 10 || rm.jumpWay == 14) TASK::TASK_JUMP(rm.ped, TRUE);
        else if (rm.jumpWay == 11) vh::invoke<void>(0xFB1F984EF51BF79Eull, rm.ped, TRUE, FALSE, FALSE);
        else {
            Vector3 to = vec(p.pos[0] + p.vel[0], p.pos[1] + p.vel[1], p.pos[2]);
            TASK::_TASK_JUMP_2(rm.ped, to, Entity{});
        }
    }
    if (now - rm.lastJump < (rm.jumpWay == 15 ? static_cast<uint64_t>(g_cfg.jumpHoldMs) : 1200ull)) {  // let the jump play
        if (rm.jumpWay == 5 || rm.jumpWay == 8 || rm.jumpWay == 9) {
            // jump_place=coords: SET_ENTITY_COORDS every frame (with it the game crashed ~60 % of the runs; with
            // the copy not jumping, 0 of 3); nooffset: SET_ENTITY_COORDS_NO_OFFSET.
            if (g_cfg.jumpPlace == 1 || !g_cfg.placeOffset)  // place_offset=0: no ~1 m lift over the arc
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(rm.ped, target, FALSE, FALSE, FALSE, -1.0f);
            else
                ENTITY::SET_ENTITY_COORDS(rm.ped, target, FALSE, FALSE, FALSE, FALSE, -1.0f);
            ENTITY::SET_ENTITY_HEADING(rm.ped, p.heading);
        }
        return;
    }

    // Stances (down, ducking, climbing) and punches: while one plays, no walk order and no placing.
    if (stanceRemote(id, rm, p, now)) return;
    if (meleeRemote(id, rm, now)) return;

    // Where it is and how fast it falls (for blend: the vertical speed stays the game's).
    float zVel = 0;
    if (rm.prevZT && now > rm.prevZT) zVel = (cur.z - rm.prevZ) / (static_cast<float>(now - rm.prevZT) / 1000.0f);
    rm.prevZ = cur.z;
    rm.prevZT = now;
    if (g_cfg.noCollide) {
        // no_collide=1: we walk through remote peds (bumping into the mirror seemed to crash the game).
        Ped me = PLAYER::PLAYER_PED_ID();
        ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(rm.ped, me, TRUE);
        ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(me, rm.ped, TRUE);
    }
    follow::Params fk;
    fk.teleportM = g_cfg.teleportM;
    fk.maxRate = g_cfg.maxRate;
    fk.minRate = g_cfg.minRate;
    if (g_cfg.taskMs > 0) fk.taskEveryMs = static_cast<uint32_t>(g_cfg.taskMs);
    fk.retaskTurnDeg = g_cfg.retaskDeg;
    follow::Target tg{};
    for (int i = 0; i < 3; ++i) {
        tg.pos[i] = p.pos[i];
        tg.vel[i] = p.vel[i];
    }
    tg.heading = p.heading;
    tg.gait = p.flags & GAIT_MASK;
    {
        Pose pa;  // the path 0.7 s later, from the timeline (the mirror has 1.5 s of it; a player 0.12 s, then a guess)
        if (g_cfg.leadMs > 0 && poseAt(rm, renderTime(rm, now) + static_cast<uint32_t>(g_cfg.leadMs), pa) &&
            std::isfinite(pa.pos[0]) && std::isfinite(pa.pos[1]) && std::hypot(pa.pos[0] - p.pos[0], pa.pos[1] - p.pos[1]) < 15.0f) {
            tg.haveAhead = true;
            for (int i = 0; i < 3; ++i) tg.ahead[i] = pa.pos[i];
        }
    }
    float curA[3] = {cur.x, cur.y, cur.z}, curV[3] = {0, 0, zVel};
    follow::Step o = follow::step(g_cfg.move, fk, rm.follow, tg, curA, curV, now);
    if (o.place) {
        ++rm.diagMove.places;
        bool full = o.err > fk.teleportM || g_cfg.move == follow::SET;
        bool fromFar = o.err > fk.teleportM;
        if (fromFar && g_cfg.placeClear) {
            // place_clear: like the jump, no walk order under a placing from far (the crash's suspect)
            TASK::CLEAR_PED_TASKS(rm.ped, FALSE, FALSE);
            rm.follow.lastIssued = 0;
            bb(id, "clear-before-place");
        }
        bb(id, fromFar ? "place-far" : "place", o.placePos, o.err);
        // place_offset=0 (default): SET_ENTITY_COORDS_NO_OFFSET, at the pose's height. SET_ENTITY_COORDS lifts a ped
        // by the game's placing offset (~0.9 m: a friend running 3 m behind was placed half way three times in a
        // second and stood 1.75-1.89 m above the ground against 0.94, 21:22:33): it flew, then fell.
        if (g_cfg.placeOffset)
            ENTITY::SET_ENTITY_COORDS(rm.ped, vec(o.placePos[0], o.placePos[1], o.placePos[2]), FALSE, FALSE, FALSE, full, -1.0f);
        else
            ENTITY::SET_ENTITY_COORDS_NO_OFFSET(rm.ped, vec(o.placePos[0], o.placePos[1], o.placePos[2]), FALSE, FALSE, FALSE, -1.0f);
        if (o.err > fk.teleportM) {
            if (id == kMirrorId || g_cfg.observe) { ++g_mstats.placed; ++g_mtotal.placed; }
            logf("player %u (%s): %.1f m off, placed", id, rm.name.c_str(), o.err);
        }
    }
    if (o.heading) ENTITY::SET_ENTITY_HEADING(rm.ped, p.heading);
    {
        // Same target as aim_sync (wants + aim_extrap_ms): body faces it while standing; the weapon task aims too.
        aim::Input ain;
        aim::inputFrom(arm::normalize(rm.weapon) != 0, rm.aiming, rm.aimAt, rm.aimAtWhen, rm.shotAt, rm.shotAtWhen, ain);
        float faceAt[3];
        if (aim::resolvedAt(ain, rm.aimPrev, rm.aimPrevWhen, now, g_cfg.aimExtrapMs, faceAt)) {
            Vector3 c = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
            float want = std::atan2(-(faceAt[0] - c.x), faceAt[1] - c.y);
            float speedNow = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
            if (g_cfg.aimFace && speedNow < 0.5f) ENTITY::SET_ENTITY_HEADING(rm.ped, want < 0 ? want + 6.2831853f : want);
            if (id == kMirrorId || (g_cfg.observe && rm.kind == ENTITY_PLAYER)) {
                float d = std::fmod(std::fabs(ENTITY::GET_ENTITY_HEADING(rm.ped) - want) * 57.29578f + 720.0f, 360.0f);
                if (d > 180.0f) d = 360.0f - d;
                for (MirrorStats* m : {&g_mstats, &g_mtotal}) {
                    ++m->aimN;
                    m->aimErrSum += d;
                }
            }
        }
    }
    if (g_cfg.taskCheck && now >= rm.nextTaskCheck) {
        // task_check: is the walk order still on? (GET_SCRIPT_TASK_STATUS, GTA V's hash of the go-to task.)
        // 1: logs status changes; 2: also gives the order again when it is gone while the ped should move.
        rm.nextTaskCheck = now + 250;
        static bool first = true;
        if (first) logf("task_check: first GET_SCRIPT_TASK_STATUS call");
        int st = TASK::GET_SCRIPT_TASK_STATUS(rm.ped, 0x93399E79u, FALSE);
        if (first) logf("task_check: it returned %d", st);
        first = false;
        float sp = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
        if (g_cfg.taskCheck == 3) {
            // Which GET_IS_TASK_ACTIVE indices are on while walking, and while standing? (once each, 0-599)
            static int scans = 0;
            bool walking = sp > 1.0f, standing = sp < 0.05f;
            static uint64_t standSince = 0;
            if (!standing) standSince = now;
            if ((walking && !(scans & 1)) || (standing && now - standSince > 3000 && !(scans & 2))) {
                if (scans == 0) logf("task_check: calling GET_IS_TASK_ACTIVE 0-599");
                std::string on;
                for (int i = 0; i < 600; ++i)
                    if (TASK::GET_IS_TASK_ACTIVE(rm.ped, i)) on += " " + std::to_string(i);
                logf("task_check: %s (%.1f m/s), active tasks:%s", walking ? "walking" : "standing", sp, on.c_str());
                scans |= walking ? 1 : 2;
            }
        }
        if (st != rm.lastTaskStatus && rm.taskStatusLogs++ < 80)
            logf("player %u (%s): task status %d -> %d (moving %.1f m/s)", id, rm.name.c_str(), rm.lastTaskStatus, st, sp);
        rm.lastTaskStatus = st;
        // Walking: tasks 215 238 255 (and 267) are on; standing still: 33 46 267 (GET_IS_TASK_ACTIVE scan, 21:50).
        bool walkOn = TASK::GET_IS_TASK_ACTIVE(rm.ped, 215) || TASK::GET_IS_TASK_ACTIVE(rm.ped, 238) ||
                      TASK::GET_IS_TASK_ACTIVE(rm.ped, 255);
        bool stillOn = TASK::GET_IS_TASK_ACTIVE(rm.ped, 33) || TASK::GET_IS_TASK_ACTIVE(rm.ped, 46);
        if (g_cfg.taskCheck == 2 && sp > 0.5f && !walkOn && !stillOn && !o.task && now - rm.lastJump > 1300) {
            if (rm.taskRedo < 20) logf("player %u (%s): no walk order while moving %.1f m/s: giving it again", id, rm.name.c_str(), sp);
            ++rm.taskRedo;
            if (id == kMirrorId || g_cfg.observe) ++g_mtotal.taskRedo;
            TASK::TASK_GO_TO_COORD_ANY_MEANS(rm.ped, vec(p.pos[0], p.pos[1], p.pos[2]), 2.0f, Entity{}, FALSE, 0, g_cfg.anyMeansRange);
            rm.follow.lastIssued = 0;  // the next frame gives the real order
        }
    }
    // aim_sync: an aiming copy keeps its weapon up; its walk and stand orders become aim orders.
    bool aimHolds = aimsync::frame(id, rm, o, curA, p.pos[2], now);
    if (o.task && !aimHolds) {
        // blend_as=speed: give the walk order the speed itself (m/s, a little more while behind), in case
        // this build reads that argument as a speed; gait (default): 1 walk, 2 run, 3 sprint as in GTA V.
        float b = o.blend;
        if (g_cfg.blendAsSpeed) {
            float sp = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
            b = std::fmax(1.0f, sp * (o.behind > 0.3f ? 1.25f : 1.05f));
        }
        bb(id, "goto", o.goal, b);
        TASK::TASK_GO_TO_COORD_ANY_MEANS(rm.ped, vec(o.goal[0], o.goal[1], o.goal[2]), b, Entity{}, FALSE, 0, g_cfg.anyMeansRange);
    }
    if (o.stand && !aimHolds) {
        bb(id, "stand");
        TASK::CLEAR_PED_TASKS(rm.ped, FALSE, FALSE);
        TASK::TASK_STAND_STILL(rm.ped, -1);
    }
    if (o.moveRate > 0 && !g_cfg.noRate) {
        ++rm.diagMove.rateN;
        rm.diagMove.rateSum += o.moveRate;
        PED::SET_PED_MOVE_RATE_OVERRIDE(rm.ped, o.moveRate);
        if (g_cfg.forceGait && tg.gait) {  // force_gait=1: hold the sender's gait every frame, not the task's
            PED::SET_PED_MAX_MOVE_BLEND_RATIO(rm.ped, 3.0f);
            TASK::SET_PED_DESIRED_MOVE_BLEND_RATIO(rm.ped, static_cast<float>(tg.gait));
        }
    }
    if (o.setVel) ENTITY::SET_ENTITY_VELOCITY(rm.ped, vec(o.vel[0], o.vel[1], o.vel[2]));
}

// Name tags. The game's GET_SCREEN_COORD_FROM_WORLD_COORD never answers here, so we project from
// the rendered camera ourselves. Which component of GET_FINAL_RENDERED_CAM_ROT is the yaw and which
// the pitch, and in what unit, is not known for this build (the first guess put the tags anywhere),
// so 24 readings are tried on our own head: the one that keeps it near the middle of the screen in
// third person wins (calibration; the log says which). Until then, the GTA V reading.
struct ProjCand {
    int yawI, pitchI;
    bool rad;
    float yawSign;
    int score = 0;
};
std::vector<ProjCand> g_cands;
int g_proj = -1, g_calFrames = 0;
bool g_calDone = false;


float comp(const Vector3& v, int i) { return i == 0 ? v.x : (i == 1 ? v.y : v.z); }

// The camera's heading in radians, as the name tags read it (calibrated, else GTA V's reading).
float camYawRad() {
    Vector3 rot = CAM::GET_FINAL_RENDERED_CAM_ROT(2);
    if (g_proj >= 0 && g_proj < static_cast<int>(g_cands.size())) {
        const ProjCand& c = g_cands[g_proj];
        return comp(rot, c.yawI) * (c.rad ? 1.0f : 0.01745329252f) * c.yawSign;
    }
    return rot.z;  // radians (what calibration found in Larp 1, as worldToScreen assumes)
}

bool projectWith(const ProjCand& c, Vector3 w, Vector3 cam, Vector3 rot, float fov, float& sx, float& sy) {
    const float k = c.rad ? 1.0f : 0.01745329252f;
    float yaw = comp(rot, c.yawI) * k * c.yawSign, pitch = comp(rot, c.pitchI) * k;
    float fwd[3] = {-std::sin(yaw) * std::cos(pitch), std::cos(yaw) * std::cos(pitch), std::sin(pitch)};
    float right[3] = {std::cos(yaw), std::sin(yaw), 0.f};
    float up[3] = {right[1] * fwd[2] - right[2] * fwd[1], right[2] * fwd[0] - right[0] * fwd[2],
                   right[0] * fwd[1] - right[1] * fwd[0]};
    float d[3] = {w.x - cam.x, w.y - cam.y, w.z - cam.z};
    float zf = d[0] * fwd[0] + d[1] * fwd[1] + d[2] * fwd[2];
    if (zf < 0.2f) return false;
    float th = std::tan(fov * 0.5f * 0.01745329252f);
    float aspect = 16.f / 9.f;
    float nx = (d[0] * right[0] + d[1] * right[1] + d[2] * right[2]) / (zf * th * aspect);
    float ny = (d[0] * up[0] + d[1] * up[1] + d[2] * up[2]) / (zf * th);
    sx = 0.5f + nx * 0.5f;
    sy = 0.5f - ny * 0.5f;
    return sx >= 0.f && sx <= 1.f && sy >= 0.f && sy <= 1.f;
}

void camNow(Vector3& cam, Vector3& rot, float& fov) {
    cam = CAM::GET_FINAL_RENDERED_CAM_COORD();
    rot = CAM::GET_FINAL_RENDERED_CAM_ROT(2);
    fov = CAM::GET_FINAL_RENDERED_CAM_FOV();
    if (fov > 0.2f && fov < 3.2f) fov *= 57.2957795f;  // radians
    if (!(fov > 1.f && fov < 170.f)) fov = 50.f;
}

// One frame of calibration: our head should be near the middle (third person, on foot).
void calibrate(Ped me, uint64_t now) {
    if (g_calDone) return;
    if (g_cands.empty()) {
        for (int y = 0; y < 3; ++y)
            for (int p = 0; p < 3; ++p)
                if (p != y)
                    for (int r = 0; r < 2; ++r)
                        for (int sgn = 0; sgn < 2; ++sgn) g_cands.push_back({y, p, r == 1, sgn ? -1.f : 1.f});
    }
    Vector3 head = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    head.z += 0.6f;
    Vector3 cam, rot;
    float fov;
    camNow(cam, rot, fov);
    float dx = head.x - cam.x, dy = head.y - cam.y;
    if (dx * dx + dy * dy < 1.0f) return;  // first person or a cutscene: no use
    ++g_calFrames;
    for (auto& c : g_cands) {
        float sx, sy;
        if (projectWith(c, head, cam, rot, fov, sx, sy) && std::fabs(sx - 0.5f) < 0.15f && sy > 0.15f && sy < 0.85f) ++c.score;
    }
    static uint64_t lastLog = 0;
    if (now - lastLog > 5000) {
        lastLog = now;
        logf("tags: cam rot %.2f %.2f %.2f fov %.1f, cam %.1f %.1f %.1f, head %.1f %.1f %.1f", rot.x, rot.y, rot.z, fov,
             cam.x, cam.y, cam.z, head.x, head.y, head.z);
    }
    if (g_calFrames < 300) return;
    int best = 0;
    for (int i = 1; i < static_cast<int>(g_cands.size()); ++i)
        if (g_cands[i].score > g_cands[best].score) best = i;
    const ProjCand& b = g_cands[best];
    if (b.score < g_calFrames / 2) {
        logf("tags: no reading keeps our head in the middle (best %d of %d frames); trying again", b.score, g_calFrames);
        for (auto& c : g_cands) c.score = 0;
        g_calFrames = 0;
        return;
    }
    g_proj = best;
    g_calDone = true;
    logf("tags: calibrated: yaw = rot.%c%s, pitch = rot.%c, %s (%d of %d frames)", "xyz"[b.yawI], b.yawSign < 0 ? " (negated)" : "",
         "xyz"[b.pitchI], b.rad ? "radians" : "degrees", b.score, g_calFrames);
}

bool worldToScreen(Vector3 w, float& sx, float& sy) {
    Vector3 cam, rot;
    float fov;
    camNow(cam, rot, fov);
    static const ProjCand found{2, 0, true, 1.f};  // what calibration found in Larp 1: yaw rot.z, pitch rot.x, radians
    return projectWith(g_proj >= 0 ? g_cands[g_proj] : found, w, cam, rot, fov, sx, sy);
}

// ---- debug panel (debug_key, F11) --------------------------------------------------------------------------
bool g_debugShown = true;

void line(float& y, const char* text, uint32_t rgba = 0xFFFFFFE6u) {
    drawText(text, 0.012f, y, 0.017f, rgba, 0);
    y += 0.021f;
}

void drawDebug(Ped me, uint64_t now) {
    if (GetAsyncKeyState(g_cfg.debugKey) & 1) g_debugShown = !g_debugShown;
    if (!g_cfg.debug || !g_debugShown) return;
    int rows = 10 + static_cast<int>(g_remotes.size()) * 2;
    drawRect(0.005f, 0.04f, 0.50f, 0.021f * rows + 0.01f, 0x000000A8u);
    float y = 0.045f;
    char b[320];
    snprintf(b, sizeof b, "VI:MP debug  | %s #%d on %s | ping %d ms | clock %s | move: %s", g_cfg.name.c_str(), g_myId,
             g_cfg.server.c_str(), g_clock.rttMs, g_clock.have ? "ok" : "not synced", follow::name(g_cfg.move));
    line(y, b, 0x80FFFFFFu);
    snprintf(b, sizeof b, "reliable lane: %zu unacked, %u received | last data from the server %llu ms ago",
             g_relSend.pending.size(), g_relRecv.next - 1,
             g_lastFromServer ? (unsigned long long)(now - g_lastFromServer) : 0ull);
    line(y, b, g_relSend.pending.size() > 20 ? 0xFF8080FFu : 0xFFFFFFE6u);
    snprintf(b, sizeof b, "me: %s | weapon 0x%llX%s | health %d | my cars %zu", flagText(g_lastLocalFlags).c_str(),
             (unsigned long long)(g_sentWeapon & ~(1ull << 63)), (g_sentWeapon >> 63) ? " aiming" : "",
             g_sentHealth == INT32_MIN ? -1 : static_cast<int16_t>(g_sentHealth & 0xFFFF), g_myVehicles.size());
    line(y, b);
    snprintf(b, sizeof b, "etiquetas: %s", g_calDone ? "calibradas" : ("calibrando " + std::to_string(g_calFrames) + "/300 (camina en 3a persona)").c_str());
    line(y, b);
    snprintf(b, sizeof b, "jumps:%s", jumpSummary().c_str());
    line(y, b);
    {
        std::string who;
        for (auto& [id, range] : g_voice.speakers())
            if (g_voice.talking(id, now)) {
                auto f = g_remotes.find(id);
                who += " " + (f != g_remotes.end() ? f->second.name : "#" + std::to_string(id));
            }
        const voice::Scripted& sc = voice::scripted();
        snprintf(b, sizeof b, "voice: %s | mic %.3f | sent %u, played %u, made up %u | %s | talking:%s",
                 !g_voiceOn ? "off" : (g_voice.selfTalking(now) ? "TALKING" : "quiet"), g_voice.micLevel.load(),
                 g_voice.framesSent.load(), g_voice.framesPlayed.load(), g_voice.framesLost.load(),
                 sc.active && sc.hasTarget ? "script route" : "proximity", who.empty() ? " -" : who.c_str());
        line(y, b, g_voice.selfTalking(now) ? 0x80FF80FFu : 0xFFFFFFE6u);
    }
    line(y, g_mirrorLine.c_str(), 0xA0FFA0FFu);
    for (auto& [id, rm] : g_remotes) {
        Pose p;
        bool have = poseAt(rm, renderTime(rm, now), p);
        int32_t age = rm.samples.empty() ? -1 : tdiff(rm.localClock ? static_cast<uint32_t>(now) : sharedNow(now), rm.samples.back().first);
        snprintf(b, sizeof b, "%u %s %s | %s | modelo 0x%llX | poses %zu (ultima hace %d ms) | error %.2f m", id,
                 rm.kind == ENTITY_VEHICLE ? "car" : "player", rm.name.c_str(), rm.state.c_str(),
                 (unsigned long long)rm.model, rm.samples.size(), age, rm.lastErr);
        line(y, b, rm.spawned ? 0xFFFFFFE6u : 0xFF8080FFu);
        snprintf(b, sizeof b, "     %s | vehicle %u seat %d | weapon 0x%llX | health %s | events %d queued, %d played",
                 have ? flagText(p.flags).c_str() : "-", rm.vehNet, rm.seat, (unsigned long long)rm.weapon,
                 rm.haveHealth ? std::to_string(rm.health).c_str() : "-", static_cast<int>(rm.events.size()), rm.eventsPlayed);
        line(y, b, 0xC0C0C0FFu);
        // In the world: where the pose says it should be (yellow +), and the ped's tag (white).
        float sx, sy;
        if (have && worldToScreen(vec(p.pos[0], p.pos[1], p.pos[2] + 0.2f), sx, sy)) drawText("+", sx, sy, 0.03f, 0xFFFF40FFu, 1);
    }
    // A tag over us: if it is not over our head, the projection is wrong.
    Vector3 head = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    head.z += g_cfg.tagHeight;
    float sx, sy;
    if (worldToScreen(head, sx, sy)) drawText("YO", sx, sy, 0.022f, 0x40FFFFFFu, 1);
}

#include "ui.h"
#include "drops.h"

// Our log to a server that keeps its players' logs (logup.h).
namespace logsend {
logup::Sender g_up;
FILE* g_read = nullptr;  // our own log, read from where it was sent up to

void hello() {
    g_up = logup::Sender{};
    if (g_cfg.logUpload) sendBlob(logup::KIND_HELLO_LOGS, {});
}

void reset() {
    g_up = logup::Sender{};
    if (g_read) fclose(g_read);
    g_read = nullptr;
}

bool onBlob(uint8_t kind, uint64_t now) {
    if (kind != logup::KIND_HELLO_LOGS) return false;
    if (!g_cfg.logUpload || g_up.asked) return true;
    reset();
    g_read = _fsopen((g_dir + g_logName).c_str(), "rb", _SH_DENYNO);
    if (!g_read) {
        logf("log: this server keeps its players' logs, but %s cannot be read: none sent", g_logName.c_str());
        return true;
    }
    g_up.start(now);
    logf("log: this server keeps its players' logs: %s is sent to it from its first line (log_upload=0: not)",
         g_logName.c_str());
    return true;
}

void step(uint64_t now) {
    if (!g_up.asked || !g_read) return;
    if (g_up.wantsMore()) {
        char buf[logup::kReadAhead];
        _fseeki64(g_read, static_cast<int64_t>(g_up.readTo), SEEK_SET);
        size_t n = fread(buf, 1, sizeof buf, g_read);
        if (n) g_up.feed(buf, n);
        clearerr(g_read);  // at its end now; more is written later
    }
    // The game's own items first: pieces go only while little waits on the reliable channel.
    size_t room = g_relSend.pending.size() < 32 ? 4 : 0;
    g_up.pump(now, room, [](const std::string& piece) {
        sendBlob(logup::KIND_LOG, std::vector<uint8_t>(piece.begin(), piece.end()));
    });
}
}  // namespace logsend
#include "settings.h"
#include "voice_ui.h"

// /car [1-4 | 0x<model key>]: a car in front of us, with us at the wheel (car_command=0 turns it off). With
// players_only there is no traffic, so this is how a player gets one. Made in tick() (spawnVehicle waits frames).
// The four are models seen in the game's own vehicle pool (2026-12-10); the first one made in 263 ms in game.
const uint64_t kCarModels[] = {0xAB8A9425D879B1C4ull, 0xC90B5928E300DA7Full, 0x6CA96923A869BA29ull, 0xC6046E50D9AAB079ull};
uint64_t g_carAsk = 0;

// "/car", "/car 2", "/car 0x..." and the same without the slash (a keyboard whose / the chat missed).
// Also "CAR 2" and "car2" (ronda 2: both were typed and taken as chat).
uint64_t g_carAuto = 1;  // the model to make: 1 for "car" with nothing after it (one already loaded, if any)

bool carCommand(const std::string& raw) {
    std::string line = raw;
    for (char& c : line) c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
    size_t at = line.rfind("/car", 0) == 0 ? 4 : line.rfind("car", 0) == 0 ? 3 : 0;
    if (!g_cfg.carCommand || !at) return false;
    if (line.size() > at && line[at] != ' ' && !std::isdigit(static_cast<unsigned char>(line[at]))) return false;
    std::string arg = line.size() > at ? line.substr(at) : "";
    while (!arg.empty() && arg[0] == ' ') arg.erase(0, 1);
    uint64_t model = g_carAuto;
    if (arg.rfind("0x", 0) == 0 || arg.rfind("0X", 0) == 0) model = std::strtoull(arg.c_str(), nullptr, 16);
    else if (!arg.empty()) {
        int n = std::atoi(arg.c_str());
        if (n >= 1 && n <= static_cast<int>(sizeof kCarModels / sizeof kCarModels[0])) model = kCarModels[n - 1];
    }
    g_carAsk = model;
    return true;
}

// "car" with nothing after it: the first of /car's models and car_fallback that is already loaded in this game, else
// the first one (it is then asked for and waited for).
uint64_t pickCarModel() {
    std::vector<uint64_t> list(std::begin(kCarModels), std::end(kCarModels));
    if (g_cfg.carFallback && std::find(list.begin(), list.end(), g_cfg.carFallback) == list.end()) list.push_back(g_cfg.carFallback);
    std::string tried;
    for (uint64_t m : list) {
        bool in = false;
        if (!guardedHasModel(m, in)) break;
        char b[24];
        snprintf(b, sizeof b, " %llX:%d", (unsigned long long)m, in ? 1 : 0);
        tried += b;
        if (in) {
            logf("car command: 0x%016llX chosen: already loaded (loaded:%s)", (unsigned long long)m, tried.c_str());
            return m;
        }
    }
    logf("car command: 0x%016llX chosen: none of /car's models is loaded yet (loaded:%s)", (unsigned long long)list[0], tried.c_str());
    return list[0];
}

// spawnVehicle waits frames (2.8 and 5.5 s in game, 2026-12-10): it runs on a script fiber of its own
// so our pass (poses, the interface) goes on meanwhile (spawnWorker). tick() only says which ped asked.
Ped g_carMe;

void carStep(Ped me) {
    if (!g_carAsk || !newcars::room("/car")) return;
    uint64_t model = g_carAsk == g_carAuto ? pickCarModel() : g_carAsk;
    g_carAsk = 0;
    if (!vh::invoke<BOOL>(0xD21824F5CAB09D98ull, model)) {  // IS_MODEL_A_VEHICLE
        ui::notice("/car", "that is no vehicle model", kit::kDanger);
        return;
    }
    if (PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) {
        ui::notice("/car", "get out of this one first", kit::kDanger);
        return;
    }
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    float h = ENTITY::GET_ENTITY_HEADING(me);  // radians in this build
    Vector3 pos = vec(at.x - std::sin(h) * 4.0f, at.y + std::cos(h) * 4.0f, at.z);
    Vehicle v;
    uint64_t t0 = nowMs();
    if (!waitModel(model, "car command")) {
        ui::notice("/car", "its model did not load in 60 s", kit::kDanger);
        return;
    }
    // Where we stand now (we may have walked while it loaded).
    at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    h = ENTITY::GET_ENTITY_HEADING(me);
    pos = vec(at.x - std::sin(h) * 4.0f, at.y + std::cos(h) * 4.0f, at.z);
    BOOL ok = spawnVehicle(model, pos, h, &v);
    if (!ok || !v.valid()) {
        logf("car command: spawnVehicle 0x%016llX refused", (unsigned long long)model);
        ui::notice("/car", "the game would not make it", kit::kDanger);
        return;
    }
    newcars::made(v);
    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(v, TRUE, TRUE);
    openDoors(v, "car command");
    vh::invoke<void>(0x61E3F9C208A4F29Dull, me, v, -1);  // SET_PED_INTO_VEHICLE, driver
    logf("car command: 0x%016llX made in %llu ms, we drive it", (unsigned long long)model, (unsigned long long)(nowMs() - t0));
}

// CreateVehicle from resources (scripts.h askVehicle): made on spawnWorker's fiber too, in the order asked; the
// script's thread waits for the result (vehicleResult). Made as mission entities, as /car's: once the player
// sits in one, it is ours and goes to the others as any car of ours does (sendStage2).
struct ScriptCar {
    int ticket = 0;
    uint64_t model = 0;
    Vector3 pos{};
    float heading = 0;
    int state = 0;  // 0 asked, 1 made, -1 refused
    Vehicle out{};
};
std::deque<ScriptCar> g_scriptCars;
std::map<int, ScriptCar> g_scriptCarsDone;
int g_scriptCarTicket = 0;

int askScriptCar(uint64_t model, float x, float y, float z, float heading) {
    if (g_scriptCars.size() > 8) return 0;
    ScriptCar c;
    c.ticket = ++g_scriptCarTicket;
    c.model = model;
    c.pos = vec(x, y, z);
    c.heading = heading;
    g_scriptCars.push_back(c);
    return c.ticket;
}

int g_scriptCarMaking = 0;  // the ticket spawnVehicle is on: it left the queue but is not done

int scriptCarResult(int ticket, Entity* out) {
    auto f = g_scriptCarsDone.find(ticket);
    if (f == g_scriptCarsDone.end()) {
        if (ticket == g_scriptCarMaking) return 0;
        for (auto& c : g_scriptCars)
            if (c.ticket == ticket) return 0;
        return -1;
    }
    *out = f->second.out;
    int st = f->second.state;
    g_scriptCarsDone.erase(f);
    return st;
}

void scriptCarStep() {
    if (g_scriptCars.empty() || !newcars::room("a resource's car")) return;
    ScriptCar c = g_scriptCars.front();
    g_scriptCars.pop_front();
    g_scriptCarMaking = c.ticket;
    uint64_t t0 = nowMs();
    if (!vh::invoke<BOOL>(0xD21824F5CAB09D98ull, c.model)) {  // IS_MODEL_A_VEHICLE
        logf("script car %d: 0x%016llX is no vehicle model", c.ticket, (unsigned long long)c.model);
        c.state = -1;
    } else if (spawnVehicle(c.model, c.pos, c.heading, &c.out) && c.out.valid()) {
        newcars::made(c.out);
        ENTITY::SET_ENTITY_AS_MISSION_ENTITY(c.out, TRUE, TRUE);
        c.state = 1;
        logf("script car %d: 0x%016llX made in %llu ms", c.ticket, (unsigned long long)c.model, (unsigned long long)(nowMs() - t0));
    } else {
        logf("script car %d: spawnVehicle 0x%016llX refused", c.ticket, (unsigned long long)c.model);
        c.state = -1;
    }
    g_scriptCarsDone[c.ticket] = c;
    g_scriptCarMaking = 0;
    while (g_scriptCarsDone.size() > 32) g_scriptCarsDone.erase(g_scriptCarsDone.begin());  // never asked for
}

// The script fiber that waits frames for the game: /car's car, the scripts' cars and the remotes' copies (spawnJobStep).
void spawnWorker() {
    while (true) {
        if (g_carAsk && g_carMe.valid()) carStep(g_carMe);
        scriptCarStep();
        spawnJobStep();
        WAIT(0);
    }
}

// ---- ents: what this game makes of the others' entities ---------------------------------------------------
// "ents" (or "/ents") in the chat: one line per remote player and car in the chat and the log, and marks in the
// world over each (its id, kind and state, where its pose says it is, drawn even when the game draws nothing
// there); "ents" again hides the marks. The F11 panel (debug=1) shows the same state per row.
bool g_entsShown = false;
uint64_t g_entsAsk = 0;

bool entsCommand(const std::string& line) {
    if (line != "ents" && line != "/ents") return false;
    g_entsAsk = 1;
    return true;
}

std::string entityLine(uint16_t id, Remote& rm, const Vector3& mine, uint64_t now) {
    Pose p;
    bool have = poseAt(rm, renderTime(rm, now), p);
    char b[256];
    float dist = -1, agl = -100;
    if (have) dist = std::sqrt((p.pos[0] - mine.x) * (p.pos[0] - mine.x) + (p.pos[1] - mine.y) * (p.pos[1] - mine.y) +
                               (p.pos[2] - mine.z) * (p.pos[2] - mine.z));
    if (rm.spawned && ENTITY::DOES_ENTITY_EXIST(rm.ped)) agl = ENTITY::GET_ENTITY_HEIGHT_ABOVE_GROUND(rm.ped, FALSE);
    long long age = rm.lastData ? static_cast<long long>(now - rm.lastData) : -1;
    if (rm.kind == ENTITY_VEHICLE)
        snprintf(b, sizeof b, "#%u car of #%u, model %llX: %s | %.0f m | off %.1f m | %s | data %lld ms ago | %s", id, rm.owner,
                 (unsigned long long)rm.model, rm.state.c_str(), dist, rm.lastErr,
                 agl > -50 ? (std::to_string(static_cast<int>(agl * 100)) + " cm above ground").c_str() : "-", age,
                 vehInfoText(id).c_str());
    else
        snprintf(b, sizeof b, "#%u %s: %s%s | %.0f m | off %.1f m | data %lld ms ago", id, rm.name.c_str(), rm.state.c_str(),
                 rm.vehNet ? (" | in car #" + std::to_string(rm.vehNet) + " seat " + std::to_string(rm.seat)).c_str() : "", dist,
                 rm.lastErr, age);
    return b;
}

std::string announceLine(Ped me) {
    if (!PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) return "me #" + std::to_string(g_myId) + ": on foot";
    Vehicle v = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
    for (auto& [local, mv] : g_myVehicles)
        if (mv.veh == v) {
            char b[320];
            snprintf(b, sizeof b, "me #%d: in my car %s, model %llX%s | %s", g_myId,
                     mv.net ? ("#" + std::to_string(mv.net) + " (announced)").c_str() : "(no id from the server yet)",
                     (unsigned long long)mv.model, mv.handed ? ", handed to us" : "", mv.net ? vehInfoText(mv.net).c_str() : "-");
            return b;
        }
    return "me #" + std::to_string(g_myId) + ": in a car not announced (not ours yet)";
}

void entsStep(Ped me, uint64_t now) {
    if (!me.valid()) return;
    Vector3 mine = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    if (g_entsAsk) {
        g_entsAsk = 0;
        g_entsShown = !g_entsShown;
        std::vector<std::string> lines{announceLine(me)};
        for (auto& [local, mv] : g_myVehicles)
            if (mv.net)
                lines.push_back("my car #" + std::to_string(mv.net) + (mv.handed ? " (handed to us)" : "") + ": " +
                                vehInfoText(mv.net) + (g_srvVehicles ? "" : " | this server keeps owners fixed"));
        for (auto& [id, rm] : g_remotes)
            if (id != kMirrorId) lines.push_back(entityLine(id, rm, mine, now));
        if (lines.size() == 1) lines.push_back("no remote players or cars");
        for (auto& l : lines) {
            logf("ents: %s", l.c_str());
            kit::chatLine("ents", l, kit::kSun);
        }
        kit::chatLine("ents", g_entsShown ? "marks over remote players and cars on (ents again: off)" : "marks off", kit::kSun);
    }
    if (!g_entsShown) return;
    for (auto& [id, rm] : g_remotes) {
        if (id == kMirrorId) continue;
        Pose p;
        if (!poseAt(rm, renderTime(rm, now), p)) continue;
        float sx, sy;
        bool car = rm.kind == ENTITY_VEHICLE;
        char b[96];
        snprintf(b, sizeof b, "%s #%u: %s", car ? "CAR" : rm.name.c_str(), id, rm.state.c_str());
        uint32_t col = rm.state == "made" ? 0x80FF80FFu : rm.state.rfind("hidden", 0) == 0 || rm.state.rfind("failed", 0) == 0 ? 0xFF8080FFu : 0xFFFF40FFu;
        if (worldToScreen(vec(p.pos[0], p.pos[1], p.pos[2] + (car ? 1.6f : 1.2f)), sx, sy)) drawText(b, sx, sy, 0.02f, col, 1);
        if (worldToScreen(vec(p.pos[0], p.pos[1], p.pos[2]), sx, sy)) drawText("+", sx, sy, 0.03f, col, 1);
    }
}

// ---- the log, once a second: us, each remote, the network; and pauses of our own thread ---------------------
// "me:" what we send (where, how fast, gait, car and seat); "ent N:" each remote player (cars: "car N:" in
// driveVehicle): off its pose, height above our ground, the speed it was sent at and the one we show, its gait,
// frames past its newest pose (the buffer ran dry), how old its newest data is; "net:" datagrams each way, the
// reliable lane, ping and clock. Quiet ones (still, near, nothing missing) every 10 s instead.
uint64_t g_diagLast = 0, g_meLast = 0;
float g_mePrev[3] = {};
uint32_t g_resentSeen = 0;

// "moving: 1.20 m behind, 0.30 m beside, placed 2, rate 1.35": where a moving copy is against its pose this second.
std::string moveText(const Remote::MoveStats& m) {
    if (!m.n) return "";
    char b[160];
    std::snprintf(b, sizeof b, " | moving: %.2f m behind, %.2f m beside, placed %d, rate %.2f", m.behindSum / m.n,
                  m.besideSum / m.n, m.places, m.rateN ? m.rateSum / m.rateN : 0.0);
    return b;
}

void diagFrame(Ped me, uint64_t now) {
    for (auto& [id, rm] : g_remotes) {
        if (id == kMirrorId || !rm.spawned || rm.samples.empty()) continue;
        ++rm.diagFrames;
        rm.diagErrSum += rm.lastErr;
        if (rm.lastErr > rm.diagErrMax) rm.diagErrMax = rm.lastErr;
        if (tdiff(renderTime(rm, now), rm.samples.back().first) > 0) ++rm.starved;
    }
    if (now - g_diagLast < 1000) return;
    float dt = g_diagLast ? (now - g_diagLast) / 1000.f : 1.f;
    g_diagLast = now;
    bool tenth = now - g_meLast >= 10000;
    if (me.valid()) {
        Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        float vx = (at.x - g_mePrev[0]) / dt, vy = (at.y - g_mePrev[1]) / dt, sp = std::sqrt(vx * vx + vy * vy);
        bool inCar = PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE);
        if (sp > 0.3f || inCar || tenth)
            logf("me: at %.1f %.1f %.1f, %.1f m/s, %s | %s", at.x, at.y, at.z, sp > 200 ? 0.f : sp, flagText(g_lastLocalFlags).c_str(),
                 announceLine(me).c_str());
        g_mePrev[0] = at.x, g_mePrev[1] = at.y, g_mePrev[2] = at.z;
    }
    for (auto& [id, rm] : g_remotes) {
        if (id == kMirrorId || rm.kind == ENTITY_VEHICLE) continue;
        Pose p;
        bool have = poseAt(rm, renderTime(rm, now), p);
        float shown = -1, agl = -1;
        if (rm.spawned && ENTITY::DOES_ENTITY_EXIST(rm.ped)) {
            Vector3 c = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
            if (rm.diagLast) shown = std::sqrt((c.x - rm.diagPrev[0]) * (c.x - rm.diagPrev[0]) + (c.y - rm.diagPrev[1]) * (c.y - rm.diagPrev[1])) / dt;
            rm.diagPrev[0] = c.x, rm.diagPrev[1] = c.y, rm.diagPrev[2] = c.z;
            rm.diagLast = now;
            agl = ENTITY::GET_ENTITY_HEIGHT_ABOVE_GROUND(rm.ped, FALSE);
        }
        float sent = have ? std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]) : 0;
        bool busy = sent > 0.3f || rm.diagErrMax > 0.5 || rm.starved || !rm.spawned || rm.vehNet;
        if (busy || tenth)
            logf("ent %u (%s): %s | off %.2f m (max %.2f), %.2f m above our ground | sent %.1f m/s %s, shown %.1f m/s | "
                 "%d of %d frames past its newest pose | newest data %lld ms old, drawn %d ms behind%s%s",
                 id, rm.name.c_str(), rm.state.c_str(), rm.diagFrames ? rm.diagErrSum / rm.diagFrames : 0.0, rm.diagErrMax, agl, sent,
                 have ? flagText(p.flags).c_str() : "-", shown > 200 ? 0.f : shown, rm.starved, rm.diagFrames,
                 rm.lastData ? (long long)(now - rm.lastData) : -1LL,
                 rm.localClock ? g_cfg.mirrorDelayMs : static_cast<int>(tdiff(sharedNow(now), renderTime(rm, now))),
                 rm.vehNet ? (", in car #" + std::to_string(rm.vehNet) + " seat " + std::to_string(rm.seat)).c_str() : "",
                 moveText(rm.diagMove).c_str());
        rm.diagMove = Remote::MoveStats{};
        rm.diagFrames = rm.starved = 0;
        rm.diagErrSum = rm.diagErrMax = 0;
    }
    if (g_myId >= 0) {
        uint32_t resent = g_relSend.resent - g_resentSeen;
        g_resentSeen = g_relSend.resent;
        if (g_net.got || g_net.sent)
            logf("net: sent %u (%llu B), got %u (%llu B) | reliable: %zu waiting, %u sent again, resend after %llu ms | ping %d ms | clock %s %lld ms",
                 g_net.sent, (unsigned long long)g_net.sentBytes, g_net.got, (unsigned long long)g_net.gotBytes,
                 g_relSend.pending.size(), resent, (unsigned long long)g_relSend.resendAfter(), g_clock.rttMs, g_clock.have ? "offset" : "not synced",
                 (long long)g_clock.offset);
        g_net = {};
    }
    if (tenth) g_meLast = now;
}

// "mark <text>" in the chat: a line in the log with the time and where we are, for "the car floats" said at the
// moment it is seen.
std::string g_markAsk;
bool markCommand(const std::string& line) {
    if (line.rfind("mark", 0) != 0 && line.rfind("/mark", 0) != 0) return false;
    size_t at = line[0] == '/' ? 5 : 4;
    if (line.size() > at && line[at] != ' ') return false;
    g_markAsk = line.size() > at + 1 ? line.substr(at + 1) : "(no text)";
    return true;
}
void markStep(Ped me) {
    if (g_markAsk.empty()) return;
    Vector3 at = me.valid() ? ENTITY::GET_ENTITY_COORDS(me, FALSE) : vec(0, 0, 0);
    logf("MARK: %s | at %.1f %.1f %.1f | %zu remotes", g_markAsk.c_str(), at.x, at.y, at.z, g_remotes.size());
    kit::chatLine("mark", "noted in " + g_logName + ": " + g_markAsk, kit::kSun);
    g_markAsk.clear();
}

#include "gamescripts.h"

// A line we typed. The chat's key handler runs outside the game's script thread, where natives (PLAYER_PED_ID and
// the rest) do not work: clearworld and tasks did nothing in beta 4 for that. So the line is only queued here, and
// chatQueueStep runs it from the tick.
std::mutex g_chatQMu;
std::vector<std::string> g_chatQ;
void runChatLine(const std::string& line);
void ui::sendChat(const std::string& line) {
    std::lock_guard<std::mutex> lk(g_chatQMu);
    if (g_chatQ.size() < 32) g_chatQ.push_back(line);
}
void chatQueueStep() {
    std::vector<std::string> q;
    {
        std::lock_guard<std::mutex> lk(g_chatQMu);
        q.swap(g_chatQ);
    }
    for (auto& l : q) runChatLine(l);
}

// A chat line, on the script thread: one of our commands, else to the server (KIND_CHAT); it comes back to us with
// everyone else's copy.
void runChatLine(const std::string& line) {
    if (carCommand(line)) return;  // ours, not the server's
    if (entsCommand(line) || markCommand(line) || phone::command(line) || clearworld::command(line) || actionprobe::command(line) || gamescripts::command(line)) return;
    sendBlob(8, std::vector<uint8_t>(line.begin(), line.end()));
    logf("chat: sent %zu bytes", line.size());
}

// ---- stage 2: vehicles, weapons, health (our side) ------------------------------------------
// The weapon in our hand. This build's GET_CURRENT_PED_WEAPON takes (ped, out, int, BOOL): the
// out is a guess, so the call is guarded and the buffer roomy.
uint64_t currentWeapon(Ped me) {
    alignas(16) uint64_t out[4] = {0, 0, 0, 0};
    __try {
        vh::invoke<BOOL>(0x465FE2ABC5781BB4ull, me, reinterpret_cast<Any>(out), 0, TRUE);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return 0;
    }
    return out[0];
}

// Where we aim: 60 m along the camera.
void aimPoint(float out[3]) {
    Vector3 cam = CAM::GET_FINAL_RENDERED_CAM_COORD();
    Vector3 rot = CAM::GET_FINAL_RENDERED_CAM_ROT(2);
    float yaw = rot.z, pitch = rot.x;  // radians in this build (the tag calibration found it)
    out[0] = cam.x - std::sin(yaw) * std::cos(pitch) * 60.f;
    out[1] = cam.y + std::cos(yaw) * std::cos(pitch) * 60.f;
    out[2] = cam.z + std::sin(pitch) * 60.f;
}

void pushNode(uint16_t net, uint8_t node, const std::vector<uint8_t>& data) {
    Item it;
    it.kind = ITEM_NODE;
    it.net = net;
    it.node = node;
    it.version = ++g_nodeVersion;
    it.data = data;
    g_relSend.push(it);
}

void pushControls(uint16_t net, const std::vector<uint8_t>& data) {
    Item it;
    it.kind = ITEM_NODE;
    it.net = net;
    it.node = anim::NODE_CONTROLS;
    it.version = ++g_controlsVersion[net];
    it.data = data;
    g_relSend.push(it);
}

void pushEvent(uint8_t event, const std::vector<uint8_t>& data, uint64_t now) {
    Item it;
    it.kind = ITEM_EVENT;
    it.net = static_cast<uint16_t>(g_myId);
    it.t = sharedNow(now);
    it.event = event;
    it.data = data;
    g_relSend.push(it);
}

std::vector<uint8_t> vehicleData(uint16_t net, int seat) {
    return {static_cast<uint8_t>(net & 0xFF), static_cast<uint8_t>(net >> 8), static_cast<uint8_t>(static_cast<int8_t>(seat))};
}

void feedMirrorVehicle(uint16_t local, uint64_t model, Pose p, uint64_t now) {
    Remote& rm = g_remotes[mirrorVehNet(local)];
    if (!rm.firstSeen) {
        rm.firstSeen = now;
        rm.name = "mirror (car)";
        rm.kind = ENTITY_VEHICLE;
        rm.model = model;
        rm.haveInfo = true;
        rm.localClock = true;
        logf("mirror: a copy of our vehicle %u, %.1f %.1f m aside", local, g_cfg.mirrorVehOffset[0], g_cfg.mirrorVehOffset[1]);
    }
    p.pos[0] += g_cfg.mirrorVehOffset[0];
    p.pos[1] += g_cfg.mirrorVehOffset[1];
    pushSample(rm, static_cast<uint32_t>(now), p, 200);
    rm.lastSeen = now;
}

// 20 times a second: which vehicle we are in and our vehicles' poses, our weapon and aim, shots,
// health. Nodes go when they change; events when they happen. The mirror gets the same.
void sendStage2(Ped me, uint64_t now) {
    bool connected = g_myId >= 0;
    auto mirrorIt = g_remotes.find(kMirrorId);
    Remote* mirror = (g_cfg.mirror && mirrorIt != g_remotes.end()) ? &mirrorIt->second : nullptr;

    // Which vehicle, which seat.
    uint16_t vnet = 0, mnet = 0;
    int seat = 0;
    bool inVeh = false;
    if (PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) {
        Vehicle veh = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
        if (veh.valid()) {
            inVeh = true;
            seat = -2;
            for (int s = -1; s < 15 && seat == -2; ++s)
                if (pedInSeat(veh, s) == me) seat = s;
            if (seat == -2) seat = -1;
            bool theirs = false;
            for (auto& [net, rm] : g_remotes)
                if (rm.kind == ENTITY_VEHICLE && rm.spawned && rm.ped == veh) {
                    theirs = true;
                    mnet = net;
                    if (net < 0xFF00) vnet = net;  // a mirror's car is no network vehicle
                    break;
                }
            if (!theirs) {
                uint16_t local = 0;
                for (auto& [l, mv] : g_myVehicles)
                    if (mv.veh == veh) local = l;
                if (!local) {
                    local = g_nextLocal;
                    g_nextLocal = static_cast<uint16_t>(g_nextLocal % 250 + 1);  // the mirror uses the low 8 bits
                    MyVehicle& mv = g_myVehicles[local];
                    mv.veh = veh;
                    mv.model = vehicleModelOf(veh);
                    mv.lastNear = now;
                    // Ours now: CLEAR_AREA (a remote's copy appearing beside it, population.h) leaves mission entities be.
                    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(veh, TRUE, TRUE);
                    logf("our vehicle %u: model 0x%016llX, seat %d", local, (unsigned long long)mv.model, seat);
                    if (connected) {
                        Item c;
                        c.kind = ITEM_CLAIM;
                        c.local = local;
                        c.entityKind = ENTITY_VEHICLE;
                        g_relSend.push(c);
                    }
                }
                vnet = g_myVehicles[local].net;
                mnet = mirrorVehNet(local);
            }
        }
    }
    int32_t packed = vnet ? (static_cast<int32_t>(vnet) << 8 | static_cast<uint8_t>(static_cast<int8_t>(seat))) : 0;
    if (connected && packed != g_sentVeh) {
        int32_t old = g_sentVeh;
        pushNode(static_cast<uint16_t>(g_myId), NODE_VEHICLE, vehicleData(vnet, seat));
        if (old > 0 && (packed == 0 || (old >> 8) != vnet)) {
            uint16_t was = static_cast<uint16_t>(old >> 8);
            pushEvent(EVENT_LEAVE_VEHICLE, {static_cast<uint8_t>(was & 0xFF), static_cast<uint8_t>(was >> 8)}, now);
        }
        if (packed > 0 && (old <= 0 || (old >> 8) != vnet)) pushEvent(EVENT_ENTER_VEHICLE, vehicleData(vnet, seat), now);
        g_sentVeh = packed;
    }
    if (mirror) {
        std::vector<uint8_t> d = vehicleData(inVeh ? mnet : 0, seat);
        applyNode(*mirror, NODE_VEHICLE, d);
        if (inVeh) {
            Vehicle copy = vehicleFor(mnet);
            bool same = copy.valid() && mirror->spawned && pedInSeat(copy, seat) == mirror->ped;
            for (MirrorStats* m : {&g_mstats, &g_mtotal}) {
                ++m->vehFrames;
                if (same) ++m->vehMatch;
            }
        }
    }

    reclaimStep(now);
    // Our vehicles: their pose while near us; forgotten when gone or left 30 s behind.
    Vector3 mine = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    for (auto it = g_myVehicles.begin(); it != g_myVehicles.end();) {
        uint16_t local = it->first;
        MyVehicle& mv = it->second;
        bool exists = ENTITY::DOES_ENTITY_EXIST(mv.veh);
        Vector3 at = exists ? ENTITY::GET_ENTITY_COORDS(mv.veh, FALSE) : Vector3{};
        float ddx = at.x - mine.x, ddy = at.y - mine.y;
        if (exists && ddx * ddx + ddy * ddy < 150.f * 150.f) mv.lastNear = now;
        if (!exists || now - mv.lastNear > 30000) {
            logf("our vehicle %u: %s, released", local, exists ? "left behind" : "gone");
            if (connected && mv.net) {
                Item g;
                g.kind = ITEM_GONE;
                g.net = mv.net;
                g_relSend.push(g);
            }
            auto mr = g_remotes.find(mirrorVehNet(local));
            if (mr != g_remotes.end()) mr->second.left = true;
            it = g_myVehicles.erase(it);
            continue;
        }
        Pose vp;
        vp.pos[0] = at.x;
        vp.pos[1] = at.y;
        vp.pos[2] = at.z;
        vp.heading = ENTITY::GET_ENTITY_HEADING(mv.veh);
        Vector3 r = vh::invoke<Vector3>(0x3CD34B701F635079ull, mv.veh, 2);  // GET_ENTITY_ROTATION
        vp.rot[0] = r.x;
        vp.rot[1] = r.y;
        if (now - mv.rotSaid >= 1000 && mv.net) {
            mv.rotSaid = now;
            // On all wheels here too: is IS_VEHICLE_ON_ALL_WHEELS true for a car on its wheels in this build?
            logf("our car %u: rot sent p/r/y %.3f/%.3f/%.3f (GET_ENTITY_ROTATION z %.3f), %.2f m above the ground, on all wheels %d",
                 mv.net, r.x, r.y, vp.heading, r.z, ENTITY::GET_ENTITY_HEIGHT_ABOVE_GROUND(mv.veh, FALSE),
                 vh::invoke<BOOL>(0xD69AB11FF2A2EE6Aull, mv.veh) != 0);
        }
        if (mv.prevT && now > mv.prevT) {
            float dt = static_cast<float>(now - mv.prevT) / 1000.0f;
            for (int k = 0; k < 3; ++k) vp.vel[k] = (vp.pos[k] - mv.prev[k]) / dt;
            if (vp.vel[0] * vp.vel[0] + vp.vel[1] * vp.vel[1] > 200.f * 200.f) vp.vel[0] = vp.vel[1] = vp.vel[2] = 0;
        }
        std::memcpy(mv.prev, vp.pos, sizeof mv.prev);
        mv.prevT = now;
        if (inVeh && mv.veh == vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE)) vp.flags = F_VEHICLE;
        if (connected && mv.net) {
            if (!mv.modelSent) {
                std::vector<uint8_t> d(16, 0);
                std::memcpy(d.data(), &mv.model, 8);
                pushNode(mv.net, NODE_APPEARANCE, d);
                mv.modelSent = true;
            }
            Writer w(MOVE);
            w.put<uint16_t>(mv.net);
            w.put<uint32_t>(++g_seq);
            w.put<uint32_t>(sharedNow(now));
            w.pose(vp);
            if (g_srvVehicles) w.put<uint16_t>(mv.epoch);  // an older server does not read past the pose
            sendMsg(w);
        }
        if (g_cfg.mirror) feedMirrorVehicle(local, mv.model, vp, now);
        ++it;
    }

    // Weapon in hand, aiming.
    uint64_t weapon = wsync::sendable(me, currentWeapon(me));  // its item hash (weapon_give), 0 for none
    int player = vh::invoke<int>(0x26A8372BB81C7A4Full);                   // GET_PLAYER_INDEX
    // IS_PLAYER_FREE_AIMING, held through its drops of a frame or two (aim.h, OwnAim).
    bool aiming = false;
    if (weapon) aiming = g_ownAim.step(vh::invoke<BOOL>(0xB41E31626C906982ull, player) != 0, now);
    else g_ownAim.drop();
    uint64_t packedW = (weapon & ~(1ull << 63)) | (aiming ? 1ull << 63 : 0);
    // While aiming, the aim point goes too (21 bytes), 5 times a second: the copy turns to face it.
    static uint64_t lastAimSent = 0;
    float aimP[3] = {};
    if (aiming) aimPoint(aimP);
    bool aimDue = aiming && now - lastAimSent >= 200;
    if (connected && (packedW != g_sentWeapon || aimDue)) {
        std::vector<uint8_t> d(aiming ? 21 : 9, 0);
        std::memcpy(d.data(), &weapon, 8);
        d[8] = aiming ? 1 : 0;
        if (aiming) std::memcpy(d.data() + 9, aimP, 12);
        lastAimSent = now;
        pushNode(static_cast<uint16_t>(g_myId), NODE_WEAPON, d);
        static int logged = 0;
        if (logged++ < 20) logf("our weapon 0x%016llX%s", (unsigned long long)weapon, aiming ? " (aiming)" : "");
        g_sentWeapon = packedW;
    }
    if (mirror) {
        if (mirror->weapon != weapon) {
            ++g_mtotal.weaponChanges;
            logf("autotest: weapon now 0x%016llX", (unsigned long long)weapon);
        }
        if (aiming) ++g_mtotal.aimFrames;
        mirror->weapon = weapon;
        mirror->aiming = aiming;
        if (aiming) {
            if (mirror->aimAtWhen) {
                std::memcpy(mirror->aimPrev, mirror->aimAt, 12);
                mirror->aimPrevWhen = mirror->aimAtWhen;
            }
            std::memcpy(mirror->aimAt, aimP, 12);
            mirror->aimAtWhen = now;
        }
    }

    // Shots: where they went, at most 8 a second. Nothing is hit: the others show them.
    static bool wasShooting = false;
    bool shooting = PED::IS_PED_SHOOTING(me) != 0;
    if (shooting && !wasShooting && now - g_lastShotSent < 120 && connected) ++g_ownShots.capped;  // faster than 8 a second: not sent
    wasShooting = shooting;
    if (shooting && now - g_lastShotSent >= 120) {
        float at[3];
        aimPoint(at);
        std::vector<uint8_t> d(12);
        std::memcpy(d.data(), at, 12);
        if (connected) pushEvent(EVENT_SHOOT, d, now);
        if (connected) {
            ++g_ownShots.sent;
            ++g_ownShots.sentNew;
        }
        static uint32_t sent = 0;
        if (connected && (++sent <= 8 || (sent & (sent - 1)) == 0))
            logf("shot: ours sent, at %.1f %.1f %.1f (%u so far)", at[0], at[1], at[2], sent);
        if (mirror) mirror->events.push_back({static_cast<uint32_t>(now), EVENT_SHOOT, d});
        g_lastShotSent = now;
        ++g_mtotal.shotsOut;
    }

    syncrep::frame(now, connected);  // what we sent and drew, to the server every 5 s and to the log

    // Health, at most 4 times a second (a death or a respawn at once).
    int hp = ENTITY::GET_ENTITY_HEALTH(me);
    bool dead = ENTITY::IS_ENTITY_DEAD(me);
    int32_t packedH = (hp & 0xFFFF) | (dead ? 1 << 16 : 0);
    // Dying or coming back goes at once (it waited up to 250 ms with the rest): the others' copy falls when we do.
    bool deathChanged = (packedH >> 16) != (g_sentHealth >> 16);
    if (connected && packedH != g_sentHealth && (now - g_lastHealthSent >= 250 || deathChanged)) {
        int16_t h16 = static_cast<int16_t>(hp);
        std::vector<uint8_t> d(3);
        std::memcpy(d.data(), &h16, 2);
        d[2] = dead ? 1 : 0;
        pushNode(static_cast<uint16_t>(g_myId), NODE_HEALTH, d);
        g_sentHealth = packedH;
        g_lastHealthSent = now;
    }
    if (mirror) {
        mirror->health = static_cast<int16_t>(hp);
        mirror->dead = dead;
        mirror->haveHealth = true;
    }
}

// ---- autotest: we walk ourselves along a fixed route and the mirror is measured on each part ----
// autotest=1 (VIMP_AUTOTEST=1). Our ped gets walk orders like a remote's; jumps are the space key
// while the game's window is in front (else TASK_JUMP on us). Each part logs "autotest: part ..."
// with the mirror's numbers; at the end "autotest: done" .
struct AtPart {
    const char* name;
    uint32_t ms;
    int gait;     // 0 stand, 1 walk, 2 run, 3 sprint
    int route;    // 0 stay, 1 square, 2 zigzag, 3 out and back
    int jumps;    // spread over the part
    int keys = 0; // 1: we walk with the keyboard (W held, the camera's way), 2: W and sprint (space) held,
                  // 3: the weapon wheel (TAB held, the mouse to one side), 4: aim (Z held) and shoot (X every 0.5 s)
};
const AtPart kParts[] = {
    {"still", 6000, 0, 0, 0},          {"standing jumps", 14000, 0, 0, 4}, {"walk (square)", 22000, 1, 1, 0},
    {"run zigzag", 26000, 2, 2, 0},  {"keyboard: run and jump", 10000, 0, 0, 3, 1},
    {"sprint ida y vuelta", 22000, 3, 3, 0}, {"teclado: sprint y saltar", 8000, 0, 0, 2, 2},
    {"walk (square) again", 16000, 1, 1, 0}, {"final stand", 6000, 0, 0, 0},
};
// autotest_car=1: a parked car near the start: get in, drive 35 s, get out (route 5 get in, 6 drive, 7 get out).
const AtPart kCarParts[] = {
    {"still", 6000, 0, 0, 0}, {"enter the car", 15000, 0, 5, 0}, {"drive", 35000, 0, 6, 0},
    {"leave the car", 10000, 0, 7, 0}, {"final stand", 6000, 0, 0, 0},
};
// autotest_weapon=1: the weapon wheel to each side, then aim and shoot at the sea (larp keys: TAB, Z aim, X shoot).
const AtPart kWeaponParts[] = {
    {"still", 6000, 0, 0, 0},      {"weapon wheel", 4000, 0, 0, 0, 3}, {"aim and shoot", 8000, 0, 0, 0, 4},
    {"weapon wheel 2", 4000, 0, 0, 0, 3}, {"aim and shoot 2", 8000, 0, 0, 0, 4},
    {"weapon wheel 3", 4000, 0, 0, 0, 3}, {"aim and shoot 3", 8000, 0, 0, 0, 4}, {"final stand", 6000, 0, 0, 0},
};
// autotest_tp=1: we walk and run, and every 6 s jump 20 m ahead (START_PLAYER_TELEPORT): the copy is placed from far
// while it walks (keys 5: the teleports).
const AtPart kTpParts[] = {
    {"still", 6000, 0, 0, 0}, {"walk and jump 20 m", 40000, 1, 1, 0, 5}, {"run and jump 20 m", 40000, 2, 2, 0, 5},
    {"sprint and jump 20 m", 30000, 3, 3, 0, 5}, {"final stand", 6000, 0, 0, 0},
};
// vista=1: every part in a 40 x 40 m box north of the start, under the top camera (top_cam), north up.
// keys 6: stop and go (1.5 s standing every 4 s).
const AtPart kVistaParts[] = {
    {"still", 4000, 0, 0, 0},
    {"walk (8 m square)", 20000, 1, 1, 0},
    {"run (7 m circle)", 20000, 2, 8, 0},
    {"zigzag corriendo", 16000, 2, 9, 0},
    {"sprint ida y vuelta 18 m", 16000, 3, 10, 0},
    {"parar y partir", 20000, 2, 10, 0, 6},
    {"giros cerrados (sprint, 4 m)", 16000, 3, 11, 0},
    {"standing jumps", 12000, 0, 0, 4},
    {"running jumps (circle)", 20000, 2, 8, 4},
    {"final stand", 4000, 0, 0, 0},
};
// autotest_bump=1: we walk and run into the copy again and again (do bumps crash the game?).
const AtPart kBumpParts[] = {
    {"still", 6000, 0, 0, 0}, {"bump walking", 40000, 1, 4, 0}, {"bump running", 40000, 2, 4, 0},
    {"chocar sprint", 40000, 3, 4, 0}, {"saltar caminando", 30000, 1, 1, 8}, {"saltar corriendo", 30000, 2, 2, 8},
    {"bump and jump", 30000, 2, 4, 8}, {"final stand", 6000, 0, 0, 0},
};
const AtPart* atParts(int& n) {
    if (g_cfg.vista) {
        n = static_cast<int>(sizeof kVistaParts / sizeof kVistaParts[0]);
        return kVistaParts;
    }
    if (g_cfg.autotestTp) {
        n = static_cast<int>(sizeof kTpParts / sizeof kTpParts[0]);
        return kTpParts;
    }
    if (g_cfg.autotestWeapon) {
        n = static_cast<int>(sizeof kWeaponParts / sizeof kWeaponParts[0]);
        return kWeaponParts;
    }
    if (g_cfg.autotestCar) {
        n = static_cast<int>(sizeof kCarParts / sizeof kCarParts[0]);
        return kCarParts;
    }
    if (g_cfg.autotestBump) {
        n = static_cast<int>(sizeof kBumpParts / sizeof kBumpParts[0]);
        return kBumpParts;
    }
    n = static_cast<int>(sizeof kParts / sizeof kParts[0]);
    return kParts;
}
struct Autotest {
    int part = -1;  // -1 waiting for the world and the mirror
    uint64_t partStart = 0, lastOrder = 0, readySince = 0;
    float start[3] = {}, fwd[2] = {0, 1}, right[2] = {1, 0}, origin[3] = {};
    int wp = 0, jumpsDone = 0, localJumps = 0;
    uint64_t jumpKeyAt = 0;  // standing jump: the key goes down 1 s after the orders are cleared
    float moved = 0, last[3] = {};
    bool keyDown = false;
    WORD keyVk = 'B';  // the key keyDown lets go of
    int held = 0, wheelTurn = 0;
    uint64_t keyUpAt = 0;
    uint64_t settleUntil = 0;
    int issued0 = 0, skipped0 = 0;
    Vehicle car;            // the car of the car parts
    bool carOrdered = false;
    int rayDir = 8, rayHandle = 0, tpDone = 0;
    bool rayLogged = false;  // after a part with walk orders: we stand still this long before the next one
    MirrorStats base;
    bool done = false;
} g_at;

void atKey(bool down, WORD vk = 'B') {  // B: jump in larp's controls.ini (space is sprint)
    INPUT in{};
    in.type = INPUT_KEYBOARD;
    in.ki.wVk = vk;
    in.ki.wScan = static_cast<WORD>(MapVirtualKeyA(vk, MAPVK_VK_TO_VSC));
    in.ki.dwFlags = KEYEVENTF_SCANCODE | (down ? 0 : KEYEVENTF_KEYUP);
    SendInput(1, &in, sizeof in);
}

void atMouse(int dx, int dy) {
    INPUT in{};
    in.type = INPUT_MOUSE;
    in.mi.dx = dx;
    in.mi.dy = dy;
    in.mi.dwFlags = MOUSEEVENTF_MOVE;
    SendInput(1, &in, sizeof in);
}

bool gameInFront() {
    DWORD pid = 0;
    GetWindowThreadProcessId(GetForegroundWindow(), &pid);
    return pid == GetCurrentProcessId();
}

Vector3 atPoint(int route, int wp) {
    float f = 0, rt = 0;
    if (route == 1) {  // a 8 m square
        static const float sq[4][2] = {{8, 0}, {8, 8}, {0, 8}, {0, 0}};
        f = sq[wp % 4][0];
        rt = sq[wp % 4][1];
    } else if (route == 2) {  // zigzag: 6 m on, 4 m to a side, back the same way
        int k = wp % 12, leg = k < 6 ? k + 1 : 12 - k;
        f = 6.0f * leg;
        rt = (wp % 2 ? 4.0f : -4.0f);
    } else if (route == 3) {  // 30 m out, then back
        f = wp % 2 ? 0.0f : 30.0f;
    } else if (route == 8) {  // a circle of 7 m around (0, 8), 12 points
        float a = (wp % 12) * 0.5235988f;
        f = 8.0f + 7.0f * std::cos(a);
        rt = 7.0f * std::sin(a);
    } else if (route == 9) {  // short zigzag: 4 m on, 3 m to a side, 5 legs, back
        int k = wp % 10, leg = k < 5 ? k + 1 : 10 - k;
        f = 4.0f * leg;
        rt = (wp % 2 ? 3.0f : -3.0f);
    } else if (route == 10) {  // 18 m out and back
        f = wp % 2 ? 0.0f : 18.0f;
    } else if (route == 11) {  // tight turns: a 4 m square
        static const float sq[4][2] = {{4, 0}, {4, 4}, {0, 4}, {0, 0}};
        f = 6.0f + sq[wp % 4][0];
        rt = sq[wp % 4][1] - 2.0f;
    }
    return vec(g_at.start[0] + g_at.fwd[0] * f + g_at.right[0] * rt, g_at.start[1] + g_at.fwd[1] * f + g_at.right[1] * rt,
               g_at.start[2]);
}

void atPartReport(const AtPart& pt, uint64_t now) {
    const MirrorStats &m = g_mtotal, &b = g_at.base;
    const follow::State& mf = g_remotes[kMirrorId].follow;
    int n = m.n - b.n, lagN = m.lagN - b.lagN;
    double ws = m.wantSpeedSum - b.wantSpeedSum, ps = m.speedSum - b.speedSum;
    double err = n ? (m.errSum - b.errSum) / n : 0, lag = lagN ? (m.lagSum - b.lagSum) / lagN : 0;
    logf("autotest: part '%s' (%s, %.0f s): we moved %.0f m, jumped %d of %d | mirror off avg %.2f m (max %.2f in the run so far), "
         "along the motion %+.2f m, speed %.0f%% of ours (%.1f m/s), gait matches %d%% (by speed %d%%), placed %d | gaits by speed (asked: still/walk/run/sprint) %s | orders %d given %d held | car: our frames in it %d, mirror in the same seat %d%%, car copy off avg %.2f m | weapon: changes %d, aimed %d frames, shots ours %d mirror %d, aim facing off %.0f deg (%d frames) | jumps:%s",
         pt.name, follow::name(g_cfg.move), (now - g_at.partStart) / 1000.0, g_at.moved, g_at.localJumps, pt.jumps, err, m.errMax,
         lag, ws > 0 ? ps * 100 / ws : 0.0, lagN ? ws / lagN : 0.0, n ? (m.gaitMatch - b.gaitMatch) * 100 / n : 0, n ? (m.gaitSpeedMatch - b.gaitSpeedMatch) * 100 / n : 0, m.placed - b.placed,
         gaitMatrix(m, &b, true).c_str(), mf.issued - g_at.issued0, mf.skipped - g_at.skipped0,
         m.vehFrames - b.vehFrames, m.vehFrames > b.vehFrames ? (m.vehMatch - b.vehMatch) * 100 / (m.vehFrames - b.vehFrames) : 0,
         m.carN > b.carN ? (m.carErrSum - b.carErrSum) / (m.carN - b.carN) : 0.0, m.weaponChanges - b.weaponChanges,
         m.aimFrames - b.aimFrames, m.shotsOut - b.shotsOut, m.shotsIn - b.shotsIn,
         m.aimN > b.aimN ? (m.aimErrSum - b.aimErrSum) / (m.aimN - b.aimN) : 0.0, m.aimN - b.aimN, jumpSummary().c_str());
    g_at.issued0 = mf.issued;
    g_at.skipped0 = mf.skipped;
}

// autotest_sweep=1: look for a car to learn a vehicle model key. Points on rings of 100/200/300 m every 45 deg
// around Jason's house (-2350, -5523), each moved to the closest road node; at each, 36 sweeps of 80 m at 1 m
// height that hit vehicles only. At a hit: go beside it, press F (enter vehicle) and read the model once in.
// Each native is logged before its call. The key goes to vimp.log and vimp-car-model.txt.
struct Sweep {
    int point = -1, phase = 0, dir = 0, handle = 0, enterTries = 0;
    uint64_t until = 0;
    float hit[3] = {};
    bool nodeLogged = false, resultLogged = false;
} g_sw;

void sweepDone(const char* why) {
    logf("autotest: sweep: %s", why);
    logf("autotest: done | whole run: mirror off avg 0.00 m, max 0.00 m, along the motion +0.00 m, placed 0 | jumps:");
    g_at.done = true;
}

void sweepStep(Ped me, uint64_t now) {
    if (now < g_sw.until) return;
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    if (g_sw.point < 0) {
        g_sw.point = 0;
        g_sw.phase = 0;
        logf("autotest: sweep: starting (24 points around Jason's house)");
    }
    if (g_sw.phase == 0) {  // go to the next point
        if (g_sw.point >= 24) return sweepDone("no car found at 24 points");
        float rr = 100.0f * (1 + g_sw.point / 8), a = (g_sw.point % 8) * 0.785398f;
        Vector3 want = vec(-2350.0f + std::cos(a) * rr, -5523.0f + std::sin(a) * rr, 10.0f);
        if (g_cfg.sweepNode) {
            alignas(16) float node[8] = {};
            float hdg = 0;
            if (!g_sw.nodeLogged) logf("autotest: sweep: calling GET_CLOSEST_VEHICLE_NODE_WITH_HEADING");
            BOOL ok = PATHFIND::GET_CLOSEST_VEHICLE_NODE_WITH_HEADING(want, (Any)(uintptr_t)node, (Any)(uintptr_t)&hdg, 1, 3.0f, FALSE);
            if (!g_sw.nodeLogged) logf("autotest: sweep: it returned %d, node %.1f %.1f %.1f", ok, node[0], node[1], node[2]);
            g_sw.nodeLogged = true;
            if (ok && std::isfinite(node[0]) && std::hypot(node[0] - want.x, node[1] - want.y) < 150.0f && (node[0] != 0 || node[1] != 0))
                want = vec(node[0], node[1], node[2] + 1.0f);
        }
        logf("autotest: sweep: point %d at %.1f %.1f %.1f", g_sw.point, want.x, want.y, want.z);
        PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), want, 0.0f, TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
        g_sw.phase = 1;
        g_sw.dir = 0;
        g_sw.handle = 0;
        g_sw.until = now + 6000;  // the world loads around us
        return;
    }
    if (g_sw.phase == 1) {  // 36 sweeps, one at a time
        if (g_sw.dir >= 36) {
            ++g_sw.point;
            g_sw.phase = 0;
            return;
        }
        if (!g_sw.handle) {
            float a = g_sw.dir * 0.174533f;
            Vector3 from = vec(at.x, at.y, at.z + 0.2f), to = vec(at.x + std::cos(a) * 80.0f, at.y + std::sin(a) * 80.0f, at.z + 0.2f);
            g_sw.handle = SHAPETEST::START_SHAPE_TEST_CAPSULE(from, to, 1.0f, 2, me, 7);
            if (!g_sw.handle) ++g_sw.dir;
            return;
        }
        alignas(16) uint8_t hit[32] = {}, end[32] = {}, normal[32] = {}, ent[32] = {};
        int st = static_cast<int>(vh::invoke<uint64_t>(0xAEF704E212175383ull, g_sw.handle, (uint64_t)(uintptr_t)hit,
                                                       (uint64_t)(uintptr_t)end, (uint64_t)(uintptr_t)normal, (uint64_t)(uintptr_t)ent, 0ull));
        if (st == 1) return;
        g_sw.handle = 0;
        if (hit[0]) {
            std::memcpy(g_sw.hit, end, 12);
            logf("autotest: sweep: point %d direction %d: a vehicle at %.1f %.1f %.1f (%.0f m)", g_sw.point, g_sw.dir, g_sw.hit[0],
                 g_sw.hit[1], g_sw.hit[2], std::hypot(g_sw.hit[0] - at.x, g_sw.hit[1] - at.y));
            // Beside it, 2 m short on our side, facing it; then F.
            float dx = g_sw.hit[0] - at.x, dy = g_sw.hit[1] - at.y, d = std::hypot(dx, dy);
            Vector3 to = vec(g_sw.hit[0] - dx / d * 2.0f, g_sw.hit[1] - dy / d * 2.0f, at.z + 0.5f);
            PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), to, std::atan2(-dx, dy), TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
            g_sw.phase = 2;
            g_sw.enterTries = 0;
            g_sw.until = now + 2500;
            return;
        }
        ++g_sw.dir;
        return;
    }
    if (g_sw.phase == 2) {  // press F (larp: enter_vehicle = F, E), wait, see whether we are in
        if (PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) {
            Vehicle veh = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
            uint64_t model = veh.valid() ? modelOf(veh) : 0;
            logf("autotest: sweep: in a vehicle, model 0x%016llX, at %.1f %.1f %.1f", (unsigned long long)model, at.x, at.y, at.z);
            if (FILE* f = _fsopen((g_dir + "vimp-car-model.txt").c_str(), "a", _SH_DENYNO)) {
                std::fprintf(f, "0x%016llX %.1f %.1f %.1f\n", (unsigned long long)model, at.x, at.y, at.z);
                std::fclose(f);
            }
            if (model) {
                TASK::TASK_LEAVE_ANY_VEHICLE(me, 0, 0);
                g_sw.phase = 3;
                g_sw.until = now + 4000;
                return;
            }
        }
        if (g_sw.enterTries++ < 3) {
            if (gameInFront()) {
                atKey(true, 'F');
                g_at.keyVk = 'F';
                g_at.keyDown = true;
                g_at.keyUpAt = now + 200;
            }
            logf("autotest: sweep: pressing F (try %d)", g_sw.enterTries);
            g_sw.until = now + 4000;
            return;
        }
        logf("autotest: sweep: did not get in; next directions");
        g_sw.phase = 1;
        ++g_sw.dir;
        return;
    }
    if (g_sw.phase == 3) return sweepDone("found a car model");
}

// autotest_enter=1: /car's first model is made (we sit in it), we get out, and then get in again and again, each way
// a few times: by a task (no key) and with F (larp: enter_vehicle = F, E), the game's phone blocked or not, the
// story's script looked for once a second (as before 0.2.7) or every frame. "entertest: ..." says how each try ended;
// "seat: enter cancelled ..." has the rest. The game's window must be in front for the keys.
struct EnterWay {
    const char* name;
    int tries;
    bool key, phoneOff;
    int killMs;
    int holdMs;
};
const EnterWay kEnterWays[] = {
    {"task, story script every 1000 ms", 4, false, true, 1000, 0},
    {"F 120 ms, phone blocked, story script every 1000 ms", 6, true, true, 1000, 120},
    {"F 120 ms, phone free, story script every 1000 ms", 6, true, false, 1000, 120},
    {"F 120 ms, phone blocked, story script every frame", 6, true, true, 0, 120},
    {"task, story script every frame", 4, false, true, 0, 0},
    {"F 120 ms, phone free, story script every frame", 4, true, false, 0, 120},
    {"F held 1500 ms, phone blocked, story script every frame", 4, true, true, 0, 1500},
};
constexpr int kEnterWayCount = sizeof kEnterWays / sizeof kEnterWays[0];
struct EnterTest {
    int phase = 0, way = 0, tryN = 0;
    uint64_t until = 0, since = 0, tryAt = 0;
    int ok[kEnterWayCount] = {}, n[kEnterWayCount] = {};
    bool phoneWas = true;
} g_et;

void enterTestStep(Ped me, uint64_t now) {
    if (!g_et.since) {
        g_et.since = now;
        g_et.phoneWas = g_phoneOff;
    }
    if (now < g_et.until) return;
    bool inCar = PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE);
    switch (g_et.phase) {
    case 0:  // once the world has loaded: /car
        if (now - g_et.since < 25000) return;
        logf("entertest: starting (game window in front: %d): making a car", gameInFront() ? 1 : 0);
        g_carAsk = kCarModels[0];
        g_et.phase = 1;
        g_et.until = now + 1000;
        g_et.tryAt = now;
        return;
    case 1:  // in it (carStep puts us there): out
        if (!inCar) {
            if (now - g_et.tryAt > 90000) {
                logf("entertest: no car in 90 s; stopped");
                logf("autotest: done | whole run: mirror off avg 0.00 m, max 0.00 m, along the motion +0.00 m, placed 0 | jumps:");
                g_at.done = true;
            }
            return;
        }
        g_at.car = vh::invoke<Entity>(0xE5D157829F6B52FEull, me, FALSE);  // GET_VEHICLE_PED_IS_USING
        logf("entertest: in the car; getting out in 3 s");
        g_et.phase = 2;
        g_et.until = now + 3000;
        return;
    case 2:  // get out, then stand beside it
        if (inCar) {
            TASK::TASK_LEAVE_ANY_VEHICLE(me, 0, 0);
            g_et.until = now + 4000;
            return;
        }
        g_et.phase = 3;
        g_et.until = now + 4000;  // past seatStep's 1.5 s after getting out, and standing
        return;
    case 3: {  // the next try
        while (g_et.way < kEnterWayCount && g_et.tryN >= kEnterWays[g_et.way].tries) {
            logf("entertest: way '%s': got in %d of %d", kEnterWays[g_et.way].name, g_et.ok[g_et.way], g_et.n[g_et.way]);
            ++g_et.way;
            g_et.tryN = 0;
        }
        if (g_et.way >= kEnterWayCount) {
            g_phoneOff = g_et.phoneWas;
            std::string all;
            for (int k = 0; k < kEnterWayCount; ++k) all += " | " + std::string(kEnterWays[k].name) + ": " + std::to_string(g_et.ok[k]) + "/" + std::to_string(g_et.n[k]);
            logf("entertest: done%s", all.c_str());
            logf("autotest: done | whole run: mirror off avg 0.00 m, max 0.00 m, along the motion +0.00 m, placed 0 | jumps:");
            g_at.done = true;
            return;
        }
        if (!g_at.car.valid() || !ENTITY::DOES_ENTITY_EXIST(g_at.car)) {
            logf("entertest: the car is gone; stopped");
            g_at.done = true;
            return;
        }
        const EnterWay& w = kEnterWays[g_et.way];
        g_phoneOff = w.phoneOff;
        freeroam::setKillMs(w.killMs);
        Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE), c = ENTITY::GET_ENTITY_COORDS(g_at.car, FALSE);
        ++g_et.tryN;
        ++g_et.n[g_et.way];
        g_et.tryAt = now;
        logf("entertest: way '%s' try %d: %.1f m from the car, window in front %d", w.name, g_et.tryN,
             std::hypot(at.x - c.x, at.y - c.y), gameInFront() ? 1 : 0);
        if (!w.key) {
            TASK::TASK_ENTER_VEHICLE(me, g_at.car, 12000, -1, 1.0f, 1);
        } else if (gameInFront()) {
            atKey(true, 'F');
            g_at.keyVk = 'F';
            g_at.keyDown = true;
            g_at.keyUpAt = now + w.holdMs;
        }
        g_et.phase = 4;
        return;
    }
    case 4: {  // in, or 8 s gone
        uint64_t took = now - g_et.tryAt;
        if (!inCar && took < 8000) return;
        if (inCar) ++g_et.ok[g_et.way];
        logf("entertest: way '%s' try %d: %s after %llu ms", kEnterWays[g_et.way].name, g_et.tryN, inCar ? "IN" : "NOT in",
             (unsigned long long)took);
        if (!inCar && !kEnterWays[g_et.way].key) TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
        g_et.phase = 2;
        g_et.until = now + (inCar ? 2500 : 1000);
        return;
    }
    }
}

// top_cam=<height m>: a script camera straight above us and the copy (their midpoint), looking down, so the
// screenshots show both moving (tests only; 0 off). The camera follows each frame; its height grows with
// their distance so both stay in view.
void topCamStep(Ped me, uint64_t now) {
    static int cam = 0;
    static bool tried = false;
    static uint64_t since = 0;
    if (!since) since = now;
    if (now - since < 15000) return;  // once the world is up
    // Ways to get the script camera on screen, tried in turn until the rendered camera is the one we placed
    // (GET_FINAL_RENDERED_CAM_COORD high above us): 0 with params, as in GTA V; 1 the same and RENDER_SCRIPT_CAMS
    // again every frame; 2 CREATE_CAMERA and place it; 3 like 2 with the rotation in degrees.
    static int way = 1;  // 1 worked (00:43): 0 showed 7 s and lost the screen
    static uint64_t wayAt = 0, lastCheck = 0;
    static bool rendering = false;
    if (!cam) {
        if (tried || way > 3) return;
        tried = true;
        Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        if (way <= 1) {
            logf("top_cam: way %d: calling CREATE_CAMERA_WITH_PARAMS (DEFAULT_SCRIPTED_CAMERA)", way);
            cam = CAM::CREATE_CAMERA_WITH_PARAMS(0x019286A9u, vec(at.x, at.y, at.z + g_cfg.topCam), vec(-1.5708f, 0, 0), 60.0f, FALSE, 2);
        } else {
            logf("top_cam: way %d: calling CREATE_CAMERA (DEFAULT_SCRIPTED_CAMERA, active)", way);
            cam = CAM::CREATE_CAMERA(0x019286A9u, TRUE);
        }
        logf("top_cam: camera %d; calling SET_CAM_ACTIVE and RENDER_SCRIPT_CAMS", cam);
        if (!cam) return;
        CAM::SET_CAM_ACTIVE(cam, TRUE);
        CAM::RENDER_SCRIPT_CAMS(TRUE, FALSE, 0, TRUE, FALSE, 0);
        logf("top_cam: on, %.0f m up", g_cfg.topCam);
        wayAt = now;
    }
    if (now - lastCheck > 1000 && !g_at.done) {
        lastCheck = now;
        Vector3 me3 = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        Vector3 fc = vh::invoke<Vector3>(0x13D4BE90ACAD1FDAull);  // GET_FINAL_RENDERED_CAM_COORD
        BOOL act = CAM::IS_CAM_ACTIVE(cam), ren = CAM::IS_CAM_RENDERING(cam);
        bool now_r = fc.z - me3.z > g_cfg.topCam * 0.6f;
        if (now_r != rendering || now - wayAt < 3500)
            logf("top_cam: way %d: active %d rendering %d, final camera at %.1f %.1f %.1f (%.1f m over us)", way, act, ren, fc.x, fc.y,
                 fc.z, fc.z - me3.z);
        rendering = now_r;
        if (!rendering && now - wayAt > 3000 && way < 3) {
            logf("top_cam: way %d did not take the screen; next way", way);
            CAM::RENDER_SCRIPT_CAMS(FALSE, FALSE, 0, TRUE, FALSE, 0);
            CAM::DESTROY_CAM(cam, FALSE);
            cam = 0;
            tried = false;
            ++way;
            return;
        }
    }
    if (way == 1 && !g_at.done) CAM::RENDER_SCRIPT_CAMS(TRUE, FALSE, 0, TRUE, FALSE, 0);
    Vector3 a = ENTITY::GET_ENTITY_COORDS(me, FALSE), mid = a;
    float spread = 0;
    auto mr = g_remotes.find(kMirrorId);
    if (mr != g_remotes.end() && mr->second.spawned) {
        Vector3 b = ENTITY::GET_ENTITY_COORDS(mr->second.ped, FALSE);
        mid = vec((a.x + b.x) / 2, (a.y + b.y) / 2, (a.z + b.z) / 2);
        spread = std::hypot(a.x - b.x, a.y - b.y);
    }
    float h = g_cfg.topCam + spread * 1.5f;
    if (g_cfg.vista && g_at.part >= 0) {
        // Fixed over the test box, north up: the track drawing maps world to picture with these numbers.
        mid = vec(g_at.origin[0], g_at.origin[1] + 8.0f, g_at.origin[2]);
        h = g_cfg.topCam;
        static bool said = false;
        if (!said) {
            said = true;
            logf("top_cam: fixed at %.2f %.2f, %.1f m over %.2f, looking straight down, fov 60", mid.x, mid.y, h, mid.z);
        }
    }
    if (g_at.done) {
        logf("top_cam: off (the game's camera again)");
        CAM::RENDER_SCRIPT_CAMS(FALSE, FALSE, 0, TRUE, FALSE, 0);
        CAM::SET_CAM_ACTIVE(cam, FALSE);
        CAM::DESTROY_CAM(cam, FALSE);
        cam = 0;  // tried stays true: not made again
        return;
    }
    CAM::SET_CAM_COORD(cam, vec(mid.x, mid.y, mid.z + h), FALSE);
    CAM::SET_CAM_ROT(cam, way == 3 ? vec(-90.0f, 0, 0) : vec(-1.5708f, 0, 0), 2, FALSE);
    CAM::SET_CAM_FOV(cam, 60.0f);

    // vista: the track, 10 times a second (us, the copy and where the copy should be), and the part's name
    // for the frames' captions.
    if (!g_cfg.vista || g_at.part < 0) return;
    static FILE* track = nullptr;
    static uint64_t lastRow = 0;
    static int lastPart = -2;
    if (!track) {
        std::string name = g_logName;
        size_t dot = name.rfind('.');
        name = (dot == std::string::npos ? name : name.substr(0, dot)) + "-pista.csv";
        track = _fsopen((g_dir + name).c_str(), "w", _SH_DENYNO);
        if (track) std::fprintf(track, "t_ms,part,me_x,me_y,copy_x,copy_y,want_x,want_y,cam_x,cam_y,cam_h\n");
    }
    if (!track || now - lastRow < 100) return;
    lastRow = now;
    // The part and this row's time, for the screenshot captions: each frame then matches its track row.
    {
        lastPart = g_at.part;
        int n = 0;
        const AtPart* parts = atParts(n);
        if (FILE* f = _fsopen((g_dir + "vimp-tramo.txt").c_str(), "w", _SH_DENYNO)) {
            std::fprintf(f, "%d %s @%llu\n", g_at.part, g_at.part < n ? parts[g_at.part].name : "fin", (unsigned long long)now);
            std::fclose(f);
        }
    }
    float cx = 0, cy = 0, wx = 0, wy = 0;
    if (mr != g_remotes.end() && mr->second.spawned) {
        Vector3 b = ENTITY::GET_ENTITY_COORDS(mr->second.ped, FALSE);
        cx = b.x;
        cy = b.y;
        Pose p;
        if (poseAt(mr->second, renderTime(mr->second, now), p)) {
            wx = p.pos[0];
            wy = p.pos[1];
        }
    }
    std::fprintf(track, "%llu,%d,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.1f\n", (unsigned long long)now, g_at.part, a.x, a.y, cx, cy, wx,
                 wy, mid.x, mid.y, h);
    std::fflush(track);
}

void autotestStep(Ped me, uint64_t now) {
    if (g_at.done) return;
    if (g_at.keyDown && now >= g_at.keyUpAt) {
        atKey(false, g_at.keyVk);
        g_at.keyDown = false;
    }
    if (g_cfg.autotestEnter) return enterTestStep(me, now);
    if (g_cfg.autotestSweep) {
        static uint64_t since = 0;
        if (!since) since = now;
        if (now - since > 20000) sweepStep(me, now);  // after the world has loaded
        return;
    }
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    if (g_at.part < 0) {
        auto mr = g_remotes.find(kMirrorId);
        // mirror=0: no copy to wait for (to try the route on its own: is a crash ours or the game's?)
        bool ready = (!g_cfg.mirror || (mr != g_remotes.end() && mr->second.spawned)) && !PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE);
        if (!ready) {
            g_at.readySince = 0;
            return;
        }
        if (!g_at.readySince) {
            g_at.readySince = now;

            logf("autotest: ready (mirror %d); starting in 10 s (game window in front: %d)", g_cfg.mirror ? 1 : 0, gameInFront() ? 1 : 0);
        }
        if (g_cfg.autotestTeleport) {
            // The same open ground every run (the game saves where the last one ended). Tried each second
            // while we wait: one SET_ENTITY_COORDS right away did not take.
            static uint64_t lastTry = 0;
            static int tries = 0;
            float dx = at.x - g_cfg.autotestAt[0], dy = at.y - g_cfg.autotestAt[1];
            bool there = dx * dx + dy * dy < 3.0f * 3.0f;
            if (!there && now - lastTry >= 1000 && tries < 8) {
                lastTry = now;
                Vector3 to = vec(g_cfg.autotestAt[0], g_cfg.autotestAt[1], g_cfg.autotestAt[2]);
                if (tries % 2 == 0) {
                    ENTITY::SET_ENTITY_COORDS_NO_OFFSET(me, to, FALSE, FALSE, FALSE, -1.0f);
                    ENTITY::SET_ENTITY_HEADING(me, g_cfg.autotestAt[3]);
                } else {
                    PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), to, g_cfg.autotestAt[3], TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
                }
                logf("autotest: moving to %.1f %.1f %.1f (try %d, %s), we are %.0f m away", to.x, to.y, to.z, tries + 1,
                     tries % 2 == 0 ? "SET_ENTITY_COORDS_NO_OFFSET" : "START_PLAYER_TELEPORT", std::sqrt(dx * dx + dy * dy));
                ++tries;
                g_at.readySince = now;  // the 10 s count again from here
                return;
            }
            if (there && now - lastTry < 3000) return;  // let the ground load
        }
        if (now - g_at.readySince < 10000) return;
        g_at.start[0] = at.x;
        g_at.start[1] = at.y;
        g_at.start[2] = at.z;
        float h = g_cfg.vista ? 0.0f : ENTITY::GET_ENTITY_HEADING(me);  // radians in this build; vista: north
        g_at.fwd[0] = -std::sin(h);
        g_at.fwd[1] = std::cos(h);
        g_at.right[0] = std::cos(h);
        g_at.right[1] = std::sin(h);
        std::memcpy(g_at.origin, g_at.start, sizeof g_at.origin);
        g_at.part = 0;
        g_at.partStart = now;
        g_mtotal = MirrorStats{};  // the teleport is not part of the run
        g_at.base = g_mtotal;
        std::memcpy(g_at.last, g_at.start, sizeof g_at.last);
        logf("autotest: start at %.1f %.1f %.1f, move=%s, jump_mode=%d", at.x, at.y, at.z, follow::name(g_cfg.move), g_cfg.jumpMode);
        return;
    }
    if (g_at.settleUntil) {
        // Clearing our tasks while running, then holding keys, crashed the game (0xc0000005, always at the
        // start of a keyboard part): we stop first, then clear, then the next part begins.
        if (now < g_at.settleUntil) return;
        g_at.settleUntil = 0;
        TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
        g_at.partStart = now;
        g_at.base = g_mtotal;
        g_at.last[0] = at.x;
        g_at.last[1] = at.y;
        return;
    }
    int nParts = 0;
    const AtPart* parts = atParts(nParts);
    const AtPart& pt = parts[g_at.part];
    float mx = at.x - g_at.last[0], my = at.y - g_at.last[1];
    g_at.moved += std::sqrt(mx * mx + my * my);
    g_at.last[0] = at.x;
    g_at.last[1] = at.y;
    if (g_lastLocalFlags & F_JUMP) {
        static uint64_t lastSeen = 0;
        if (now - lastSeen > 900) ++g_at.localJumps;
        lastSeen = now;
    }
    uint64_t in = now - g_at.partStart;
    // The car parts.
    if (pt.route >= 5) {
        bool inCar = PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE);
        if (pt.route == 5 && !g_at.carOrdered) {
            // car_try: which native finds a car (logged before the call, so a crash names it).
            // GET_CLOSEST_VEHICLE crashed the game (21:51, write to 0x0).
            if (g_cfg.carTry == "pool") {
                // The vehicle pool: every loaded vehicle's model key. Check with the ped pool (Jason's key).
                int used = 0, valid = 0;
                {
                    Ped mePed = PLAYER::PLAYER_PED_ID();
                    logf("autotest: car: resolving our ped to its entity (+0xC51680)");
                    uintptr_t e = resolveEntity(&mePed);
                    logf("autotest: car: our ped entity %p", reinterpret_cast<void*>(e));
                    if (e) scanForKey(e, modelOf(mePed), "our ped");
                }
                logf("autotest: car: reading the ped pool");
                auto peds = poolModels(3, 4096, used, valid);
                logf("autotest: car: ped pool: %d used, %d read, %zu models", used, valid, peds.size());
                for (size_t i = 0; i < peds.size() && i < 6; ++i)
                    logf("autotest: car:   ped model 0x%016llX name joaat 0x%08X x%d", (unsigned long long)peds[i].key, peds[i].nameHash, peds[i].count);
                logf("autotest: car: reading the vehicle pool");
                auto vehs = poolModels(2, 8192, used, valid);
                logf("autotest: car: vehicle pool: %d used, %d read, %zu models", used, valid, vehs.size());
                FILE* f = _fsopen((g_dir + "vimp-car-model.txt").c_str(), "a", _SH_DENYNO);
                for (auto& v : vehs) {
                    logf("autotest: car:   vehicle model 0x%016llX name joaat 0x%08X x%d", (unsigned long long)v.key, v.nameHash, v.count);
                    if (f) std::fprintf(f, "0x%016llX joaat 0x%08X x%d (pool)\n", (unsigned long long)v.key, v.nameHash, v.count);
                }
                if (f) std::fclose(f);
                g_at.car = Vehicle{};
                for (auto& v : vehs) {
                    logf("autotest: car: calling IS_MODEL_A_VEHICLE 0x%016llX", (unsigned long long)v.key);
                    BOOL isVeh = vh::invoke<BOOL>(0xD21824F5CAB09D98ull, v.key);
                    logf("autotest: car: it returned %d; calling spawnVehicle", isVeh);
                    if (!isVeh) continue;
                    Vector3 pos = vec(at.x + g_at.fwd[0] * 6.0f, at.y + g_at.fwd[1] * 6.0f, at.z + 0.5f);
                    Vehicle made;
                    BOOL ok = spawnVehicle(v.key, pos, 0.0f, &made);
                    logf("autotest: car: spawnVehicle 0x%016llX: %d", (unsigned long long)v.key, ok);
                    if (ok && made.valid()) {
                        ENTITY::SET_ENTITY_AS_MISSION_ENTITY(made, TRUE, TRUE);
                        g_at.car = made;
                        break;
                    }
                }
            } else if (g_cfg.carTry == "model") {
                // A known model made 6 m ahead (players_only leaves no parked cars to take): /car's first one.
                Vector3 pos = vec(at.x + g_at.fwd[0] * 6.0f, at.y + g_at.fwd[1] * 6.0f, at.z + 0.5f);
                Vehicle made;
                BOOL ok = spawnVehicle(kCarModels[0], pos, 0.0f, &made);
                logf("autotest: car: spawnVehicle 0x%016llX: %d", (unsigned long long)kCarModels[0], ok);
                g_at.car = ok ? made : Vehicle{};
                if (g_at.car.valid()) ENTITY::SET_ENTITY_AS_MISSION_ENTITY(g_at.car, TRUE, TRUE);
            } else if (g_cfg.carTry == "ray") {
                // Capsule sweeps (3 m wide, 60 m long) in 8 directions, vehicles only (flag 2), one per frame below.
                g_at.rayDir = 0;
                g_at.rayHandle = 0;
                g_at.car = Vehicle{};
            } else if (g_cfg.carTry == "lastb") {
                logf("autotest: car: calling VI_GET_PLAYERS_LAST_VEHICLE_B");
                g_at.car = PLAYER::VI_GET_PLAYERS_LAST_VEHICLE_B();
            } else {
                logf("autotest: car: calling GET_PLAYERS_LAST_VEHICLE");
                g_at.car = PLAYER::GET_PLAYERS_LAST_VEHICLE();
            }
            logf("autotest: car: got %s", g_at.car.valid() ? "a vehicle" : "nothing");
            if (g_at.car.valid() && !ENTITY::DOES_ENTITY_EXIST(g_at.car)) g_at.car = Vehicle{};
            if (g_at.car.valid()) {
                Vector3 c = ENTITY::GET_ENTITY_COORDS(g_at.car, FALSE);
                float away = std::hypot(c.x - at.x, c.y - at.y);
                logf("autotest: car 0x%016llX at %.1f %.1f %.1f (%.0f m away), getting in",
                     (unsigned long long)vh::invoke<uint64_t>(0x6DEF2C9A2589560Cull, g_at.car), c.x, c.y, c.z, away);
                if (away > 15.0f) {
                    PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), vec(c.x + 3.0f, c.y, c.z + 0.5f), 0.0f, TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
                    logf("autotest: car: teleporting beside it");
                }
                logf("autotest: car: unlocking and TASK_ENTER_VEHICLE");
                VEHICLE::SET_VEHICLE_DOORS_LOCKED(g_at.car, 1);
                TASK::TASK_ENTER_VEHICLE(me, g_at.car, 12000, -1, 2.0f, 1);
            } else {
                logf("autotest: no car within 60 m");
            }
            g_at.carOrdered = true;
        }
        if (pt.route == 5 && g_cfg.carTry == "ray" && !g_at.car.valid() && g_at.rayDir < 8) {
            if (!g_at.rayHandle) {
                float a = g_at.rayDir * 0.785398f;
                Vector3 from = vec(at.x, at.y, at.z + 0.5f), to = vec(at.x + std::cos(a) * 60.0f, at.y + std::sin(a) * 60.0f, at.z + 0.5f);
                logf("autotest: car: calling START_SHAPE_TEST_CAPSULE, direction %d", g_at.rayDir);
                g_at.rayHandle = SHAPETEST::START_SHAPE_TEST_CAPSULE(from, to, 3.0f, g_cfg.carRayFlags, me, 7);
                logf("autotest: car: shape test handle %d", g_at.rayHandle);
                if (!g_at.rayHandle) g_at.rayDir = 8;
            } else {
                alignas(16) uint8_t hit[32] = {}, end[32] = {}, normal[32] = {}, ent[32] = {};
                if (g_at.rayDir == 0 && !g_at.rayLogged) logf("autotest: car: calling GET_SHAPE_TEST_RESULT");
                g_at.rayLogged = true;
                int st = static_cast<int>(vh::invoke<uint64_t>(0xAEF704E212175383ull, g_at.rayHandle, (uint64_t)(uintptr_t)hit,
                                                               (uint64_t)(uintptr_t)end, (uint64_t)(uintptr_t)normal, (uint64_t)(uintptr_t)ent, 0ull));
                Vehicle hv;
                std::memcpy(&hv, ent, sizeof hv);
                uint64_t e = hv.a | hv.b;
                float ep[3];
                std::memcpy(ep, end, 12);
                logf("autotest: car: direction %d: status %d, hit %d, entity 0x%llX, at %.1f %.1f %.1f", g_at.rayDir, st, hit[0],
                     (unsigned long long)e, ep[0], ep[1], ep[2]);
                if (st != 1) {  // 1: not done yet (GTA V); 2 done; 0 bad handle
                    if (hit[0] && e) {
                        Vehicle v = hv;
                        if (ENTITY::DOES_ENTITY_EXIST(v) && ENTITY::IS_ENTITY_A_VEHICLE(v)) {
                            g_at.car = v;
                            g_at.carOrdered = false;  // the block above gets in it next frame
                            g_cfg.carTry = "found";
                        }
                    }
                    ++g_at.rayDir;
                    g_at.rayHandle = 0;
                }
            }
        }
        static bool putIn = false;
        if (pt.route == 5 && g_at.car.valid() && !inCar && in > pt.ms - 1500 && !putIn) {
            PED::SET_PED_INTO_VEHICLE(me, g_at.car, -1);  // did not get in by itself: put in
            logf("autotest: put in the car (the enter task did not finish)");
            putIn = true;
        }
        if (pt.route == 6 && !g_at.carOrdered && inCar && g_at.car.valid()) {
            Vector3 to = vec(at.x + g_at.fwd[0] * 150.0f, at.y + g_at.fwd[1] * 150.0f, at.z);
            TASK::TASK_VEHICLE_DRIVE_TO_COORD(me, g_at.car, to, 14.0f, 0, 0, 786603, 4.0f, -1.0f);
            logf("autotest: driving to %.1f %.1f", to.x, to.y);
            g_at.carOrdered = true;
        }
        if (pt.route == 7 && !g_at.carOrdered && inCar) {
            TASK::TASK_LEAVE_ANY_VEHICLE(me, 0, 0);
            g_at.carOrdered = true;
        }
    }
    if (pt.keys == 6 && in % 4000 < 1500) {  // stop and go: stand 1.5 s of every 4
        if (now >= g_at.lastOrder + 250) {
            TASK::TASK_STAND_STILL(me, 300);
            g_at.lastOrder = now;
        }
        return;
    }
    // Walk orders, like a remote's: to the next point of the route.
    if (pt.gait && now >= g_at.lastOrder + 250) {
        Vector3 to = atPoint(pt.route, g_at.wp);
        if (pt.route == 4) {
            auto mr = g_remotes.find(kMirrorId);
            if (mr != g_remotes.end() && mr->second.spawned) {
                Vector3 c = ENTITY::GET_ENTITY_COORDS(mr->second.ped, FALSE);
                float ex = c.x - at.x, ey = c.y - at.y, el = std::sqrt(ex * ex + ey * ey);
                if (el > 0.1f) to = vec(c.x + ex / el * 4.0f, c.y + ey / el * 4.0f, c.z);  // through it
                static uint64_t lastNear = 0;
                if (el < 1.0f && now - lastNear > 1000) {
                    lastNear = now;
                    logf("autotest: bump: %.2f m from the copy", el);
                }
            }
        }
        float dx = to.x - at.x, dy = to.y - at.y;
        if (pt.route != 4 && dx * dx + dy * dy < 1.5f * 1.5f) to = atPoint(pt.route, ++g_at.wp);
        TASK::TASK_GO_TO_COORD_ANY_MEANS(me, to, static_cast<float>(pt.gait), Entity{}, FALSE, 0, g_cfg.anyMeansRange);
        g_at.lastOrder = now;
    }
    // Jumps, spread over the part.
    if (g_at.jumpKeyAt && now >= g_at.jumpKeyAt) {
        g_at.jumpKeyAt = 0;
        std::string on;
        for (int i = 0; i < 600; ++i)
            if (TASK::GET_IS_TASK_ACTIVE(me, i)) on += " " + std::to_string(i);
        logf("autotest: standing jump: front %d, tasks on:%s; pressing B", gameInFront() ? 1 : 0, on.c_str());
        atKey(true);
        g_at.keyVk = 'B';
        g_at.keyDown = true;
        g_at.keyUpAt = now + 120;
    }
    if (pt.jumps && g_at.jumpsDone < pt.jumps && in > static_cast<uint64_t>(g_at.jumpsDone + 1) * pt.ms / (pt.jumps + 1)) {
        ++g_at.jumpsDone;
        if (!pt.gait && gameInFront()) {
            // Standing: no orders at all for a second, then the key.
            TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
            g_at.jumpKeyAt = now + 1000;
        } else if (gameInFront()) {
            // Any order still on us (a walk order, or the last part's when this one stands) swallows the key:
            // let go of it for the jump.
            TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
            if (pt.gait) g_at.lastOrder = now + 700;
            atKey(true);
            g_at.keyVk = 'B';
            g_at.keyDown = true;
            g_at.keyUpAt = now + 120;
        } else {
            TASK::TASK_JUMP(me, FALSE);
        }
    }
    if (pt.keys && pt.keys <= 2 && !g_at.held && gameInFront()) {
        atKey(true, 'W');
        if (pt.keys == 2) atKey(true, VK_SPACE);
        g_at.held = pt.keys;
    }
    if (pt.keys == 5 && in > static_cast<uint64_t>(g_at.tpDone + 1) * 6000) {
        ++g_at.tpDone;
        float h = ENTITY::GET_ENTITY_HEADING(me) / 57.29578f;
        Vector3 to = vec(at.x - std::sin(h) * 20.0f, at.y + std::cos(h) * 20.0f, at.z + 0.5f);
        PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), to, ENTITY::GET_ENTITY_HEADING(me), TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
        logf("autotest: teleport %d, 20 m ahead", g_at.tpDone);
        g_at.lastOrder = now + 1500;  // a new walk order after the teleport lands
    }
    if (pt.keys == 3 && gameInFront()) {
        // Weapon wheel: TAB held 0.4-2.4 s with the mouse pushed one way (each wheel part another way), let go.
        static const int kDir[][2] = {{1, 0}, {0, 1}, {-1, 0}, {0, -1}};
        if (!g_at.held && in > 400) {
            atKey(true, VK_TAB);
            g_at.held = 3;
            ++g_at.wheelTurn;
        }
        if (g_at.held == 3 && in < 2400 && now >= g_at.lastOrder + 50) {
            const int* d = kDir[g_at.wheelTurn % 4];
            atMouse(d[0] * 40, d[1] * 40);
            g_at.lastOrder = now;
        }
        if (g_at.held == 3 && in >= 2400) {
            atKey(false, VK_TAB);
            g_at.held = -1;  // done for this part
        }
    }
    if (pt.keys == 4 && gameInFront()) {
        if (!g_at.held && in < 600) {
            // First look up (the sky over the sea), so no shot goes near people: mouse up in small steps.
            if (now >= g_at.lastOrder + 30) {
                atMouse(0, 60);  // larp: mouse down looks up (-60 aimed at the ground, 21:40)
                g_at.lastOrder = now;
            }
        } else if (!g_at.held) {
            atKey(true, 'Z');
            g_at.held = 4;
            g_at.lastOrder = now;
        }
        if (g_at.held == 4 && in > 1000 && in < pt.ms - 500 && now >= g_at.lastOrder + 500) {
            atKey(true, 'X');
            g_at.keyDown = true;  // let go of X in 120 ms (keyUpAt below)
            g_at.keyVk = 'X';
            g_at.keyUpAt = now + 120;
            g_at.lastOrder = now;
        }
    }
    if (in < pt.ms) return;
    if (g_at.held == 1 || g_at.held == 2) {
        atKey(false, 'W');
        if (g_at.held == 2) atKey(false, VK_SPACE);
    }
    if (g_at.held == 3) atKey(false, VK_TAB);
    if (g_at.held == 4) atKey(false, 'Z');
    g_at.held = 0;
    atPartReport(pt, now);
    if (pt.gait) {
        TASK::TASK_STAND_STILL(me, 1500);
        g_at.settleUntil = now + 1600;
    } else {
        TASK::CLEAR_PED_TASKS(me, FALSE, FALSE);
    }
    if (++g_at.part >= nParts) {
        const MirrorStats& m = g_mtotal;
        logf("autotest: done | whole run: mirror off avg %.2f m, max %.2f m, along the motion %+.2f m, placed %d, orders redone %d | jumps:%s",
             m.n ? m.errSum / m.n : 0.0, m.errMax, m.lagN ? m.lagSum / m.lagN : 0.0, m.placed, m.taskRedo, jumpSummary().c_str());
        g_at.done = true;
        return;
    }
    g_at.partStart = now;
    g_at.base = g_mtotal;
    g_at.wp = 0;
    g_at.carOrdered = false;
    g_at.tpDone = 0;
    g_at.jumpsDone = 0;
    g_at.localJumps = 0;
    g_at.moved = 0;
    // Each part from where the last one ended (vista: all from the same origin, under the camera).
    if (!g_cfg.vista) {
        g_at.start[0] = at.x;
        g_at.start[1] = at.y;
    }
}

// ---- observe: a second game measures a remote player (the real path: network, 120 ms delay) ----
// observe=1 (VIMP_OBSERVE=1): we go 6 m beside the first remote player and stay near it; its numbers
// go in the log like the mirror's ("mirror:" lines every 10 s) and "observe: summary" every 30 s.
void observeStep(Ped me, uint64_t now) {
    static uint64_t lastMove = 0, lastSum = 0;
    for (auto& [id, rm] : g_remotes) {
        if (id == kMirrorId || rm.kind != ENTITY_PLAYER || !rm.spawned) continue;
        Vector3 them = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE), mine = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        float dx = them.x - mine.x, dy = them.y - mine.y;
        if (dx * dx + dy * dy > 40.f * 40.f && now - lastMove > 3000) {
            ENTITY::SET_ENTITY_COORDS(me, vec(them.x + 6.f, them.y + 6.f, them.z), FALSE, FALSE, FALSE, TRUE, -1.0f);
            logf("observe: moved beside player %u (%s) at %.1f %.1f %.1f", id, rm.name.c_str(), them.x, them.y, them.z);
            lastMove = now;
        }
        break;
    }
    if (now - lastSum >= 30000) {
        lastSum = now;
        const MirrorStats& m = g_mtotal;
        if (m.n)
            logf("observe: summary | remote off avg %.2f m, max %.2f m, along the motion %+.2f m, speed %.0f%%, gait matches %d%% (by speed %d%%), placed %d | gaits by speed (asked: still/walk/run/sprint) %s | shots seen %d, aim facing off %.0f deg (%d frames) | jumps:%s",
                 m.errSum / m.n, m.errMax, m.lagN ? m.lagSum / m.lagN : 0.0, m.wantSpeedSum > 0 ? m.speedSum * 100 / m.wantSpeedSum : 0.0,
                 m.gaitMatch * 100 / m.n, m.gaitSpeedMatch * 100 / m.n, m.placed, gaitMatrix(m, nullptr, true).c_str(), m.shotsIn,
                 m.aimN ? m.aimErrSum / m.aimN : 0.0, m.aimN, jumpSummary().c_str());
        if (m.carN)
            logf("observe: remote car | %d frames, off its pose before placing avg %.2f m, max %.2f m, rose above it up to %.2f m | "
                 "driver in its seat %d%% (%d frames)",
                 m.carN, m.carErrSum / m.carN, m.carErrMax, m.carRiseMax, m.carDriverN ? m.carDriverIn * 100 / m.carDriverN : 0,
                 m.carDriverN);
    }
}

// ---- the script ---------------------------------------------------------------------------------
#include "freeroam.h"
#include "population.h"
#include "clearworld.h"

// ---- shared population: what a host shares (popshare.h) ------------------------------------------------------
// Twice a second the host looks at the game's own people and cars near it (the pools, as clearworld does, never
// our ped, our cars or anyone's copies) and shares the nearest; ten times a second each shared one's pose goes out.
namespace popsharing {

uint64_t g_planAt = 0, g_moveAt = 0;
bool g_wasHost = false;

void releaseAll(const char* why) {
    for (auto& [l, n] : g_npcs)
        if (n.net && g_myId >= 0) {
            Item g;
            g.kind = ITEM_GONE;
            g.net = n.net;
            g_relSend.push(g);
        }
    if (!g_npcs.empty()) logf("population: let go of %zu shared people and cars (%s)", g_npcs.size(), why);
    g_npcs.clear();
}

void plan(Ped me, uint64_t now) {
    if (population::g.posAt == -1) population::findPos(me);
    if (population::g.posAt < 0 || clearworld::g_refBroken || getGameVersion() != 1794606036u) return;
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    int keptN = 0;
    std::unordered_set<uintptr_t> ours;
    auto keep = clearworld::keptPointers(me, keptN, ours);
    const float reach = g_pop.radius * 1.2f;
    std::vector<popshare::Seen> seen;
    for (int type : {3, 2}) {
        for (uintptr_t p : poolEntries(type, 8192)) {
            if (keep.count(p)) continue;
            float x = 0, y = 0, z = 0;
            if (!population::entityPos(p, x, y, z)) continue;
            float d2 = (x - at.x) * (x - at.x) + (y - at.y) * (y - at.y) + (z - at.z) * (z - at.z);
            if (d2 <= reach * reach) seen.push_back({static_cast<uint64_t>(p), d2, type == 2});
        }
    }
    std::map<uint64_t, bool> shared;
    for (auto& [l, n] : g_npcs) shared[static_cast<uint64_t>(n.ptr)] = n.car;
    popshare::Plan pl = popshare::plan(seen, shared, g_pop.radius, g_pop.maxPeds, g_pop.maxCars);
    for (uint64_t key : pl.release)
        for (auto it = g_npcs.begin(); it != g_npcs.end(); ++it)
            if (static_cast<uint64_t>(it->second.ptr) == key) {
                if (it->second.net) {
                    Item g;
                    g.kind = ITEM_GONE;
                    g.net = it->second.net;
                    g_relSend.push(g);
                }
                g_npcs.erase(it);
                break;
            }
    for (uint64_t key : pl.claim) {
        uintptr_t p = static_cast<uintptr_t>(key);
        Npc n;
        n.ptr = p;
        n.car = std::any_of(seen.begin(), seen.end(), [&](const popshare::Seen& s) { return s.key == key && s.car; });
        if (!clearworld::refOf(p, n.e)) continue;
        bool mission = false, player = false;
        if (!clearworld::guardedBool(0xB24B442EEC7E6F09ull, n.e, mission) || mission) continue;  // IS_ENTITY_A_MISSION_ENTITY
        if (!n.car && (!clearworld::guardedBool(0x73934974EDACB3CBull, n.e, player) || player)) continue;  // IS_PED_A_PLAYER
        // Someone in a car we do not share would walk along the road in the others' games: shared with its car only.
        if (!n.car && PED::IS_PED_IN_ANY_VEHICLE(n.e, FALSE, FALSE, FALSE)) {
            Vehicle v = vh::invoke<Entity>(0xE5D157829F6B52FEull, n.e, FALSE);  // GET_VEHICLE_PED_IS_USING
            uintptr_t vp = v.valid() ? resolveEntity(&v) : 0;
            bool carShared = false;
            for (auto& [l, o] : g_npcs) carShared = carShared || (o.car && o.ptr == vp);
            if (!vp || !carShared) continue;
        }
        n.model = n.car ? vehicleModelOf(n.e) : modelOf(n.e);
        if (!n.model) continue;
        uint16_t local = 0;
        for (int tries = 0; tries < 0x4000 && !local; ++tries) {
            uint16_t c = static_cast<uint16_t>(0x4000 | (g_npcNext++ & 0x3FFF));
            if (!g_npcs.count(c)) local = c;
        }
        if (!local) break;
        g_npcs[local] = n;
        Item c;
        c.kind = ITEM_CLAIM;
        c.local = local;
        c.entityKind = n.car ? ENTITY_TRAFFIC : ENTITY_PED;
        g_relSend.push(c);
    }
    static uint64_t saidAt = 0;
    if (now - saidAt >= 60000) {
        saidAt = now;
        int cars = 0;
        for (auto& [l, n] : g_npcs) cars += n.car;
        logf("population: sharing %zu people and %d cars (%zu near)", g_npcs.size() - cars, cars, seen.size());
    }
}

void moves(uint64_t now) {
    std::map<uintptr_t, uint16_t> carNet;
    for (auto& [l, n] : g_npcs)
        if (n.car && n.net) carNet[n.ptr] = n.net;
    for (auto it = g_npcs.begin(); it != g_npcs.end();) {
        Npc& n = it->second;
        // Still the same entity? (A pointer the game reused is someone else.)
        if (!ENTITY::DOES_ENTITY_EXIST(n.e) || resolveEntity(&n.e) != n.ptr) {
            if (n.net) {
                Item g;
                g.kind = ITEM_GONE;
                g.net = n.net;
                g_relSend.push(g);
            }
            it = g_npcs.erase(it);
            continue;
        }
        if (!n.net) {
            ++it;
            continue;
        }
        Vector3 at = ENTITY::GET_ENTITY_COORDS(n.e, FALSE);
        Pose p;
        p.pos[0] = at.x;
        p.pos[1] = at.y;
        p.pos[2] = at.z;
        p.heading = ENTITY::GET_ENTITY_HEADING(n.e);
        if (n.car) {
            Vector3 r = vh::invoke<Vector3>(0x3CD34B701F635079ull, n.e, 2);  // GET_ENTITY_ROTATION
            p.rot[0] = r.x;
            p.rot[1] = r.y;
        }
        if (n.prevT && now > n.prevT) {
            float dt = static_cast<float>(now - n.prevT) / 1000.0f;
            for (int k = 0; k < 3; ++k) p.vel[k] = (p.pos[k] - n.prev[k]) / dt;
            if (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] > 200.f * 200.f) p.vel[0] = p.vel[1] = p.vel[2] = 0;
        }
        std::memcpy(n.prev, p.pos, sizeof n.prev);
        n.prevT = now;
        if (!n.car) {
            float speed = std::sqrt(p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]);
            p.flags = speed < 0.3f ? 0 : speed < 2.2f ? 1 : speed < 4.5f ? 2 : 3;  // the gait, as a player's
        }
        if (!n.modelSent) {
            std::vector<uint8_t> d(16, 0);
            std::memcpy(d.data(), &n.model, 8);
            pushNode(n.net, NODE_APPEARANCE, d);
            n.modelSent = true;
        }
        // A person at the wheel of a car we share: its copy sits there in the others' games.
        if (!n.car) {
            uint16_t vnet = 0;
            int seat = 0;
            if (PED::IS_PED_IN_ANY_VEHICLE(n.e, FALSE, FALSE, FALSE)) {
                Vehicle v = vh::invoke<Entity>(0xE5D157829F6B52FEull, n.e, FALSE);  // GET_VEHICLE_PED_IS_USING
                uintptr_t vp = v.valid() ? resolveEntity(&v) : 0;
                auto f = carNet.find(vp);
                if (f != carNet.end()) {
                    vnet = f->second;
                    seat = -1;
                    for (int s = -1; s < 8; ++s)
                        if (pedInSeat(v, s) == n.e) {
                            seat = s;
                            break;
                        }
                }
            }
            int32_t packed = vnet ? (static_cast<int32_t>(vnet) << 8 | static_cast<uint8_t>(static_cast<int8_t>(seat))) : 0;
            if (packed != n.sentVeh) {
                pushNode(n.net, NODE_VEHICLE, vehicleData(vnet, seat));
                n.sentVeh = packed;
            }
        }
        Writer w(MOVE);
        w.put<uint16_t>(n.net);
        w.put<uint32_t>(++g_seq);
        w.put<uint32_t>(sharedNow(now));
        w.pose(p);
        sendMsg(w);
        ++it;
    }
}

// Every frame, from tick().
void step(Ped me, uint64_t now) {
    const bool host = popHost() && g_myId >= 0;
    if (host != g_wasHost) {
        g_wasHost = host;
        if (host) {
            // The parked cars come back for a host (empty_world turned them off over the map); the population
            // sphere goes in population::step.
            if (!population::g_empty.generatorsBroken && nativeExists(population::kGeneratorsInArea)) population::guardedGenerators(true);
        } else {
            releaseAll(g_myId >= 0 ? "no longer the host" : "disconnected");
        }
    }
    if (!host) return;
    if (now - g_planAt >= 500) {
        g_planAt = now;
        plan(me, now);
    }
    if (now - g_moveAt >= 100) {
        g_moveAt = now;
        moves(now);
    }
}

}  // namespace popsharing
#include "actionprobe.h"
#include "phone.h"

// conn_lost: the countdown ran out. A BYE (the server would drop us anyway), the other players' copies taken away, our
// lanes reset; no more HELLOs (g_lost.dropped). conn_lost_quit=1: the game closes, as elaaabozak's VI-MP does.
void netDisconnect(uint64_t now) {
    logf("net: the server sent nothing for %llu s: disconnected%s", (unsigned long long)((now - g_lastHeard) / 1000),
         g_cfg.connLostQuit ? "; the game closes (conn_lost_quit=1)" : " (join again from the launcher)");
    sendMsg(Writer(BYE));
    for (auto it = g_remotes.begin(); it != g_remotes.end();) {
        if (it->first == kMirrorId) { ++it; continue; }
        deletePed(it->second);
        it = g_remotes.erase(it);
    }
    g_myId = -1;
    g_lastFromServer = 0;
    g_everJoined = false;
    g_lateness.clear();
    g_relSend = RelSend{};
    g_relRecv = RelRecv{};
    vsync::reset();
    g_controlsVersion.clear();
    scripts::reset();
    drops::reset();
    logsend::reset();
    g_lostAt = now;
    g_haveSalt = false;
    if (g_cfg.connLostRetry && !g_cfg.connLostQuit) {
        g_retry.start(now, static_cast<uint32_t>(newSession()));
        logf("net: trying to join again in %llu s (conn_lost_retry=1)", (unsigned long long)((g_retry.next - now) / 1000));
    }
    if (g_cfg.connLostQuit) {
        logf("net: closing the game");
        TerminateProcess(GetCurrentProcess(), 0);
    }
}

void tickBody();
// A pass of ours over 500 ms: the game stood still for it (a copy being made waits up to 300 ticks).
void tick() {
    uint64_t t0 = nowMs();
    static uint64_t lastStart = 0;
    g_passGap = lastStart ? t0 - lastStart : 0;
    lastStart = t0;
    g_step = "";
    tickBody();
    uint64_t took = nowMs() - t0;
    if (took > 500) logf("pause: our pass took %llu ms (%s)", (unsigned long long)took, *g_step ? g_step : "-");
}


void tickBody() {
    uint64_t now = nowMs();
    Ped me = PLAYER::PLAYER_PED_ID();
    receiveAll(now);
    if (g_clock.have) g_shownClock.step(g_clock.offset, now);
    chatQueueStep();  // lines typed since the last tick (natives only work here)
    freeroam::step(me, now);
    phone::step(me, now);
    population::step(me, now);
    clearworld::step(me, now);
    popsharing::step(me, now);
    actionprobe::step(me, now);
    gamescripts::step(me, now);
    g_carMe = me;  // spawnWorker makes the car
    scripts::tick();
    native_prompts::tick();
    voiceFrame(me, now, gameInFront());

    // Our state for the launcher (status.h): vimp-status.txt beside us, once a second, renamed into place.
    static uint64_t s_statusAt = 0;
    if (now - s_statusAt >= 1000) {
        s_statusAt = now;
        status::State st;
        st.myId = g_myId;
        st.refused = g_refused;
        st.connecting = g_connecting;
        st.lost = g_lost.dropped;
        st.server = g_cfg.server;
        st.players = static_cast<int>(g_remotes.size());
        st.presence = scripts::presence();
        FILETIME ft;
        GetSystemTimeAsFileTime(&ft);
        st.unixMs = ((static_cast<uint64_t>(ft.dwHighDateTime) << 32 | ft.dwLowDateTime) / 10000) - 11644473600000ull;
        const std::string text = status::text(st), path = g_dir + "vimp-status.txt", tmp = path + ".tmp";
        if (FILE* f = std::fopen(tmp.c_str(), "wb")) {
            const bool ok = std::fwrite(text.data(), 1, text.size(), f) == text.size();
            std::fclose(f);
            if (ok) MoveFileExA(tmp.c_str(), path.c_str(), MOVEFILE_REPLACE_EXISTING);
        }
    }
    // The server dropped us (a long stall: a ped being made waits up to 300 frames) or restarted: join again.
    if (g_myId >= 0 && g_token && g_lastFromServer && now - g_lastFromServer >= 2000 && now - g_lastRebind >= 1000) {
        if (now - g_lastRebind > 5000) logf("net: nothing from the server for 2 s: telling it our session again (our address may have changed)");
        Writer w(REBIND);
        w.put<uint64_t>(g_token);
        sendMsg(w);
        g_lastRebind = now;
    }
    if (g_myId >= 0 && g_lastFromServer && now - g_lastFromServer > 8000) {
        logf("the server has sent nothing for %llu s: joining again", (unsigned long long)((now - g_lastFromServer) / 1000));
        for (auto it = g_remotes.begin(); it != g_remotes.end();) {
            if (it->first == kMirrorId) { ++it; continue; }
            deletePed(it->second);
            it = g_remotes.erase(it);
        }
        g_myId = -1;
        g_lastFromServer = 0;
        g_lateness.clear();        // the ids start over too
        g_session = newSession();  // our lanes start over: a new session on the server too
        g_haveSalt = false;        // a new CHALLENGE for the new session
        g_token = 0;               // and a new token
        g_relSend = RelSend{};
        g_relRecv = RelRecv{};
        vsync::reset();
        g_controlsVersion.clear();
    }
    // The server going quiet: the box, its countdown, and leaving at 0 (netlost.h).
    switch (g_lost.step(now, g_lastHeard, g_everJoined, static_cast<uint64_t>(g_cfg.connLostAfterMs),
                        static_cast<uint64_t>(g_cfg.connLostSeconds) * 1000)) {
    case netlost::SHOW:
        if (g_lost.lostSince == now)
            logf("net: nothing from the server for %d s: the connection-lost box counts down %d s", g_cfg.connLostAfterMs / 1000,
                 g_cfg.connLostSeconds);
        break;
    case netlost::BACK:
        logf("net: the server answers again: the connection-lost box goes");
        break;
    case netlost::DISCONNECT:
        netDisconnect(now);
        break;
    default:
        break;
    }
    // conn_lost_retry=1: after we left, one HELLO at each try (more follow at once if the server answers).
    const bool retryNow = g_lost.dropped && g_cfg.connLostRetry && g_retry.due(now);
    if (retryNow) {
        logf("net: trying to join again (try %d)", g_retry.tries + 1);
        g_retry.tried(now, static_cast<uint32_t>(newSession()));
        g_retryUntil = now + 5000;
        g_lastHello = 0;
    }
    if (g_myId < 0 && g_refused.empty() && (!g_lost.dropped || now < g_retryUntil) && now - g_lastHello >= 1000) {
        Writer w(HELLO);
        w.put<uint16_t>(kVersion);
        w.str(g_cfg.name);
        // After the name, always: the install's key (may be empty), the server's password (sv_password, may be
        // empty), then this start's session number. An older server reads the key and the password where they
        // always were, and nothing after them.
        w.put<uint8_t>(static_cast<uint8_t>(g_installKey.size()));
        for (char c : g_installKey) w.put<uint8_t>(static_cast<uint8_t>(c));
        // The password field: the proof of the server's CHALLENGE, or (an older server asked) the password, or
        // nothing until the server says which. Then the session number and our flags.
        if (g_haveSalt) {
            auto proof = sha::passwordProof(g_salt, g_saltNeedsPassword ? g_cfg.password : std::string());
            w.put<uint8_t>(33);
            w.put<uint8_t>(PROOF_MARK);
            for (uint8_t x : proof) w.put<uint8_t>(x);
        } else if (g_passwordPlain) {
            size_t n = g_cfg.password.size() < 64 ? g_cfg.password.size() : 64;
            w.put<uint8_t>(static_cast<uint8_t>(n));
            for (size_t i = 0; i < n; i++) w.put<uint8_t>(static_cast<uint8_t>(g_cfg.password[i]));
        } else {
            w.put<uint8_t>(0);
        }
        if (!g_session) g_session = newSession();
        w.put<uint64_t>(g_session);
        w.put<uint8_t>(HF_CHALLENGE);
        if (g_haveSalt && g_identity.ok)  // our key's signature of this salt: the server's vimpkey: identifier
            for (uint8_t x : identity::block(g_identity, g_salt)) w.put<uint8_t>(x);
        sendMsg(w);
        g_lastHello = now;
    }
    if (me.valid() && now >= g_nextPose) {
        // 20 Hz on average: at 60 fps every third frame (50 ms); at 45 fps 44 then 66 ms, not 66 every time (15 Hz).
        g_nextPose = std::max(g_nextPose + 50, now + 25);
        Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        Pose p;
        p.pos[0] = at.x;
        p.pos[1] = at.y;
        p.pos[2] = at.z;
        p.heading = ENTITY::GET_ENTITY_HEADING(me);
        if (g_prevPosT && now > g_prevPosT) {
            float dt = static_cast<float>(now - g_prevPosT) / 1000.0f;
            for (int k = 0; k < 3; ++k) p.vel[k] = (p.pos[k] - g_prevPos[k]) / dt;
            float s2 = p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1];
            if (s2 > 100.0f * 100.0f) p.vel[0] = p.vel[1] = p.vel[2] = 0;  // a teleport, not a speed
        }
        std::memcpy(g_prevPos, p.pos, sizeof g_prevPos);
        g_prevPosT = now;
        p.flags = duckWatch(me, stateFlags(me), now);
        // The jump: IS_PED_JUMPING or rising fast on foot (jump_vz); the motion node goes from here too.
        bool jumped = false;
        p.flags = ourMotion(me, p.flags, p.vel[2], now, jumped);
        g_lastLocalFlags = p.flags;
        if (g_myId >= 0) {
            Writer w(MOVE);
            w.put<uint16_t>(static_cast<uint16_t>(g_myId));
            w.put<uint32_t>(++g_seq);
            w.put<uint32_t>(sharedNow(now));
            w.pose(p);
            sendMsg(w);
        }
        g_lastPose = now;
        static uint64_t myModel = 0;
        if (!myModel || now % 5000 < 50) myModel = modelOf(me);
        // Our model (Jason, Lucia...), as a node: sent when it changes, and to each server we join.
        uint64_t model = g_cfg.sendRealModel && myModel ? myModel : g_cfg.model;
        if (g_myId >= 0 && model != g_sentModel) {
            Item it;
            it.kind = ITEM_NODE;
            it.net = static_cast<uint16_t>(g_myId);
            it.node = NODE_APPEARANCE;
            it.version = ++g_nodeVersion;
            it.data.resize(16, 0);
            std::memcpy(it.data.data(), &model, 8);
            g_relSend.push(it);
            g_sentModel = model;
        }
        // A jump is an event: the others play it at the moment it happened, on their timeline.
        if (jumped) {
            if (g_myId >= 0) {
                Item it;
                it.kind = ITEM_EVENT;
                it.net = static_cast<uint16_t>(g_myId);
                it.t = sharedNow(now);
                it.event = EVENT_JUMP;
                g_relSend.push(it);
            }
            auto mirror = g_remotes.find(kMirrorId);
            if (mirror != g_remotes.end()) mirror->second.events.push_back({static_cast<uint32_t>(now), EVENT_JUMP, {}});
        }
        sendStage2(me, now);
        recordPose(now, p, myModel);
        feedMirror(now, p, myModel);
    }
    if (me.valid()) {
        probe(me, now);
        pedGuardInit(me);
        meleeOurs(me, now);
        carControlsOurs(me, now);
    }
    // The reliable lane: items due (new, or not acked in 200 ms), and our ack of what came in.
    if (g_myId >= 0) g_relSend.due(now, 32, [](const Writer& w) { sendMsg(w); });
    if (g_relRecv.ackDue) {
        sendMsg(g_relRecv.ack());
        g_relRecv.ackDue = false;
    }

    // Players who left, or the server stopped sending (out of range, or gone).
    // No news for 5 s while the server still counts it in our range (it sent no GONE): a lost stretch of the network
    // that came back before we joined again (8 s). Its copy goes, but its record (name, model, seat...) stays: the
    // server sends no ENTITY again for it, so when its poses come again it is made again from that. Forgotten for
    // good after 60 s of no news.
    for (auto it = g_remotes.begin(); it != g_remotes.end();) {
        Remote& rm = it->second;
        bool stale = it->first != kMirrorId && rm.lastSeen && now - rm.lastSeen > 5000;
        if (stale && !rm.left && !rm.stale) {
            logf("player %u (%s): no news for 5 s, removed (kept 60 s in case its news comes again)", it->first, rm.name.c_str());
            deletePed(rm);
            rm.stale = true;
            rm.staleSince = now;
            rm.samples.clear();
            rm.events.clear();
        }
        if (rm.left || (rm.stale && now - rm.staleSince > 60000)) {
            deletePed(rm);
            it = g_remotes.erase(it);
        } else {
            ++it;
        }
    }

    spawnOrphans();
    if (me.valid()) {
        bool spawnedOne = false;
        for (auto& [id, rm] : g_remotes) {
            delayStep(rm, now);
            if (rm.stale) continue;  // its news first
            if (!rm.spawned) {
                if (!spawnedOne) spawnedOne = trySpawn(id, rm, now);
                continue;
            }
            if (rm.kind == ENTITY_OBJECT) continue;  // made where it stays
            drive(id, rm, nowMs());
        }
    }

    pblips::step(now);
    newcars::step(now);
    vsync::step(me, now);
    osync::step(me, now);
    csync::step(me, now);
    drops::step(me, now);
    logsend::step(now);
    // pad=: a minute in, whether the game asks XInput at all (if it reads pads another way, the filter does nothing).
    static uint64_t padsSince = 0;
    static bool padsSaid = false;
    if (pads::g_get.slot && !padsSaid) {
        if (!padsSince) padsSince = now;
        else if (now - padsSince >= 60000) {
            padsSaid = true;
            logf("pads: the game made %u XInput calls through the filter in the last minute%s", pads::calls(),
                 pads::calls() ? "" : ": it is not reading controllers this way");
        }
    }

    // Diagnostics (hito 1): every 5 s, what the game says about us, the camera and each remote ped.
    static uint64_t lastDiag = 0;
    if (me.valid() && now - lastDiag >= 5000) {
        lastDiag = now;
        Vector3 mp = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        Vector3 cam = CAM::GET_FINAL_RENDERED_CAM_COORD();
        logf("diag: me %.1f %.1f %.1f visible %d onscreen %d alpha %d | cam %.1f %.1f %.1f", mp.x, mp.y, mp.z,
             (int)ENTITY::IS_ENTITY_VISIBLE(me), (int)ENTITY::IS_ENTITY_ON_SCREEN(me), ENTITY::GET_ENTITY_ALPHA(me),
             cam.x, cam.y, cam.z);
        for (auto& [id, rm] : g_remotes) {
            if (!rm.spawned) continue;
            Vector3 pp = ENTITY::GET_ENTITY_COORDS(rm.ped, FALSE);
            float dx = pp.x - mp.x, dy = pp.y - mp.y, dz = pp.z - mp.z;
            float sx = -1, sy = -1;
            Vector3 head = pp;
            head.z += g_cfg.tagHeight;
            bool tag = worldToScreen(head, sx, sy);
            logf("diag: player %u (%s) ped %.1f %.1f %.1f, %.1f m from me, exists %d visible %d onscreen %d alpha %d dead %d, tag %d at %.2f %.2f",
                 id, rm.name.c_str(), pp.x, pp.y, pp.z, std::sqrt(dx * dx + dy * dy + dz * dz),
                 (int)ENTITY::DOES_ENTITY_EXIST(rm.ped), (int)ENTITY::IS_ENTITY_VISIBLE(rm.ped),
                 (int)ENTITY::IS_ENTITY_ON_SCREEN(rm.ped), ENTITY::GET_ENTITY_ALPHA(rm.ped),
                 (int)ENTITY::IS_ENTITY_DEAD(rm.ped), (int)tag, sx, sy);
        }
    }

    mirrorReport(now);
    if (g_cfg.autotest && me.valid()) autotestStep(me, now);
    if (g_cfg.topCam > 0 && me.valid()) topCamStep(me, now);
    if (g_cfg.observe && me.valid()) observeStep(me, now);
    if (me.valid()) {
        if (!PED::IS_PED_IN_ANY_VEHICLE(me, FALSE, FALSE, FALSE)) calibrate(me, now);
        drawDebug(me, now);
    }
    entsStep(me, now);
    if (!jackGuard(me, now)) seatStep(me, now);
    markStep(me);
    diagFrame(me, now);

    // Name tags, the player list and the connection badge (ui.h).
    ui::draw(me, me.valid(), now);
    // Voice, bottom right: are we talking, does the server pass it on, who else talks (voice_ui.h).
    voiceui::draw(now);
    // The settings menu (menu_key, F2) on top, and vimp.ini changes while playing (settings.h).
    settings::frame(now);
}

void scriptMain() {
    loadSettings();
    {
        int choice = pads::kAll;
        if (!pads::parse(g_cfg.pad, choice))
            logf("pads: off: pad=%s is not all, none or 1 to 4: every controller, nothing changed", g_cfg.pad.c_str());
        else
            logf("pads: %s", pads::install(choice, reinterpret_cast<const uint8_t*>(GetModuleHandleW(nullptr))).c_str());
    }
    {
        scripts::Env env;
        env.sendBlob = [](uint8_t kind, const std::vector<uint8_t>& body) { sendBlob(kind, body); };
        env.pending = []() { return g_relSend.pending.size(); };
        env.log = [](const char* line) { logf("%s", line); };
        env.myServerId = []() { return g_myId; };
        env.myName = []() { return g_cfg.name; };
        env.remotes = []() {
            std::vector<scripts::Env::Remote> v;
            for (auto& [net, rm] : g_remotes)
                if (net != kMirrorId && rm.kind == ENTITY_PLAYER && !rm.left)
                    v.push_back({net, rm.name, rm.spawned ? rm.ped : Ped{}});
            return v;
        };
        env.askVehicle = askScriptCar;
        env.vehicleResult = scriptCarResult;
        // GiveWeaponToPed: our own ped only, with the function that arms the copies (weaponsync.h).
        env.giveWeapon = [](Entity ped, uint32_t item, uint32_t ammo) {
            Ped me = PLAYER::PLAYER_PED_ID();
            if (!me.valid() || ped.a != me.a || ped.b != me.b || !wsync::on()) return -2;
            if (!wsync::weaponExists(item)) return -1;
            uint64_t inv = wsync::inventoryOf(pedId(me));
            bool ok = inv && wsync::addWeaponItem(inv, item, ammo);
            logf("weapon: a resource gave us 0x%08X with %u rounds: %s", item, ammo, ok ? "asked" : inv ? "refused" : "no inventory");
            return ok ? 1 : 0;
        };
        // Resource pages (nui.h): the vimp.exe that started the game says where it is (VIMP_NUI_HOST).
        env.nuiHost = iniString("nui_host", "");
        // Convars the client sets for its resources (vimp_client_*): what it already does itself.
        env.clientConvar = [](const std::string& name) -> std::string {
            if (name == "vimp_client_player_blips") return g_cfg.playerBlips ? "1" : "0";
            return std::string();
        };
        env.enabled = g_cfg.scripts;
        scripts::init(env, g_dir);
    }
    voiceStart();
    logf("VI:MP client up (ViceHook 0x%06X, game build stamp %u)", getHookVersion(), getGameVersion());
    if (getGameVersion() != 1794606036u) logf("warning: this is not game build 1.0.2.1; natives may not match");
    native_prompts::init(reinterpret_cast<uintptr_t>(getGameBase()), getGameVersion(), [](const char* line) { logf("%s", line); },
                         g_cfg.promptDebug);
    if (!openSocket()) {
        while (true) {
            drawText("VI:MP: could not open the network (see vimp.log)", 0.01f, 0.965f, 0.02f, 0xFF6060FFu, 0);
            WAIT(0);
        }
    }
    // Pings from a thread of our own: a frame that stalls the script (spawnPed waits up to 300 frames)
    // must not make the server drop us. A ping from a player it does not know only gets a pong.
    std::thread([] {
        while (g_keepAlive) {
            Sleep(1000);
            Writer w(PING);
            w.put<uint64_t>(nowMs());
            sendMsg(w);
        }
    }).detach();
    scriptRegister(g_self, spawnWorker);  // /car and the remotes' copies, on a fiber of their own
    while (true) {
        tick();
        WAIT(0);
    }
}

}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID reserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        g_self = module;
        DisableThreadLibraryCalls(module);
        scriptRegister(module, scriptMain);
    } else if (reason == DLL_PROCESS_DETACH) {
        g_keepAlive = false;
        // The BYE goes first, from fixed bytes: at process exit the other threads are gone, perhaps holding the lock
        // scriptUnregister takes, or the heap's, and then nothing after that point runs.
        if (g_sock != INVALID_SOCKET) {
            static const char bye[] = {'V', 'M', static_cast<char>(BYE)};  // Writer(BYE), without allocating
            sendto(g_sock, bye, sizeof bye, 0, reinterpret_cast<const sockaddr*>(&g_server), g_serverLen);
        }
        scriptUnregister(module);
        if (g_sock != INVALID_SOCKET) closesocket(g_sock);
        if (!reserved) pads::restore();  // unloaded while the game goes on: its imports point back at XInput
        if (g_log) fclose(g_log);
    }
    return TRUE;
}
