// Checks on what the server sends for client scripts, before it is used: resource names, the paths
// of a resource's files, file paths built from them, which blobs the script host takes, how much of
// its files it keeps, and what a script may hand a native as an untyped argument.
// Header-only and free of the game, so that script_guard_test.cpp can test it on its own.
#pragma once
#include <cctype>
#include <cstdint>
#include <filesystem>
#include <string>
#include <string_view>
#include <system_error>

namespace script_guard {

constexpr size_t kMaxResourceName = 64;
constexpr size_t kMaxFilePath = 260;

// A name Windows keeps for a device (CON, NUL, COM1...), alone or before an extension ("nul.txt").
inline bool isReservedDeviceName(std::string_view s) {
    std::string_view stem = s.substr(0, s.find('.'));
    while (!stem.empty() && (stem.back() == ' ')) stem.remove_suffix(1);
    std::string up;
    for (char c : stem) up.push_back(static_cast<char>(toupper(static_cast<unsigned char>(c))));
    if (up == "CON" || up == "PRN" || up == "AUX" || up == "NUL" || up == "CONIN$" || up == "CONOUT$") return true;
    if (up.size() == 4 && (up.compare(0, 3, "COM") == 0 || up.compare(0, 3, "LPT") == 0)) {
        char d = up[3];
        if (d >= '0' && d <= '9') return true;
    }
    // COM and LPT with a superscript digit (¹ ² ³ in UTF-8 and in Windows-1252).
    if (up.size() >= 4 && (up.compare(0, 3, "COM") == 0 || up.compare(0, 3, "LPT") == 0)) {
        std::string_view tail(up.data() + 3, up.size() - 3);
        if (tail == "\xC2\xB9" || tail == "\xC2\xB2" || tail == "\xC2\xB3" || tail == "\xB9" || tail == "\xB2" || tail == "\xB3")
            return true;
    }
    return false;
}

// A resource name: 1 to 64 of [A-Za-z0-9_-], and not a device name.
inline bool validResourceName(std::string_view s) {
    if (s.empty() || s.size() > kMaxResourceName) return false;
    for (char c : s) {
        bool ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-';
        if (!ok) return false;
    }
    return !isReservedDeviceName(s);
}

// The path of a file inside a resource: relative, '/' between parts, no empty, "." or ".." part, no
// drive, no backslash, no ':' (streams), no control character, no device name, no part ending in a
// dot or a space (Windows drops those), at most 260 bytes.
inline bool validResourceFile(std::string_view s) {
    if (s.empty() || s.size() > kMaxFilePath) return false;
    if (s.front() == '/') return false;
    size_t start = 0;
    while (start <= s.size()) {
        size_t end = s.find('/', start);
        if (end == std::string_view::npos) end = s.size();
        std::string_view part = s.substr(start, end - start);
        if (part.empty() || part == "." || part == "..") return false;
        if (part.back() == '.' || part.back() == ' ') return false;
        for (char c : part) {
            unsigned char u = static_cast<unsigned char>(c);
            if (u < 0x20 || u == 0x7F || c == '\\' || c == ':' || c == '*' || c == '?' || c == '"' || c == '<' || c == '>' || c == '|')
                return false;
        }
        if (isReservedDeviceName(part)) return false;
        start = end + 1;
    }
    return true;
}

// A manifest's ui_page as a file path: '/' for '\\', and no leading "./" or '/' (as the server writes
// its files' paths). Check the result with validResourceFile.
inline std::string normalizedPagePath(std::string_view s) {
    std::string p(s);
    for (char& c : p)
        if (c == '\\') c = '/';
    for (;;) {
        if (p.compare(0, 2, "./") == 0) p.erase(0, 2);
        else if (!p.empty() && p[0] == '/') p.erase(0, 1);
        else break;
    }
    return p;
}

// Whether `candidate`, once made absolute and resolved, is inside `base` (and is not `base` itself).
inline bool pathInside(const std::filesystem::path& base, const std::filesystem::path& candidate) {
    namespace fs = std::filesystem;
    std::error_code ec;
    fs::path b = fs::weakly_canonical(fs::absolute(base, ec), ec);
    if (ec) return false;
    fs::path c = fs::weakly_canonical(fs::absolute(candidate, ec), ec);
    if (ec) return false;
    fs::path rel = c.lexically_relative(b);
    if (rel.empty() || rel.is_absolute() || rel.has_root_name() || rel == ".") return false;
    return *rel.begin() != "..";
}

// The blob kinds the script host handles (proto/src/blob.rs): FILE, EVENT, START, STOP, STATE, CONVAR.
// 2-7: events, files, START, STOP, state, convars; 28: a file kept from an earlier visit (KIND_FILE_CACHED).
inline bool isScriptBlob(uint8_t kind) { return (kind >= 2 && kind <= 7) || kind == 28; }

// Whether the script host takes a blob: never while scripts are off (scripts=0 in vimp.ini).
inline bool acceptBlob(uint8_t kind, bool scriptsEnabled) { return scriptsEnabled && isScriptBlob(kind); }

// ---- how much of the server's files the client keeps (KIND_FILE) ----
// One file is at most a blob (4 MB, proto/src/blob.rs). Without these a server could send files, under
// new names, until the game ran out of memory.
constexpr size_t kMaxFilesBytes = 256u << 20;  // every resource's files together
constexpr size_t kMaxResourceFiles = 4096;     // files of one resource
constexpr size_t kMaxResources = 256;          // resources with files

struct FileBudget {
    size_t bytes = 0;  // kept now, every resource together

    // Whether a file of `newSize` bytes may be kept. `oldSize`: the file it replaces (0 when new);
    // `resourceFiles`: files its resource has now; `resources`: resources with files now.
    bool fits(size_t newSize, size_t oldSize, bool newFile, size_t resourceFiles, bool newResource, size_t resources) const {
        if (newResource && resources >= kMaxResources) return false;
        if (newFile && resourceFiles >= kMaxResourceFiles) return false;
        size_t rest = bytes >= oldSize ? bytes - oldSize : 0;
        return newSize <= kMaxFilesBytes && rest <= kMaxFilesBytes - newSize;
    }
    void kept(size_t newSize, size_t oldSize) { bytes = (bytes >= oldSize ? bytes - oldSize : 0) + newSize; }
    void dropped(size_t size) { bytes = bytes >= size ? bytes - size : 0; }
};

// ---- an untyped (`a`) native argument given as a plain number ----
// The native table cannot say whether such an argument is a value or a pointer, and the native may read or
// write through it. Cut to 32 bits it cannot name memory above 4 GB; below 4 GB a process still has some
// (never in the first 64 KB). `committed(address)` says whether this process has memory there: such a number
// is not handed over (the native gets 0).
constexpr uint32_t kLowestAddress = 0x10000;

template <typename Committed>
inline bool numberNamesMemory(uint32_t v, Committed committed) {
    return v >= kLowestAddress && committed(v);
}

// ---- strings handed to natives ----
// A native may write into a string it is given (an out buffer). Each string is copied into an arena with
// kStringSlack zeroed bytes after it, and the arena ends in memory nothing may touch: what a native writes
// past a string lands in our own scratch, never in the heap.
constexpr size_t kStringSlack = 4096;
constexpr size_t kMaxNativeString = 1u << 20;

// Where the next string of `n` bytes goes in an arena of `cap` bytes with `used` taken, or SIZE_MAX when
// it does not fit with its slack. Strings start 16 bytes apart.
inline size_t arenaPlace(size_t used, size_t cap, size_t n) {
    if (used > cap) return static_cast<size_t>(-1);
    size_t at = (used + 15) & ~static_cast<size_t>(15);
    if (n > kMaxNativeString || at > cap || cap - at < n + kStringSlack) return static_cast<size_t>(-1);
    return at;
}

}  // namespace script_guard
