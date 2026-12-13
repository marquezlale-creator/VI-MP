# ed25519 (Orson Peters)

From https://github.com/orlp/ed25519, commit b1f19fab4aebe607805620d25a5e42566ce46a0e, zlib licence
(`LICENSE.txt`). Only the files signing and verifying need: `seed.c` (the OS's random numbers), `key_exchange.c` and
`add_scalar.c` are left out; vimp.asi makes the seed itself (BCryptGenRandom). Unchanged otherwise.
Used by `client/identity.h` (the player's key, `docs/PROTOCOL.md`).
