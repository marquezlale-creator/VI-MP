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

Each item was written anew for VI:MP, with tests (Rust, the client's pure C++ with g++ and MSVC, and a smoke test of
a real server and bots in CI); `THIRD_PARTY.md` lists where each idea came from.

**Robustness and security**

| What | Why it matters | Where |
|---|---|---|
| Watchdog on server scripts: 50M Lua instructions per call, 256 MB per resource | One `while true do end` froze the whole server for everyone | `server/src/script.rs` |
| Limits before joining: INFO 10/s and HELLO 5/s per address, 5 wrong passwords lock an address for a minute | A forged address made the server an amplifier; passwords could be guessed at full speed | `server/src/guard.rs` |
| A stateless CHALLENGE: every newer client proves its address before it gets a place | A forged address took a place, got resources, or put a player out with a "new session" HELLO | `server/src/lib.rs`, `proto` |
| The password proved with SHA-256 of a salt, never sent | It crossed the network in clear | `proto`, `client/sha256.h` |
| MOVE at 60/s per entity and only at real places; a game that never acks is put out | A flood of poses was relayed to everyone near | `server/src/lib.rs` |
| Impossible jumps of a player's position logged | An anti-cheat signal, with no false refusals | `server/src/lib.rs` |
| Clean, unique player names | Control characters broke the chat; two players could share a `vimp:<name>` identifier | `server/src/lib.rs` |
| A secret on the local NUI socket | Another program on the PC could read the pages' files and call their callbacks | `client/nui.cpp`, `cli/src/nui.rs` |
| No programs or archives sent to players from a resource | A `.dll` in `files` went to every game | `server/src/manager.rs` |

**Networking and performance**

| What | Why it matters | Where |
|---|---|---|
| Far players at a slower rate in a crowd (nearest 20 at full rate) | Each client got N × 20 poses a second | `server/src/lib.rs` |
| Voice: each listener hears its 8 nearest talkers | Every game mixed every stream in a crowd | `server/src/lib.rs` |
| Resource files kept between visits, sent as hashes | Every join sent every file again (168 KB became 1.7 KB in the tests) | `client/filecache.h`, `server/src/lib.rs` |
| A session kept when the router changes port (REBIND) | The player was dropped and joined again | `proto`, `server`, `client/vimp.cpp` |
| UPnP port forwarding with double-NAT detection (`sv_upnp 1`) | Hosts had to open ports by hand | `server/src/upnp.rs` |
| Driverless vehicles go to who is near them | A car stayed with an owner 1 km away; a kept car was never picked up | `server/src/lib.rs` |
| Rooms: NAT punching through an introducer (`vimp-introducer`, `sv_introducer`, `room:<code>@host`) | A host behind CGNAT or with UPnP off could not be reached at all | `proto/src/rendezvous.rs`, `server/src/introducer.rs`, `client/rendezvous.h` |
| Masterlist heartbeats signed with the server's Ed25519 key (`server.key`) | Anyone could post a heartbeat in a server's name | `server/src/master.rs` |
| Shared people and traffic (`vimp_population`, off by default): one host per area, the others see its NPCs | Every game had its own NPCs, or none | `server/src/lib.rs`, `client/popshare.h`, docs/POPULATION.md |

**FiveM compatibility and features**

| What | Where |
|---|---|
| A database with oxmysql's surface: `MySQL.*` (callbacks, `.await`), `MySQL.Async`/`Sync`, `exports.oxmysql`, SQLite | `server/src/db.rs`, `prelude.lua` |
| Server KVP (`SetResourceKvp`...), written atomically | `server/src/kvp.rs` |
| `fxmanifest.lua` run as Lua (variables, `if`, loops) | `server/src/resources.rs` |
| `StartResource`, `StopResource`, `onResourceStarting`, `onResourceListRefresh` | `server/src/script.rs` |
| `baseevents:onPlayerKilled` / `onPlayerDied` from the server | `server/src/script.rs` |
| `NetworkGetEntityOwner`, `GetEntityType` | `prelude_compat.lua` |
| `CreateVehicle` and `CreatePed` on the server, `DeleteEntity` | `server/src/lib.rs`, `prelude_compat.lua` |
| Discord status: `SetRichPresence`, `SetDiscordAppId`, `SetDiscordRichPresence*` (shown by the launcher) | `cli/src/discord.rs`, `client/status.h` |
| PvP state in each player's state bag (`pvpPassive`, `pvpTeam`) | `server/src/lib.rs` |
| `worldsync`: one clock and weather for everyone, optional weather cycle | `testdata/example/resources/worldsync` |
| `wantedshare`, `revive` and `races` (optional resources; server side tested, client not tried in the game) | `testdata/example/resources` |
| `vimpkey:`: a signed player key nobody can replay; join codes (`vimp code`) | `proto/src/identity.rs`, `proto/src/joincode.rs` |

**Tools and operations**

| What | Where |
|---|---|
| CI on every push: tests and clippy (Linux), client tests (g++ and MSVC), vimp.asi built on Windows, a smoke test, game-data and licence checks | `.github/workflows/ci.yml`, `tools/`, `deny.toml` |
| `vimp-bot --audit`: grades a server's sync, exit 1 on a FAIL | `bot/src/audit.rs` |
| `vimp_record`: every player's path, for `vimp-bot --replay` | `server/src/lib.rs` |
| Tick time (p50/p99/worst) on the stats line, `resmon`, `quit` | `server/src/main.rs` |
| The server list shows description, tags, game type, uptime, PvP rule; `vimp servers --best` | `proto`, `cli/src/main.rs` |
| `vimp play --wait` / `vimp status` say the game's state (connected, refused and why) | `client/status.h`, `cli/src/gamestatus.rs` |
| `vimp` warns when the game is not build 1.0.2.1 | `cli/src/runtime.rs` |
| `conn_lost_retry=1`: join the server again with backoff instead of staying out (idea from Kerosene) | `client/netlost.h` |
| A hardened systemd service for Linux hosts | `examples/systemd/` |

## Still to do outside this repository

- **Try the new client parts in the game**: docs/INGAME-TESTS.md lists each check and the log lines to look for.
- **Run the services**: `vimp-masterlist` at masterlist.vimp.app (with `--require-signed` once servers updated) and a
  `vimp-introducer` on a public machine; `examples/systemd/` has hardened units for both.

## Not done, and why

1. **Replacing `license:`** with the signed key: done as an option, `vimp_license_from_key 1` (docs/IDENTITY.md).
   Off by default: turning it on changes every keyed player's `license:`, so a server moves its data first (the old
   value comes as `license_old:`, and bans by it still hold). A server the player is connected to can still relay
   another server's challenge in real time (it would take a key infrastructure to stop).
2. **Shared traffic and pedestrians** (ReVIved-MP, sixm, gecko-vimp, GotTwoApples): done as an option,
   `vimp_population` (docs/POPULATION.md); the default stays a world with players only (FIVEM-COMPAT decision 3).
   The client side needs trying in the game (what NPCs do besides moving is not sent).
3. **NAT punching and a relay** (sixm, gecko-vimp, Kerosene, Menyoo): done. `vimp-introducer`, `sv_introducer`
   and `room:<code>@<introducer>` punch through; `vimp-introducer --relay <ip>` passes the game for players whose
   punching fails (docs/INTRODUCER.md). Someone has to run one on a public machine and pay its bandwidth.
4. **Signed masterlist heartbeats** (sixm, gecko-vimp): done end to end: servers sign (`server.key`) and
   `vimp-masterlist`, the list service now in this repository, checks them (`--require-signed` takes no other);
   the masterlist at masterlist.vimp.app has to run it. Signed updates are ready and off until the owners make a release key
   (`docs/UPDATES.md`).
5. **Server-made entities**: done for vehicles, people and objects (`CreateVehicle`, `CreatePed`, `CreateObject`,
   FIVEM-COMPAT.md); the copies in the game are made with ViceHook's spawn functions and need trying in the game.
6. **Races and language packs**: done. Races are the optional resource `races` (docs/RESOURCES.md; its blips need
   trying in the game); the launcher speaks English, Romanian and Spanish (`launcher/i18n.js`, Settings > Language).
