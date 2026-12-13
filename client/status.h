// The game's state for the launcher (`vimp play --wait`, `vimp status`): written once a second beside vimp.asi as
// vimp-status.txt, `key=value` lines, through a file beside it renamed over it, so a reader never sees half of one.
// The launcher takes a file older than 5 s as "the game stopped saying". Pure C++, tested by status_test.cpp; the
// idea comes from ViceM's launcher status channel.
#pragma once

#include <cstdint>
#include <map>
#include <string>

namespace status {

struct State {
    int myId = -1;            // our server id, -1 before WELCOME
    std::string refused;      // the server's reason, "" when not refused
    std::string connecting;   // the server's scripts' text while they decide (CONNECTING), ""
    bool lost = false;        // the connection-lost countdown ran out
    std::string server;       // where we connect (ip:port)
    int players = 0;          // others we know of
    uint64_t unixMs = 0;      // when this was written
    // What the server's scripts asked to show as the player's Discord status (SetRichPresence, SetDiscordAppId...):
    // text, app, asset, asset_text, small, small_text, button1, button2 ("label\turl"). Written as rp_<key>= lines;
    // the launcher sends them to Discord (cli/src/discord.rs).
    std::map<std::string, std::string> presence;
};

// One line of text: no line breaks inside a value.
inline std::string oneLine(std::string s) {
    for (char& c : s)
        if (c == '\n' || c == '\r') c = ' ';
    return s;
}

inline std::string presenceLines(const State& s) {
    std::string o;
    for (const auto& kv : s.presence) {
        bool word = !kv.first.empty();
        for (char c : kv.first) word = word && ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_');
        if (word && !kv.second.empty()) o += "rp_" + kv.first + "=" + oneLine(kv.second) + "\n";
    }
    return o;
}

inline std::string text(const State& s) {
    std::string state, detail;
    if (s.lost) {
        state = "lost";
        detail = "the server stopped answering";
    } else if (!s.refused.empty()) {
        state = "refused";
        detail = s.refused;
    } else if (s.myId >= 0) {
        state = "connected";
        detail = "as id " + std::to_string(s.myId);
    } else if (!s.connecting.empty()) {
        state = "waiting";
        detail = s.connecting;
    } else {
        state = "connecting";
        detail = "";
    }
    return "state=" + state + "\ndetail=" + oneLine(detail) + "\nserver=" + oneLine(s.server) + "\nid=" + std::to_string(s.myId) +
           "\nplayers=" + std::to_string(s.players) + "\nt=" + std::to_string(s.unixMs) + "\n" + presenceLines(s);
}

}  // namespace status
