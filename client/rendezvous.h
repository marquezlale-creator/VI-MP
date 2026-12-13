// Joining through an introducer (NAT punching): `server=room:<code>@<introducer host[:port]>` in vimp.ini. Before
// joining, the game socket asks the introducer for the room (LOOKUP); its INTRO carries the server's public address,
// and the server punches toward ours at the same time. The layout is vimp_proto::rendezvous's (docs/INTRODUCER.md).
// Pure C++, tested by rendezvous_test.cpp.
#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace rdv {

constexpr size_t kRoomLen = 12;
constexpr const char* kDefaultPort = "7790";
constexpr uint8_t kLookup = 3, kIntro = 4, kPunch = 5, kRelayReq = 6, kRelayOffer = 7;
constexpr int kPunchWaitMs = 1500;  // no PUNCH from the server by then: ask for the relay

// A room code as typed: upper case, i/l as 1, o as 0, dashes and spaces left out; 12 of Crockford's base32.
inline bool normalizeRoom(const std::string& in, std::string& out) {
    static const char* const kAlphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    out.clear();
    for (char c : in) {
        if (c == '-' || c == ' ' || c == '\t') continue;
        if (c >= 'a' && c <= 'z') c = static_cast<char>(c - 'a' + 'A');
        if (c == 'I' || c == 'L') c = '1';
        if (c == 'O') c = '0';
        if (c == '\0' || !std::strchr(kAlphabet, c)) return false;
        out.push_back(c);
    }
    return out.size() == kRoomLen;
}

// "room:<code>@<host[:port]>" (an IPv6 host in brackets) -> the room, the host and the port.
inline bool parseRoomAddress(const std::string& s, std::string& room, std::string& host, std::string& port) {
    if (s.rfind("room:", 0) != 0) return false;
    const size_t at = s.find('@');
    if (at == std::string::npos || !normalizeRoom(s.substr(5, at - 5), room)) return false;
    std::string h = s.substr(at + 1);
    port = kDefaultPort;
    if (!h.empty() && h[0] == '[') {
        const size_t close = h.find(']');
        if (close == std::string::npos) return false;
        if (close + 1 < h.size()) {
            if (h[close + 1] != ':') return false;
            port = h.substr(close + 2);
        }
        h = h.substr(1, close - 1);
    } else {
        const size_t colon = h.rfind(':');
        if (colon != std::string::npos && h.find(':') == colon) {
            port = h.substr(colon + 1);
            h = h.substr(0, colon);
        }
    }
    host = h;
    return !host.empty() && !port.empty();
}

inline std::vector<uint8_t> lookup(const std::string& room, uint8_t type = kLookup) {
    std::vector<uint8_t> v = {'V', 'R', type};
    v.insert(v.end(), room.begin(), room.end());
    return v;
}
inline std::vector<uint8_t> relayRequest(const std::string& room) { return lookup(room, kRelayReq); }
inline bool isPunch(const uint8_t* b, size_t n) { return n >= 3 && b[0] == 'V' && b[1] == 'R' && b[2] == kPunch; }

struct Intro {
    bool valid = false;  // an INTRO at all
    bool found = false;  // the introducer knows the room
    int family = 0;      // 4 or 6
    uint8_t ip[16] = {};
    uint16_t port = 0;
};

// INTRO, or (type kRelayOffer) RELAY_OFFER: the same layout.
inline Intro parseIntro(const uint8_t* b, size_t n, uint8_t type = kIntro) {
    Intro r;
    if (n < 4 || b[0] != 'V' || b[1] != 'R' || b[2] != type) return r;
    r.found = b[3] != 0;
    if (!r.found) {
        r.valid = true;
        return r;
    }
    if (n < 5) return r;
    const size_t len = b[4] == 4 ? 4 : b[4] == 6 ? 16 : 0;
    if (len == 0 || n < 5 + len + 2) return r;
    r.family = b[4];
    std::memcpy(r.ip, b + 5, len);
    r.port = static_cast<uint16_t>(b[5 + len] | (b[6 + len] << 8));
    r.valid = true;
    return r;
}

}  // namespace rdv
