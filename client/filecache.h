// Resource files kept between visits (proto/src/blob.rs KIND_HELLO_CACHE, KIND_FILE_CACHED, KIND_FILE_WANT): each
// file under the hex of its SHA-256, so a file is the same whatever server sent it, and a kept file is used only
// when its bytes still hash to what the server says. At most `maxBytes` in all: past it the oldest files go.
// Pure C++ (std::filesystem), no game: tested by filecache_test.cpp. The idea comes from gecko-vimp.
#pragma once

#include <algorithm>
#include <array>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <string>
#include <system_error>
#include <vector>

#include "sha256.h"

namespace filecache {

inline std::string hex(const std::array<uint8_t, 32>& h) {
    static const char* k = "0123456789abcdef";
    std::string s;
    for (uint8_t b : h) { s += k[b >> 4]; s += k[b & 15]; }
    return s;
}

// The first 8 bytes of a hash, little-endian, as KIND_HELLO_CACHE lists files.
inline uint64_t prefix(const std::array<uint8_t, 32>& h) {
    uint64_t v = 0;
    for (int i = 7; i >= 0; --i) v = (v << 8) | h[i];
    return v;
}

class Cache {
public:
    Cache() = default;
    Cache(std::filesystem::path dir, uint64_t maxBytes) : dir_(std::move(dir)), max_(maxBytes) {}

    bool enabled() const { return !dir_.empty(); }

    // The prefixes of the files kept (named as 64 hex digits; anything else in the folder is left alone).
    std::vector<uint64_t> list(size_t most) const {
        std::vector<uint64_t> out;
        std::error_code ec;
        if (!enabled()) return out;
        for (auto& e : std::filesystem::directory_iterator(dir_, ec)) {
            if (out.size() >= most) break;
            std::array<uint8_t, 32> h{};
            if (e.is_regular_file(ec) && parse(e.path().filename().string(), h)) out.push_back(prefix(h));
        }
        return out;
    }

    // The kept file with this hash, if its bytes still hash to it.
    bool get(const std::array<uint8_t, 32>& h, std::string& out) const {
        if (!enabled()) return false;
        std::ifstream f(dir_ / hex(h), std::ios::binary);
        if (!f) return false;
        std::string bytes((std::istreambuf_iterator<char>(f)), std::istreambuf_iterator<char>());
        if (sha::sha256(reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size()) != h) return false;
        out = std::move(bytes);
        return true;
    }

    // Keeps a file (written beside, then renamed: never half a file), then makes room if the folder is too big.
    void put(const std::string& bytes) {
        if (!enabled() || bytes.size() > max_) return;
        auto h = sha::sha256(reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size());
        std::error_code ec;
        std::filesystem::create_directories(dir_, ec);
        auto path = dir_ / hex(h);
        if (std::filesystem::exists(path, ec)) return;
        auto tmp = path;
        tmp += ".tmp";
        {
            std::ofstream f(tmp, std::ios::binary | std::ios::trunc);
            if (!f) return;
            f.write(bytes.data(), static_cast<std::streamsize>(bytes.size()));
            if (!f) return;
        }
        std::filesystem::rename(tmp, path, ec);
        if (ec) std::filesystem::remove(tmp, ec);
        trim();
    }

private:
    static bool parse(const std::string& name, std::array<uint8_t, 32>& h) {
        if (name.size() != 64) return false;
        auto nib = [](char c) -> int {
            if (c >= '0' && c <= '9') return c - '0';
            if (c >= 'a' && c <= 'f') return c - 'a' + 10;
            return -1;
        };
        for (int i = 0; i < 32; ++i) {
            int a = nib(name[2 * i]), b = nib(name[2 * i + 1]);
            if (a < 0 || b < 0) return false;
            h[i] = static_cast<uint8_t>(a * 16 + b);
        }
        return true;
    }

    // Oldest first, until the kept files fit in max_.
    void trim() {
        struct F { std::filesystem::path p; uint64_t size; std::filesystem::file_time_type t; };
        std::vector<F> files;
        uint64_t total = 0;
        std::error_code ec;
        for (auto& e : std::filesystem::directory_iterator(dir_, ec)) {
            std::array<uint8_t, 32> h{};
            if (!e.is_regular_file(ec) || !parse(e.path().filename().string(), h)) continue;
            F f{e.path(), static_cast<uint64_t>(e.file_size(ec)), e.last_write_time(ec)};
            total += f.size;
            files.push_back(std::move(f));
        }
        if (total <= max_) return;
        std::sort(files.begin(), files.end(), [](const F& a, const F& b) { return a.t < b.t; });
        for (auto& f : files) {
            if (total <= max_) break;
            if (std::filesystem::remove(f.p, ec)) total -= f.size;
        }
    }

    std::filesystem::path dir_;
    uint64_t max_ = 0;
};

}  // namespace filecache
