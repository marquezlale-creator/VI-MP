// status_test: status.h's text for the launcher, in each state. No game.
#include "status.h"

#include <cstdio>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}

int main() {
    status::State s;
    s.server = "203.0.113.5:7788";
    s.unixMs = 1700000000000ull;
    check(status::text(s).rfind("state=connecting\ndetail=\nserver=203.0.113.5:7788\nid=-1\n", 0) == 0, "connecting");
    s.connecting = "In the queue: 3rd\nplease wait";
    check(status::text(s).find("state=waiting\ndetail=In the queue: 3rd please wait\n") == 0, "waiting, one line");
    s.myId = 7;
    s.players = 4;
    check(status::text(s).find("state=connected\ndetail=as id 7\n") == 0 && status::text(s).find("players=4\nt=1700000000000\n") != std::string::npos, "connected");
    s.refused = "wrong password";
    check(status::text(s).find("state=refused\ndetail=wrong password\n") == 0, "refused wins over connected");
    s.lost = true;
    check(status::text(s).find("state=lost\n") == 0, "lost first");
    s.lost = false;
    s.refused.clear();
    s.presence["text"] = "Driving\naround";
    s.presence["app"] = "1234";
    s.presence["bad key"] = "x";
    s.presence["asset"] = "";
    const std::string t = status::text(s);
    check(t.find("rp_app=1234\nrp_text=Driving around\n") != std::string::npos && t.find("bad") == std::string::npos &&
              t.find("rp_asset") == std::string::npos,
          "rich presence lines: one line each, words only, empty left out");
    return g_fail ? 1 : 0;
}
