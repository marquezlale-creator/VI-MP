// The player's key (proto/src/identity.rs): an Ed25519 key made once from 32 random bytes kept in vimp-identity.key
// beside vimp.ini, never sent. Each answer to a server's CHALLENGE carries the public key and a signature of
// "vimp-identity-v1" | salt; the server gives the player the identifier vimpkey:<hash of the key>, which nobody who
// saw a HELLO can claim. Uses Orson Peters' ed25519 (third_party/ed25519, zlib). Pure C++ but for the random bytes,
// which the caller gives; tested by identity_test.cpp against the Rust side's vector.
#pragma once

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

#include "ed25519.h"

namespace identity {

constexpr uint8_t ID_ED25519 = 1;

struct Key {
    unsigned char pk[32] = {};
    unsigned char sk[64] = {};
    bool ok = false;
};

inline Key fromSeed(const unsigned char seed[32]) {
    Key k;
    ed25519_create_keypair(k.pk, k.sk, seed);
    k.ok = true;
    return k;
}

// The identity block for HELLO, after its flags: tag, public key, signature of the salt.
inline std::vector<uint8_t> block(const Key& k, const uint8_t salt[16]) {
    static const char kTag[] = "vimp-identity-v1";
    unsigned char msg[sizeof kTag - 1 + 16];
    std::memcpy(msg, kTag, sizeof kTag - 1);
    std::memcpy(msg + sizeof kTag - 1, salt, 16);
    unsigned char sig[64];
    ed25519_sign(sig, msg, sizeof msg, k.pk, k.sk);
    std::vector<uint8_t> v{ID_ED25519};
    v.insert(v.end(), k.pk, k.pk + 32);
    v.insert(v.end(), sig, sig + 64);
    return v;
}

inline bool parseHex(const std::string& s, unsigned char out[32]) {
    if (s.size() < 64) return false;
    for (int i = 0; i < 32; ++i) {
        unsigned v = 0;
        if (std::sscanf(s.c_str() + 2 * i, "%2x", &v) != 1) return false;
        out[i] = static_cast<unsigned char>(v);
    }
    return true;
}

// The key in `file`, made (and written, beside then renamed) when there is none. `rng` fills bytes with random ones;
// false: none to be had (then no key: HELLO goes without one).
inline Key loadOrMake(const std::filesystem::path& file, bool (*rng)(unsigned char*, size_t)) {
    unsigned char seed[32];
    {
        std::ifstream f(file);
        std::string s;
        if (f && std::getline(f, s) && parseHex(s, seed)) return fromSeed(seed);
    }
    if (!rng || !rng(seed, sizeof seed)) return {};
    static const char* hexd = "0123456789abcdef";
    std::string s;
    for (unsigned char c : seed) { s += hexd[c >> 4]; s += hexd[c & 15]; }
    std::error_code ec;
    auto tmp = file;
    tmp += ".tmp";
    {
        std::ofstream f(tmp, std::ios::trunc);
        if (!f) return fromSeed(seed);  // kept for this run at least
        f << s << "\n";
    }
    std::filesystem::rename(tmp, file, ec);
    return fromSeed(seed);
}

}  // namespace identity
