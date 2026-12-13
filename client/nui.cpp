// NUI (see nui.h): the vimp.asi side of resource pages.
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <bcrypt.h>

#include "nui.h"

#include <set>
#include <vector>

namespace nui {
namespace {

// Frame kinds (cli/src/nui.rs has the same).
enum : uint8_t { TO_FILE = 1, TO_PAGE = 2, TO_DROP = 3, TO_MESSAGE = 4, TO_FOCUS = 5, TO_REPLY = 6, FROM_CALL = 10, FROM_HELLO = 11 };

std::string g_exe;
void (*g_log)(const char*) = nullptr;
SOCKET g_listen = INVALID_SOCKET, g_sock = INVALID_SOCKET;
// A secret for this page window (random, 128 bits), given on its command line: the first frame on the socket must
// be its HELLO with it, or the connection is closed. Until then nothing is sent, so another local program that
// connects first neither gets the pages' files nor can call RegisterNUICallback. (Idea from ViceM's launcher
// channel, gated on its own process; written for VI:MP.)
std::string g_token;
bool g_verified = false;
uint64_t g_acceptedAt = 0;
HANDLE g_proc = nullptr;
DWORD g_procId = 0;
bool g_failed = false;     // the helper could not start: no pages this session (said once)
std::string g_out, g_in;   // bytes waiting to go, bytes read and not yet a whole frame
std::set<std::string> g_pages;
std::string g_focusRes;    // the resource that holds the focus ("" none)
bool g_kb = false, g_cursor = false;

void log(const std::string& s) {
    if (g_log) g_log(("nui: " + s).c_str());
}

void put(std::string& o, const std::string& field) {
    uint32_t n = static_cast<uint32_t>(field.size());
    o.append(reinterpret_cast<const char*>(&n), 4);
    o += field;
}

void frame(uint8_t kind, std::initializer_list<const std::string*> fields) {
    std::string body(1, static_cast<char>(kind));
    for (const std::string* f : fields) put(body, *f);
    uint32_t n = static_cast<uint32_t>(body.size());
    g_out.append(reinterpret_cast<const char*>(&n), 4);
    g_out += body;
}

// The game's window: the largest visible one of this process (as ui.h finds it).
BOOL CALLBACK findGame(HWND w, LPARAM best) {
    DWORD pid = 0;
    GetWindowThreadProcessId(w, &pid);
    if (pid != GetCurrentProcessId() || !IsWindowVisible(w)) return TRUE;
    wchar_t cls[64] = {};
    GetClassNameW(w, cls, 64);
    if (wcscmp(cls, L"ViceHookOverlay") == 0 || wcscmp(cls, L"ConsoleWindowClass") == 0) return TRUE;
    RECT r;
    GetClientRect(w, &r);
    auto* b = reinterpret_cast<std::pair<HWND, long>*>(best);
    long area = (r.right - r.left) * (r.bottom - r.top);
    if (area > b->second) *b = {w, area};
    return TRUE;
}

// Listens on a free local port and starts `vimp.exe nui` pointed at it and at the game's window.
void start() {
    if (g_proc || g_failed) return;
    if (g_exe.empty() || GetFileAttributesA(g_exe.c_str()) == INVALID_FILE_ATTRIBUTES) {
        g_failed = true;
        log("no vimp.exe to show resource pages (nui_host in vimp.ini, or VIMP_NUI_HOST); pages stay off");
        return;
    }
    std::pair<HWND, long> best{nullptr, 0};
    EnumWindows(findGame, reinterpret_cast<LPARAM>(&best));
    g_listen = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in a{};
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int len = sizeof a;
    if (g_listen == INVALID_SOCKET || bind(g_listen, reinterpret_cast<sockaddr*>(&a), sizeof a) != 0 || listen(g_listen, 1) != 0 ||
        getsockname(g_listen, reinterpret_cast<sockaddr*>(&a), &len) != 0) {
        g_failed = true;
        log("cannot open a local port for the pages");
        return;
    }
    u_long nb = 1;
    ioctlsocket(g_listen, FIONBIO, &nb);
    unsigned char rnd[16] = {};
    if (!BCRYPT_SUCCESS(BCryptGenRandom(nullptr, rnd, sizeof rnd, BCRYPT_USE_SYSTEM_PREFERRED_RNG))) {
        g_failed = true;
        log("no random numbers from Windows for the page window's secret; pages stay off");
        return;
    }
    static const char* hexd = "0123456789abcdef";
    g_token.clear();
    for (unsigned char c : rnd) { g_token += hexd[c >> 4]; g_token += hexd[c & 15]; }
    g_verified = false;
    char cmd[1024];
    snprintf(cmd, sizeof cmd, "\"%s\" nui --port %u --hwnd %llu --pid %lu --token %s", g_exe.c_str(), ntohs(a.sin_port),
             static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(best.first)), GetCurrentProcessId(), g_token.c_str());
    STARTUPINFOA si{};
    si.cb = sizeof si;
    PROCESS_INFORMATION pi{};
    if (!CreateProcessA(nullptr, cmd, nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr, nullptr, &si, &pi)) {
        g_failed = true;
        log("cannot start " + g_exe + " (error " + std::to_string(GetLastError()) + "); pages stay off");
        return;
    }
    CloseHandle(pi.hThread);
    g_proc = pi.hProcess;
    g_procId = pi.dwProcessId;
    log("started the page window: " + g_exe + " nui --port " + std::to_string(ntohs(a.sin_port)) + " (secret not logged)");
}

void closeAll(const char* why) {
    if (g_sock != INVALID_SOCKET) closesocket(g_sock);
    if (g_listen != INVALID_SOCKET) closesocket(g_listen);
    g_sock = g_listen = INVALID_SOCKET;
    if (g_proc) CloseHandle(g_proc);
    g_proc = nullptr;
    g_failed = true;
    log(why);
}

bool takeField(const char*& p, size_t& n, std::string& out) {
    if (n < 4) return false;
    uint32_t len;
    memcpy(&len, p, 4);
    p += 4;
    n -= 4;
    if (len > n) return false;
    out.assign(p, len);
    p += len;
    n -= len;
    return true;
}

}  // namespace

void init(const std::string& hostExe, void (*logFn)(const char*)) {
    g_exe = hostExe;
    g_log = logFn;
}

void page(const std::string& res, const std::string& path, const std::map<std::string, std::string>& files) {
    start();
    if (g_failed) return;
    for (auto& [p, bytes] : files) {
        if (p.size() > 4 && p.compare(p.size() - 4, 4, ".lua") == 0) continue;  // scripts stay here
        frame(TO_FILE, {&res, &p, &bytes});
    }
    frame(TO_PAGE, {&res, &path});
    g_pages.insert(res);
    log("page of " + res + ": " + path);
}

void drop(const std::string& res) {
    if (!g_pages.erase(res)) return;
    if (g_focusRes == res) focus(res, false, false);
    frame(TO_DROP, {&res});
}

bool hasPage(const std::string& res) { return g_pages.count(res) != 0; }

void message(const std::string& res, const std::string& json) {
    if (g_failed || !g_pages.count(res)) return;
    frame(TO_MESSAGE, {&res, &json});
}

void focus(const std::string& res, bool keyboard, bool cursor) {
    if (g_failed || !g_pages.count(res)) return;
    if (!keyboard && !cursor && g_focusRes != res) return;  // it held nothing
    g_focusRes = keyboard || cursor ? res : "";
    g_kb = keyboard;
    g_cursor = cursor;
    // The page window may take the foreground from us (Windows lets only the foreground process hand it on).
    if ((keyboard || cursor) && g_procId) AllowSetForegroundWindow(g_procId);
    std::string kb = keyboard ? "1" : "0", cu = cursor ? "1" : "0";
    frame(TO_FOCUS, {&res, &kb, &cu});
}

bool focused() { return !g_focusRes.empty(); }

void reply(uint32_t id, const std::string& text) {
    if (g_failed) return;
    std::string sid = std::to_string(id);
    frame(TO_REPLY, {&sid, &text});
}

void poll(const std::function<void(const std::string&, const std::string&, const std::string&, uint32_t)>& call) {
    if (!g_proc || g_failed) return;
    if (g_sock == INVALID_SOCKET) {
        DWORD code = 0;
        if (GetExitCodeProcess(g_proc, &code) && code != STILL_ACTIVE) {
            closeAll(("the page window ended (code " + std::to_string(code) + ") before it connected").c_str());
            return;
        }
        SOCKET s = accept(g_listen, nullptr, nullptr);
        if (s == INVALID_SOCKET) return;
        u_long nb = 1;
        ioctlsocket(s, FIONBIO, &nb);
        BOOL nd = TRUE;
        setsockopt(s, IPPROTO_TCP, TCP_NODELAY, reinterpret_cast<const char*>(&nd), sizeof nd);
        g_sock = s;
        g_verified = false;
        g_acceptedAt = GetTickCount64();
        g_in.clear();
    }
    // A connection that does not say the secret within 10 s: closed, and the port listens again.
    if (!g_verified && GetTickCount64() - g_acceptedAt > 10000) {
        log("a local connection did not say the page window's secret: closed");
        closesocket(g_sock);
        g_sock = INVALID_SOCKET;
        g_in.clear();
        return;
    }
    while (g_verified && !g_out.empty()) {
        int sent = send(g_sock, g_out.data(), static_cast<int>(std::min<size_t>(g_out.size(), 1 << 20)), 0);
        if (sent > 0) {
            g_out.erase(0, static_cast<size_t>(sent));
            continue;
        }
        if (WSAGetLastError() == WSAEWOULDBLOCK) break;
        closeAll("the page window went away (send)");
        return;
    }
    char buf[16384];
    while (true) {
        int got = recv(g_sock, buf, sizeof buf, 0);
        if (got > 0) {
            g_in.append(buf, static_cast<size_t>(got));
            continue;
        }
        if (got == 0 || WSAGetLastError() != WSAEWOULDBLOCK) {
            closeAll("the page window went away");
            return;
        }
        break;
    }
    while (g_in.size() >= 4) {
        uint32_t len;
        memcpy(&len, g_in.data(), 4);
        if (g_in.size() < 4 + static_cast<size_t>(len)) break;
        const char* p = g_in.data() + 4;
        size_t n = len;
        uint8_t kind = n ? static_cast<uint8_t>(*p) : 0;
        ++p;
        if (n) --n;
        if (!g_verified) {
            // The first frame: the page window's HELLO with our secret, or nothing more from this connection.
            std::string tok;
            if (kind == FROM_HELLO && takeField(p, n, tok) && tok == g_token) {
                g_verified = true;
                closesocket(g_listen);
                g_listen = INVALID_SOCKET;
                log("the page window connected and is ready");
            } else {
                log("a local connection without the page window's secret: closed");
                closesocket(g_sock);
                g_sock = INVALID_SOCKET;
                g_in.clear();
                return;
            }
        } else if (kind == FROM_CALL) {
            std::string res, name, body, id;
            if (takeField(p, n, res) && takeField(p, n, name) && takeField(p, n, body) && takeField(p, n, id))
                call(res, name, body, static_cast<uint32_t>(strtoul(id.c_str(), nullptr, 10)));
        } else if (kind == FROM_HELLO) {
            log("the page window is ready");
        }
        g_in.erase(0, 4 + static_cast<size_t>(len));
    }
}

void reset() {
    std::set<std::string> pages = g_pages;
    for (auto& r : pages) drop(r);
}

}  // namespace nui
