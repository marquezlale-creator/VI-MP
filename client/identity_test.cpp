// identity_test: identity.h with third_party/ed25519: RFC 8032's vector, the signature of a salt as the Rust side
// makes it (proto/src/identity.rs), and the key kept in its file. No game.
#include "identity.h"

#include <cstdio>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}
static std::string hex(const unsigned char* p, size_t n) {
    static const char* k = "0123456789abcdef";
    std::string s;
    for (size_t i = 0; i < n; ++i) { s += k[p[i] >> 4]; s += k[p[i] & 15]; }
    return s;
}
static bool fakeRng(unsigned char* p, size_t n) {
    for (size_t i = 0; i < n; ++i) p[i] = static_cast<unsigned char>(i * 7 + 3);
    return true;
}

int main() {
    unsigned char seed[32];
    identity::parseHex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", seed);
    auto k = identity::fromSeed(seed);
    check(hex(k.pk, 32) == "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "RFC 8032 public key");
    uint8_t salt[16];
    for (int i = 0; i < 16; ++i) salt[i] = static_cast<uint8_t>(i);
    auto b = identity::block(k, salt);
    check(b.size() == 97 && b[0] == identity::ID_ED25519, "the block: tag, key, signature");
    check(hex(b.data() + 33, 64) ==
              "830fb29a50800314354eaf5979a772755a6a5106fe0390e687f9798c4aac8fe17cfae4b88e8ad89e1c9191404919584591cc3228e6e4f699f49e97d8da7cb50f",
          "the signature of a salt is the Rust side's");
    namespace fs = std::filesystem;
    fs::path f = fs::temp_directory_path() / "vimp-identity-test.key";
    std::error_code ec;
    fs::remove(f, ec);
    auto made = identity::loadOrMake(f, fakeRng);
    auto again = identity::loadOrMake(f, nullptr);
    check(made.ok && again.ok && std::memcmp(made.pk, again.pk, 32) == 0, "made once, the same key after");
    check(!identity::loadOrMake(fs::temp_directory_path() / "vimp-none.key", nullptr).ok, "no file and no random bytes: no key");
    fs::remove(f, ec);
    return g_fail ? 1 : 0;
}
