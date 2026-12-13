// VI:MP's client scripts: the client side of FiveM-style resources, run in vimp.asi.
// One Lua 5.4 state per resource, with the FiveM API of server/src/prelude.lua (the same file the
// server runs), natives by FiveM name (natives_fivem.inc), and the network through vimp.cpp.
//
// Everything here runs on the game's script thread (natives need it): vimp.cpp calls in from tick().
#pragma once
#include <cstdint>
#include <map>
#include <string>
#include <vector>

#include "types.h"

namespace scripts {

// What the script host needs from vimp.cpp.
struct Env {
    // A blob to the server (proto/src/blob.rs kinds), reliably and in order.
    void (*sendBlob)(uint8_t kind, const std::vector<uint8_t>& body) = nullptr;
    // Reliable items sent to the server and not acked yet (latent events wait while there are many).
    size_t (*pending)() = nullptr;
    void (*log)(const char* line) = nullptr;
    // My server id (-1 before WELCOME).
    int (*myServerId)() = nullptr;
    std::string (*myName)() = nullptr;
    // The other players as the client knows them: server id, name and ped (none: not in range).
    struct Remote {
        int id;
        std::string name;
        Entity ped;
    };
    std::vector<Remote> (*remotes)() = nullptr;
    // CreateVehicle: asks the game for a vehicle (made over a few frames, off the script's pass); a ticket, 0
    // refused. Its result: 0 still being made, 1 made (in `out`), -1 the game would not make it.
    int (*askVehicle)(uint64_t model, float x, float y, float z, float heading) = nullptr;
    int (*vehicleResult)(int ticket, Entity* out) = nullptr;
    // GiveWeaponToPed: puts a weapon item with `ammo` rounds into the inventory of the player's own ped. 1 asked of
    // the game, 0 the game refused, -1 no such weapon in this game, -2 not our ped or weapon_give is off.
    int (*giveWeapon)(Entity ped, uint32_t item, uint32_t ammo) = nullptr;
    // The vimp.exe that shows resource pages (nui.h); empty: none.
    std::string nuiHost;
    // A convar the client itself sets (vimp_client_*, what it does on its own, e.g. player blips); "": not one.
    // GetConvar reads it before the server's.
    std::string (*clientConvar)(const std::string& name) = nullptr;
    // scripts=0 in vimp.ini: onBlob takes nothing.
    bool enabled = true;
};

void init(const Env& env, const std::string& dataDir);
// A whole blob from the server (KIND_FILE, KIND_START, KIND_STOP, KIND_EVENT, KIND_STATE, KIND_CONVAR,
// KIND_HELLO_LATENT, KIND_LATENT).
void onBlob(uint8_t kind, const std::vector<uint8_t>& body);
// Every frame: threads due, key mappings.
void tick();
// The server dropped us or we joined again: stop every resource (the server sends them again).
void reset();
// KIND_HELLO_CACHE's body: the resource files kept from earlier visits (filecache.h). Send before HELLO_SCRIPTS.
std::vector<uint8_t> helloCache();
// For the debug overlay: how many resources run, and the last error.
size_t running();
std::string lastError();
// What the scripts asked to show as the player's Discord status (SetRichPresence...; status.h's presence).
const std::map<std::string, std::string>& presence();

}  // namespace scripts
