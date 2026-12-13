// The server going quiet: after conn_lost_after seconds (3) with nothing from it, a box counts down
// conn_lost_countdown seconds (15); anything from the server before 0 takes it away (the client already joins again
// by itself after 8 s of silence, and a server that restarted lets it back in); at 0 we leave cleanly: a BYE, the
// other players' copies taken away, no more HELLOs. conn_lost_quit=1 closes the game at 0 instead.
//
// The decision needs no game (netlost_test.exe); vimp.cpp sends the BYE, clears the world and draws the box
// (ui_kit.h, lostBox). Log lines start "net:".
//
// From elaaabozak's VI-MP (https://github.com/elaaabozak/VI-MP, commit 6a80b04, plugin/vimp_sync.cpp: the 15 s
// countdown box and closing the game when the server is gone), GPL-3.0-or-later, Copyright (c) elaaabozak and the
// VI-MP contributors. Changed: written as a state machine of its own, the box shows after a few seconds of silence
// on our UDP link (not a lost TCP connection), and at 0 we disconnect and stay in the game unless conn_lost_quit=1.
// conn_lost_retry=1 (Retry below): after that, try to join again, waiting 2, 4, 8, 16 then 30 s between tries (each a
// quarter more or less, so a crowd that lost a server does not come back all at once); the idea comes from Kerosene.
#pragma once
#include <cstdint>

namespace netlost {

enum Out { NOTHING, SHOW, DISCONNECT, BACK };

struct Watch {
    uint64_t lostSince = 0;   // when the box came up (0: not up)
    bool dropped = false;     // the countdown ran out: we left, and stay out

    // One frame. `heard`: when the server last sent anything (0: never); `joined`: we were let in at least once since
    // we started (or since we last left); `afterMs` 0: never shows.
    Out step(uint64_t now, uint64_t heard, bool joined, uint64_t afterMs, uint64_t countdownMs) {
        if (dropped) return NOTHING;
        if (!joined || afterMs == 0) {
            bool was = lostSince != 0;
            lostSince = 0;
            return was ? BACK : NOTHING;
        }
        bool silent = !heard || (now >= heard && now - heard >= afterMs);
        if (!silent) {
            if (!lostSince) return NOTHING;
            lostSince = 0;
            return BACK;
        }
        if (!lostSince) lostSince = now ? now : 1;
        if (now - lostSince >= countdownMs) {
            dropped = true;
            lostSince = 0;
            return DISCONNECT;
        }
        return SHOW;
    }

    // Whole seconds to go while the box is up (rounded up), and the part of the time left (1 to 0).
    int left(uint64_t now, uint64_t countdownMs) const {
        if (!lostSince || now < lostSince) return static_cast<int>((countdownMs + 999) / 1000);
        uint64_t gone = now - lostSince;
        return gone >= countdownMs ? 0 : static_cast<int>((countdownMs - gone + 999) / 1000);
    }
    float frac(uint64_t now, uint64_t countdownMs) const {
        if (!lostSince || !countdownMs || now < lostSince) return 1.0f;
        uint64_t gone = now - lostSince;
        return gone >= countdownMs ? 0.0f : 1.0f - static_cast<float>(gone) / static_cast<float>(countdownMs);
    }
};

// conn_lost_retry=1: when to try to join again after we left. `seed`: any number that differs between games (the
// jitter), e.g. a session number.
struct Retry {
    uint64_t next = 0;  // when the next try is due (0: not retrying)
    int tries = 0;

    uint64_t delayMs(uint32_t seed) const {
        int shift = tries < 4 ? tries : 4;
        uint64_t base = 2000ull << shift;
        if (base > 30000) base = 30000;
        return base * (75 + seed % 51) / 100;  // 75 % to 125 %
    }
    void start(uint64_t now, uint32_t seed) {
        tries = 0;
        next = now + delayMs(seed);
    }
    bool due(uint64_t now) const { return next && now >= next; }
    // A try was made now: the next one, later.
    void tried(uint64_t now, uint32_t seed) {
        ++tries;
        next = now + delayMs(seed);
    }
    void stop() {
        next = 0;
        tries = 0;
    }
};

}  // namespace netlost
