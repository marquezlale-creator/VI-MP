# Other GTA VI multiplayer projects, compared (2026-12-13)

Eleven public projects were read, code and not only READMEs, to find what VI:MP lacks and to see which is the most
developed. Nothing from them was run. Each was looked at as a shallow clone of its default branch on 2026-12-13;
history counts come from a blobless clone. Every project here is between a few days and three weeks old, so all of
this moves fast.

## At a glance

| Project | What it is | Licence | Commits / authors / tags | Code (approx.) | Tests | Runs in the game | Score |
|---|---|---|---|---|---|---|---|
| [traidy2222/sixm](https://github.com/traidy2222/sixm) | Rust mod for larp + dedicated server, Luau resources | GPL-3.0 | 278 / 5 / 197 | 120k lines Rust | ~706 | Yes, released ("p11"): players, cars, fights, traffic and NPCs, voice, radio, time and weather | **8** |
| [ReVIvedMP/ReVIved-MP](https://github.com/ReVIvedMP/ReVIved-MP) | Rust client DLL + pure server, hub, launcher | GPL-3.0 | 1099 / 6 / 7 | 40k lines Rust | ~252 | Yes, the furthest in world sync (traffic, peds, police, weather); crashes seen in 3-PC sessions | **8** |
| [bcortezf/VI-MP](https://github.com/bcortezf/VI-MP) (this project's upstream) | C++ ViceHook client + Rust server, FiveM-compatible Lua | GPL-3.0 | 266 / 3 / 30 | 50k lines | 230+ Rust, 11 client suites | Yes: players, bots, cars, aiming and shooting, voice, NUI | **8** |
| [Geckomacabre/vimp](https://github.com/Geckomacabre/vimp) | Rust ASI + server, Lua resources, Cloudflare master list | Source-available, not free (GPL up to c4a47fe) | 193 / 3 / 23 | 51k lines Rust | ~388 | Partly: host/join, walking, driving, clothes seen; much "written, not confirmed" | **7** |
| [TideOPL/GotTwoApples](https://github.com/TideOPL/GotTwoApples) | DX12 trainer (Menyoo fork) with co-op, UDP server | GPL-3.0 + attribution terms | 15 / 3 / 3 | 140k lines Rust (mostly trainer) | ~459 | Yes, up to 8 players; co-op is "experimental" | **5** |
| [Satanas1275/Kerosene-multiplayer](https://github.com/Satanas1275/Kerosene-multiplayer) | Co-op addon over third-party relays | CC BY-NC-SA 4.0 | 54 / 3 / 3 | 14k lines Rust | ~140 | Yes: positions, cars, host's clock, weather and wanted level | **4** |
| [DerpyLeader/SixM](https://github.com/DerpyLeader/SixM) | Server, Lua resources, launcher | MIT | 50 / 6 / 4 | 26k lines Rust | ~249 | No (its README says so) | **4** |
| [vyksav/4PlayersCoop](https://github.com/vyksav/4PlayersCoop) | Shared-screen local co-op (no network) | GPL-3.0 | 26 / 1 / 3 | 9k lines C++ | ~300 checks | Yes, local only | **4** |
| [TeamViceM/ViceM-Project](https://github.com/TeamViceM/ViceM-Project) | React/Tauri launcher against a mock backend | AGPL-3.0 | 3 / 1 / 0 | 6k Rust + UI | ~140 | No (all multiplayer is mocked) | **3** |
| [joeplenty/menyoo-dx12](https://github.com/joeplenty/menyoo-dx12) | DX12 trainer with co-op; core is closed | Proprietary core, MIT SDK | 83 / 1 / 57 | Headers, SDK, scripts | none in the repo | Claimed; the core is not in the repo | **2** |
| [grass-mp/grass](https://github.com/grass-mp/grass) ("Sawgrass") | Design docs and a prebuilt DLL | Unclear (proprietary in Cargo.toml) | 8 / 1 / 1 | No Rust source | none | Unknown: its README says the repo is a placeholder | **1** |

Score: how developed and complete each is as a multiplayer project, 1 to 10.

## Which is the best

- **The most developed overall: traidy2222/sixm.** It is released and plays in the game: walking, driving, fights,
  shared traffic and NPCs, voice, radio, time and weather. Hosts get UPnP, NAT punching, invite codes and a signed
  server list. It has the most tests and the most frequent releases. Its weak side is scripting: Luau with its own
  API, and FiveM resources only through a thin shim.
- **Close second: ReVIved-MP.** It has the most work behind it (over 1000 commits, 6 authors) and the deepest world
  sync, but sessions with three PCs still crash, and its code is uneven (one 8 000-line file).
- **The best for FiveM-style servers: VI:MP**, this project. No other one runs FiveM resources (`fxmanifest`,
  CfxLua, events, exports, state bags, ACE, deferrals) nearly as far. It is level with the two above in the game for
  players, cars and combat, and behind them in shared traffic and NPCs, which VI:MP leaves out on purpose (a world
  with players only).
- gecko-vimp was close to these, but its licence is no longer free, so nothing more can be taken from it.
- The rest are a trainer with co-op (GotTwoApples, Menyoo), a co-op addon (Kerosene), local co-op (4PlayersCoop) or
  not yet a game mod (SixM, ViceM, Sawgrass).

## What VI:MP took (this round)

Each item was written anew for VI:MP, with tests; `THIRD_PARTY.md` lists where each idea came from.

| What | Why it matters | Where |
|---|---|---|
| Watchdog on server scripts: 50M Lua instructions per call, 256 MB per resource (`vimp_script_instruction_limit`, `vimp_script_memory_mb`) | One `while true do end` froze the whole server for everyone | `server/src/script.rs` |
| Server KVP: `SetResourceKvp`, `GetResourceKvp*`, `DeleteResourceKvp`, `StartFindKvp`... in `kvp/<resource>.json`, atomic writes, `quit` | They existed only on the client; server resources that saved with them failed | `server/src/kvp.rs` |
| Limits before joining: INFO 10/s and HELLO 5/s per address, 5 wrong passwords lock an address for a minute | A forged address made the server an amplifier; passwords could be guessed at full speed | `server/src/guard.rs` |
| MOVE limited to 60/s per entity and to real places; a game that never acks is put out at 65 536 waiting items | A flood of poses was relayed to everyone near; a client could make the server keep data for it for good | `server/src/lib.rs` |
| Driverless vehicles go to who is near them (keep 150 m, release 250 m, 50 m margin); a kept vehicle is taken again | A car stayed with an owner who drove 1 km away, and a car the server kept was never picked up | `server/src/lib.rs` |
| `baseevents:onPlayerKilled` / `onPlayerDied` from the server | The server knew the killer but only wrote a chat line | `server/src/script.rs` |
| Clean, unique player names | Control characters broke the chat; two players could share a `vimp:<name>` identifier | `server/src/lib.rs` |
| `StartResource`, `StopResource`, cancelable `onResourceStarting`, `onResourceListRefresh` | Listed as missing in `docs/FIVEM-COMPAT.md` | `server/src/script.rs`, `manager.rs` |
| CI on Linux for every push: tests, clippy, client tests with no game, a check for game data | Tests ran only when a release was built | `.github/workflows/ci.yml`, `tools/` |
| A hardened systemd service | Only Pterodactyl was covered | `examples/systemd/` |
| `vimp play` / `vimp status` warn when the game is not 1.0.2.1 | Another build failed in odd ways in the game | `cli/src/runtime.rs` |

## Recommended next (not done here)

These need the client (C++, Windows, the game), which can't be built or tested without the game, or a larger
design. In order of value:

1. **Identity by signature** (sixm, Sawgrass). Today HELLO sends the install key in clear, so a server's owner can
   replay it and take that player's `license:` (and its ACE rights) on another server. The fix: an Ed25519 key per
   install, the server sends a nonce, the client signs "vimp-auth-v1 | nonce | server address", and the license
   becomes the hash of the public key. Needs a small client change (wire.h) and a protocol version.
2. **Password challenge** (ReVIved-MP): the server sends a salt, the client answers SHA-256(password || salt), so
   the password never crosses the network in clear.
3. **A connection cookie** (gecko-vimp): a HELLO without a valid stateless cookie gets a small CHALLENGE and nothing
   else, so a forged address can't take a slot, get resources, or drop a player with a "new session" HELLO.
4. **Time and weather from the server** (ReVIved-MP, sixm, gecko-vimp): a server clock (ms per game minute) and a
   weather with transitions, sent on join and on change; the client sets the clock only when more than a few game
   minutes off. The server part is simple; the client natives need checking in the game.
5. **Cached, hash-checked resource download** (gecko-vimp; listed in FIVEM-COMPAT): the welcome lists file hashes,
   the client asks only for what it lacks. Today every file is sent on every join.
6. **Send rates by rank in a crowd** (sixm): the nearest ~20 entities every tick, the others every 85-135 ms. sixm
   measured that this keeps 40 and 80 players at the same cost.
7. **Voice limits** (sixm): each listener hears the 8 nearest talkers; server-side whisper/normal/shout ranges.
8. **UPnP / NAT-PMP for `vimp host`** (sixm, GotTwoApples, Menyoo), with CGNAT detection, so hosts don't have to
   open ports by hand; later NAT punching with invite codes.
9. **Keeping a session across an address change** (GotTwoApples): a secret token in WELCOME, and a REBIND message
   after 3 s of silence, so a router changing ports does not drop and rejoin the player.
10. **A sync audit bot** (Kerosene's `synccheck`, gecko-vimp): `vimp-bot --audit` grading rates, gaps, impossible
    positions and duplicates, exiting 1 on failure, for CI and testers.
11. **SQLite with an oxmysql surface** (SixM), for ESX/QBCore-style resources.
12. **A game-to-launcher status file** (ViceM), so the window can show "connected" or "refused: wrong password".
