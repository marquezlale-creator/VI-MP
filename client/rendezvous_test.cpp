// rendezvous_test: rendezvous.h's room codes, addresses and INTRO, as vimp_proto::rendezvous writes them. No game.
#include "rendezvous.h"

#include <cstdio>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}

int main() {
    std::string room, host, port;
    check(rdv::parseRoomAddress("room:abcdef-ghjkmn@intro.example.org", room, host, port) && room == "ABCDEFGHJKMN" &&
              host == "intro.example.org" && port == "7790",
          "room address, default port");
    check(rdv::parseRoomAddress("room:OIL000000000@1.2.3.4:9000", room, host, port) && room == "011000000000" && host == "1.2.3.4" &&
              port == "9000",
          "i/l/o read as digits, port given");
    check(rdv::parseRoomAddress("room:ABCDEFGHJKMN@[2001:db8::1]:9000", room, host, port) && host == "2001:db8::1" && port == "9000",
          "IPv6 introducer");
    check(!rdv::parseRoomAddress("room:ABCDEFGHJKMN", room, host, port), "no introducer");
    check(!rdv::parseRoomAddress("room:U00000000000@h", room, host, port), "U is not in the alphabet");
    check(!rdv::parseRoomAddress("1.2.3.4:7788", room, host, port), "a plain address is not a room");
    const auto l = rdv::lookup("ABCDEFGHJKMN");
    check(l.size() == 15 && l[0] == 'V' && l[1] == 'R' && l[2] == 3 && l[3] == 'A', "LOOKUP");
    // INTRO found 203.0.113.5:7788 (port little-endian), as vimp_proto writes it.
    const uint8_t intro[] = {'V', 'R', 4, 1, 4, 203, 0, 113, 5, 0x6C, 0x1E};
    const rdv::Intro r = rdv::parseIntro(intro, sizeof intro);
    check(r.valid && r.found && r.family == 4 && r.ip[0] == 203 && r.ip[3] == 5 && r.port == 7788, "INTRO found");
    const uint8_t none[] = {'V', 'R', 4, 0};
    const rdv::Intro n = rdv::parseIntro(none, sizeof none);
    check(n.valid && !n.found, "INTRO not found");
    check(!rdv::parseIntro(intro, 8).valid, "a short INTRO");
    const uint8_t game[] = {'V', 'M', 4, 1};
    check(!rdv::parseIntro(game, sizeof game).valid, "a game message");
    const auto rq = rdv::relayRequest("ABCDEFGHJKMN");
    check(rq.size() == 15 && rq[2] == 6, "RELAY_REQ");
    const uint8_t offer[] = {'V', 'R', 7, 1, 4, 127, 0, 0, 1, 0x10, 0x27};
    const rdv::Intro o = rdv::parseIntro(offer, sizeof offer, rdv::kRelayOffer);
    check(o.valid && o.found && o.port == 10000 && o.ip[0] == 127, "RELAY_OFFER");
    check(!rdv::parseIntro(offer, sizeof offer).valid, "an offer is not an INTRO");
    const uint8_t punch[] = {'V', 'R', 5};
    check(rdv::isPunch(punch, 3) && !rdv::isPunch(game, sizeof game), "PUNCH");
    return g_fail ? 1 : 0;
}
