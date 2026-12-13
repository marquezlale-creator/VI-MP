// script_guard_test: the checks on what the server sends for client scripts (script_guard.h) and the
// Lua libraries client scripts get (script_sandbox.cpp). No game, no server.
//
//   script_guard_test        exit code 0 when every check passes
#include <windows.h>

#include <cstdio>
#include <filesystem>
#include <string>

#include "script_guard.h"
#include "script_sandbox.h"

extern "C" {
#include "lauxlib.h"
#include "lua.h"
#include "lualib.h"
}

namespace {

int g_failed = 0;

void check(bool ok, const char* what) {
    if (!ok) {
        ++g_failed;
        printf("FAIL %s\n", what);
    }
}

void names() {
    using script_guard::validResourceName;
    for (const char* ok : {"hello", "native-prompt", "pma-test", "vimp_trainer", "A1", "x"}) check(validResourceName(ok), ok);
    const std::string bad[] = {"",
                               "..",
                               "..\\..\\x",
                               "../x",
                               "a/b",
                               "a\\b",
                               "a.b",
                               "c:x",
                               "a:stream",
                               std::string("a\0b", 3),
                               "a b",
                               "CON",
                               "nul",
                               "com1",
                               "LPT9",
                               std::string(65, 'a'),
                               "\xC3\xA9"};
    for (const auto& b : bad) check(!validResourceName(b), ("name refused: " + b).c_str());
    check(validResourceName(std::string(64, 'a')), "64 characters");
}

void files() {
    using script_guard::validResourceFile;
    for (const char* ok : {"client.lua", "html/index.html", "html/js/app.js", "a b/c d.png", "__vimp_ui_page", "x.min.js"})
        check(validResourceFile(ok), ok);
    const std::string bad[] = {"",
                               "/abs.lua",
                               "../x.lua",
                               "a/../../x",
                               "a/./b",
                               "a//b",
                               "a\\b.lua",
                               "..\\x",
                               "C:/x.lua",
                               "c:x",
                               "file.lua:stream",
                               std::string("a.lua\0.txt", 10),
                               "nul",
                               "html/con.html",
                               "html/aux",
                               "dir./x",
                               "x ",
                               "a?b",
                               "a|b",
                               std::string(261, 'a')};
    for (const auto& b : bad) check(!validResourceFile(b), ("file refused: " + b).c_str());
    using script_guard::normalizedPagePath;
    check(normalizedPagePath("html\\index.html") == "html/index.html", "page: backslashes");
    check(normalizedPagePath("./html/index.html") == "html/index.html", "page: ./");
    check(normalizedPagePath("/html/index.html") == "html/index.html", "page: /");
    check(!validResourceFile(normalizedPagePath("../index.html")), "page: .. refused");
    check(!validResourceFile(normalizedPagePath("https://example.com/")), "page: URL refused");
}

void containment() {
    namespace fs = std::filesystem;
    fs::path base = fs::temp_directory_path() / ("vimp-guard-test-" + std::to_string(GetCurrentProcessId()));
    std::error_code ec;
    fs::create_directories(base / "sub", ec);
    using script_guard::pathInside;
    check(pathInside(base, base / "vimp-kvp-hello.txt"), "inside: a file");
    check(pathInside(base, base / "sub" / "x.txt"), "inside: a folder down");
    check(pathInside(base, base / "missing" / "x.txt"), "inside: a folder that does not exist");
    check(!pathInside(base, base / "vimp-kvp-..\\..\\..\\x.txt"), "outside: .. through a name");
    check(!pathInside(base, base / ".." / "x.txt"), "outside: ..");
    check(!pathInside(base, base / "sub" / ".." / ".." / "x.txt"), "outside: .. twice");
    check(!pathInside(base, base), "the folder itself");
    check(!pathInside(base, base.root_path() / "Windows" / "x.txt"), "outside: another absolute path");
    check(!pathInside(base, fs::path(base.string() + "-other") / "x.txt"), "outside: a sibling with the same start");
    fs::remove_all(base, ec);
}

void gate() {
    using script_guard::acceptBlob;
    for (uint8_t k : {2, 3, 4, 5, 6, 7, 28}) {
        check(acceptBlob(k, true), "scripts on: script blob taken");
        check(!acceptBlob(k, false), "scripts off: script blob ignored");
    }
    for (int i : {0, 1, 8, 9, 10, 11, 255}) {
        uint8_t k = static_cast<uint8_t>(i);
        check(!acceptBlob(k, true), "not a script blob");
        check(!acceptBlob(k, false), "not a script blob (off)");
    }
}

void budget() {
    using namespace script_guard;
    FileBudget b;
    check(b.fits(4u << 20, 0, true, 0, true, 0), "budget: a first file");
    b.kept(4u << 20, 0);
    check(b.bytes == (4u << 20), "budget: counted");
    check(b.fits(1, 4u << 20, false, 1, false, 1), "budget: a file replaced by a smaller one");
    b.kept(1, 4u << 20);
    check(b.bytes == 1, "budget: the old size is given back");
    b.bytes = kMaxFilesBytes - 10;
    check(b.fits(10, 0, true, 5, false, 3), "budget: up to the limit");
    check(!b.fits(11, 0, true, 5, false, 3), "budget: past the limit refused");
    check(b.fits(11, 1, false, 5, false, 3), "budget: past the limit, but replacing");
    check(!b.fits(static_cast<size_t>(-1), 0, true, 5, false, 3), "budget: no overflow");
    b.bytes = 0;
    check(!b.fits(1, 0, true, kMaxResourceFiles, false, 1), "budget: too many files in a resource");
    check(b.fits(1, 0, false, kMaxResourceFiles, false, 1), "budget: replacing one of them");
    check(!b.fits(1, 0, true, 0, true, kMaxResources), "budget: too many resources");
    check(b.fits(1, 0, true, 0, false, kMaxResources), "budget: a file of a resource we have");
    b.bytes = 5;
    b.dropped(9);
    check(b.bytes == 0, "budget: never below zero");
}

void untyped() {
    using namespace script_guard;
    auto all = [](uint32_t) { return true; };
    auto none = [](uint32_t) { return false; };
    check(!numberNamesMemory(0, all) && !numberNamesMemory(1, all) && !numberNamesMemory(0xFFFF, all), "number: the first 64 KB is never memory");
    check(numberNamesMemory(0x10000, all) && numberNamesMemory(0x3F800000, all) && numberNamesMemory(0xFFFFFFFFu, all),
          "number: memory there, refused");
    check(!numberNamesMemory(0x10000, none) && !numberNamesMemory(0x7FFE0000, none), "number: no memory there, a value");
    // A real address of this process, cut to 32 bits, when it is below 4 GB.
    auto committed = [](uint32_t v) {
        MEMORY_BASIC_INFORMATION mbi{};
        return VirtualQuery(reinterpret_cast<void*>(static_cast<uintptr_t>(v)), &mbi, sizeof mbi) && mbi.State == MEM_COMMIT;
    };
    void* low = VirtualAlloc(reinterpret_cast<void*>(0x20000000), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (low) {
        check(numberNamesMemory(0x20000000u, committed) && numberNamesMemory(0x20000FFFu, committed), "number: our own page below 4 GB");
        VirtualFree(low, 0, MEM_RELEASE);
        check(!numberNamesMemory(0x20000000u, committed), "number: the page freed, a value again");
    }

    check(arenaPlace(0, 1u << 20, 10) == 0, "arena: the first string");
    check(arenaPlace(11, 1u << 20, 10) == 16, "arena: 16 bytes apart");
    check(arenaPlace(0, kStringSlack + 10, 10) == 0, "arena: fits exactly with its slack");
    check(arenaPlace(0, kStringSlack + 9, 10) == static_cast<size_t>(-1), "arena: no room for the slack");
    check(arenaPlace(1u << 20, 1u << 20, 0) == static_cast<size_t>(-1), "arena: full");
    check(arenaPlace(0, 8u << 20, kMaxNativeString + 1) == static_cast<size_t>(-1), "arena: a string too long");
    check(arenaPlace(static_cast<size_t>(-8), 1u << 20, 1) == static_cast<size_t>(-1), "arena: no overflow");
}

// Runs `code` in a sandboxed state; true when it returns true.
bool lua(const char* code) {
    lua_State* L = luaL_newstate();
    script_sandbox::open(L);
    bool ok = false;
    if (luaL_loadstring(L, code) == LUA_OK && lua_pcall(L, 0, 1, 0) == LUA_OK) ok = lua_toboolean(L, -1) != 0;
    else printf("  lua: %s\n", lua_tostring(L, -1));
    lua_close(L);
    return ok;
}

void sandbox() {
    check(lua("return io == nil"), "no io");
    check(lua("return package == nil and require == nil"), "no package, no require");
    check(lua("return loadfile == nil and dofile == nil and loadstring == nil"), "no loadfile, dofile, loadstring");
    check(lua("return ffi == nil"), "no ffi");
    check(lua("return type(debug) == 'table' and type(debug.traceback) == 'function'"), "debug.traceback stays");
    check(lua("local n = 0 for k in pairs(debug) do n = n + 1 end return n == 1"), "debug has traceback only");
    check(lua("return debug.getinfo == nil and debug.getupvalue == nil and debug.setmetatable == nil and debug.sethook == nil"),
          "no other debug functions");
    check(lua("return os.execute == nil and os.getenv == nil and os.remove == nil and os.rename == nil and os.exit == nil "
              "and os.tmpname == nil and os.setlocale == nil"),
          "os without the process and file parts");
    check(lua("return type(os.time()) == 'number' and type(os.clock()) == 'number' and type(os.date('%Y')) == 'string' "
              "and os.difftime(2, 1) == 1"),
          "os clock functions stay");
    check(lua("return string.dump == nil and ('').dump == nil"), "no string.dump");
    check(lua("local f, e = load('\\27Lua\\84\\0') return f == nil and type(e) == 'string'"), "bytecode refused by load");
    check(lua("local f = load('\\27Lua', 'x', 'b') return f == nil"), "mode b asked for: still refused");
    check(lua("local f = load('return 1 + 1') return f and f() == 2"), "text chunks load");
    check(lua("local env = {x = 5} local f = load('return x', 'c', 't', env) return f() == 5"), "load with an env");
    check(lua("local f, e = pcall(error, 'x') return debug.traceback('m'):find('m') ~= nil"), "traceback works");
    check(lua("local L = package and package.loaded return L == nil"), "no package.loaded");
}

}  // namespace

int main() {
    names();
    files();
    containment();
    gate();
    budget();
    untyped();
    sandbox();
    if (g_failed) {
        printf("%d check(s) failed\n", g_failed);
        return 1;
    }
    printf("script_guard_test: all checks passed\n");
    return 0;
}
