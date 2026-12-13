// sha256_test: sha256.h's SHA-256 against FIPS 180-4's examples, and the password proof against the vector the
// Rust side checks (proto/src/lib.rs, the_password_proof_is_what_vimp_asi_computes). No game.
#include "sha256.h"

#include <cstdio>
#include <string>

static int g_fail = 0;
static void check(bool ok, const char* what) {
    std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) ++g_fail;
}
static std::string hex(const std::array<uint8_t, 32>& d) {
    static const char* k = "0123456789abcdef";
    std::string s;
    for (uint8_t b : d) { s += k[b >> 4]; s += k[b & 15]; }
    return s;
}
static std::string of(const std::string& s) { return hex(sha::sha256(reinterpret_cast<const uint8_t*>(s.data()), s.size())); }

int main() {
    check(of("") == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "empty");
    check(of("abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "abc");
    check(of("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq") ==
              "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
          "two blocks");
    check(of(std::string(1000, 'a')).rfind("41edece42d63e8d9", 0) == 0, "many blocks");
    uint8_t salt[16];
    for (int i = 0; i < 16; ++i) salt[i] = static_cast<uint8_t>(i);
    check(hex(sha::passwordProof(salt, "hunter2")) == "be4652d4584ce2269f8025f776b926c1f5a8315b155a080935ad080694801492",
          "the password proof is the server's");
    return g_fail ? 1 : 0;
}
