# VI:MP

![VI:MP](design/screenshots/banner.png)

A multiplayer mode for GTA VI (Xbox Series 1.0.2.1) running under larp, in the spirit of FiveM and alt:V:
a dedicated server that holds the players, and a client plugin in each game. The goal is to run FiveM
resources (`fxmanifest.lua`, `server.cfg`, Lua client and server scripts, events, exports, state bags) with
as few changes as possible; `docs/FIVEM-COMPAT.md` says what works today and what does not.

**Early and experimental.** Today: other players, or bots, walk, drive, aim and shoot in your game with name
tags, a player list and a connection badge; a `vimp` command lists servers, hosts one and starts the game
connected; the server and the client run Lua resources.

This is a fan project. It is not affiliated with, endorsed by or connected to Rockstar Games or Take-Two
Interactive. It contains no game files and no game code: you need your own copy of the game. Screenshots show
the mod's own interface.

![The in-game interface: name tags, the player list, notices and the connection badge](design/screenshots/overlay.png)

| Part | What it is |
|---|---|
| `server/` | `vimp-server`: the dedicated server (Rust; Lua resources through mlua). Players, culling by distance, 20 Hz snapshots. |
| `bot/` | `vimp-bot`: fake players that walk in circles, for testing on one PC. |
| `proto/` | The wire protocol, shared by both (`docs/PROTOCOL.md`). |
| `client/` | `vimp.asi`: the client, a ViceHook plugin (C++). |
| `cli/` | `vimp`: install the client, list servers, host, and start the game connected (`vimp help`). |
| `launcher/` | The window (server list, connect), in HTML; not hosted by `vimp` yet. |
| `examples/` | Other ways to run the server: a Pterodactyl egg and node updater (`examples/README.md`). |
| `design/`, `assets/fonts/` | The identity: wordmark, palette, typefaces (`docs/IDENTITY.md`). |

## Needs

- A game layer running GTA VI 1.0.2.1: larp (larpcity/larp) or a fork of it (larp-amd, GIMZZY's...), VIctory or a
  fork of it (Raptor...), or Darner. `vimp.exe` finds which one is in the folder you give it; see
  [docs/RUNTIMES.md](docs/RUNTIMES.md). larp is the one VI:MP is tested on.
- ViceHook from the `larp-support` branch of https://github.com/ACDevkit/vicehook (MIT), built with CMake + MSVC.
- Rust (cargo) and Visual Studio 2022 Build Tools with CMake.

## Build and install

```
tools\build.cmd C:\vicehook
tools\install.cmd C:\larp C:\vicehook
```

`tools\fetch-vicehook.ps1` gets ViceHook the way a release does (the commit `release.yml` pins, with
`third_party\vicehook-patches` applied) and builds it in `vicehook` beside this repo (or `-Dest <folder>`);
`tools\fetch-opus.ps1` gets libopus for the voice chat. Then pass that folder to `build.cmd` and `install.cmd`.

`install.cmd` copies `ViceHook.dll`, `vimp.asi` and `vimp.ini` into `<larp>\mods\`. To take VI:MP out, delete
those three files.

`vimp.exe` does this by itself: when its window opens, and again before Connect, it puts `ViceHook.dll` and
`vimp.asi` (the ones beside it) into `<larp>\mods\` if they are missing or another version. If it cannot (the files
are not beside it, or an open game holds an older copy), it says why before the game starts.

## The window

Open `target\release\vimp.exe` (double click, or `vimp window` from a terminal). It lists your saved servers, the
ones running on this PC and the ones on your local network, with players and ping. Pick one and press Connect (or
Enter, or double click): it runs `vimp play` with your name and you land in freeroam. "Host server" sets up a server
(name, port, who can join, max players, password, spawn, resources to start, convars), saves it as a FiveM-style
`server.cfg` and runs it on this PC for as long as the window is open (`vimp host --cfg <file>` runs the same file); the star saves a server; "Direct connect" takes an IP:port. First tell it
where larp is: `vimp config larp <folder>` (and `vimp config game <game_scarlett_master.exe>` if larp has no
`game-dir.txt`).

## Play with `vimp`

```
vimp config larp C:\larp
vimp servers add Home 192.168.1.10
vimp servers                       (name, players and ping of each)
vimp play Home --resolution 2560x1440 --fg off
```

`vimp play` copies the client into `<larp>\mods` when it changed, then starts larp with those graphics and
the server, your name and freeroam. The client is there only while that game runs: when it closes, a small
`vimp mods-guard` takes ViceHook.dll and vimp.asi out again (and puts back another mod's ViceHook.dll it set
aside), so larp or VODKA opened on their own start without VI:MP. vimp.ini, your in-game settings, stays. Freeroam needs no save game: it starts a new game in a data folder of
its own (`<larp>\vimp\<name>\data`, your story is never touched; the autosaves the game writes there are
cleared before each start), ends the prologue and puts you at the
server's spawn point. `--save` starts freeroam from your save, `--story` plays your save as it is. A
launcher can call it with `--wait` and its own `LARP_*` variables, which are kept. `vimp host --lan --name Home --spawn x,y,z` runs the
server here; the spawn point is where freeroam players start.

## Updates

A release of VI:MP updates itself from this repo's [GitHub releases](https://github.com/bcortezf/VI-MP/releases).
When the window opens it asks for the latest release; if it is newer, it downloads its `*-windows-x64.zip`
(checking its SHA-256 against GitHub's digest and the release's `SHA256SUMS.txt`), puts the new files beside `vimp.exe` and restarts. Your `config.ini`, the
client's `vimp.ini` and the files already in the `server` folder (`server.cfg`, resources) are never
replaced. Settings > Updates (or `vimp config auto_update auto|notify|off`) picks whether it installs on
its own, only tells you, or never checks, and the channel: Stable (releases from `main`) or Beta (pre-releases
from `develop`, for testers; see [docs/UPDATES.md](docs/UPDATES.md)). "Check for updates" in the footer asks at any time. From a terminal:
`vimp update --check` says if there is a new one, `vimp update` installs it. A `vimp.exe` built from the
repo (`target\release`) does not update itself. It downloads with Windows' own `curl.exe` (HTTPS, only from this
repo's releases) and unzips with `tar.exe`; it checks the SHA-256 itself and installs nothing that does not match.

## Security and trust

What VI:MP does on your PC (files, network, processes, how it loads into the game, updates), what it never does
(no administrator rights, drivers, registry changes or telemetry), why SmartScreen or an antivirus may warn, how to
check a download (`SHA256SUMS.txt`, `gh attestation verify`) and how to report a vulnerability:
[docs/SECURITY.md](docs/SECURITY.md).

## Test on one PC

```
tools\test-bots.cmd
```

starts `vimp-server` on 127.0.0.1:7788 and three bots that wait for you, then walk in circles a few metres
from where you stand. Start the game; the badge in the corner turns green and the player list (F3) shows them once they are there.
`Larp\mods\vimp.log` says what the client did; the server window prints joins, leaves and traffic.

`vimp-bot --server <ip:port> --audit 30` joins any server for 30 s and grades what it sends (snapshot rate, gaps,
impossible positions or speeds, datagram sizes, duplicate copies, round trip): OK, WARN or FAIL per line, exit code 1
on a FAIL. `tools/smoke.sh` runs a server, three bots and the audit on this PC; CI runs it on every push.

`set vimp_record 1` in `server.cfg` writes every player's path, 10 rows a second, to `records/<date>/` beside it, in the
client's recording format: `vimp-bot --replay records/<date>/<file>.csv` plays one back.

## Play over the network

The host runs `vimp-server --bind 0.0.0.0:7788` and opens UDP 7788 in their firewall; every player sets
`server=<host ip>:7788` in `vimp.ini`.

Behind a home router, `set sv_upnp 1` in `server.cfg` (or the convar `sv_upnp` = `1` in the window's Host server
screen) asks the router to forward the port itself (UPnP) and renews it every 50 minutes; the server window says the
address players reach, or that the router's own outside address is shared (double NAT, CGNAT) and a forward there
cannot help. The router must have UPnP on. With the forward made, the server window also gives a **join code** (`6B01R-GA7KC`): the
address in 10 characters, to read out to friends; `vimp play 6B01R-GA7KC` joins it, and `vimp code <ip:port>` makes one
by hand.

When UPnP cannot help (it is off, or the provider shares one address among many homes), a **room** can: `set
sv_introducer "intro.example.org"` points the server at an introducer, a small meeting service anyone can run on a
machine with a public address (`vimp-introducer`, in the release). The server window then says
`room:YPSDKH22SFXS@intro.example.org`, and `vimp play room:YPSDKH22SFXS@intro.example.org` joins it: the introducer
tells each side the other's address and the routers let the game through (NAT punching). The game itself never goes
through the introducer. See [`docs/INTRODUCER.md`](docs/INTRODUCER.md).

To run it on a server or a hosting panel instead, see [`examples/`](examples/) (Pterodactyl so far).

## Event limits

A client's events (TriggerServerEvent) are limited as in FiveM: `netEvent` (50 a second, 200 at once: past it an
event is thrown away), `netEventFlood` (75, 300: past it the player is put out) and `netEventSize` (128 KB a second,
384 KB at once: past it the player is put out). Change them in `server.cfg`:

```
set rateLimiter_netEvent_rate 100
set rateLimiter_netEvent_burst 400
```

## Kick and ban

In the server's console: `kick <id> [reason]`, `ban <id|identifier> [minutes] [reason]` (no minutes, or 0: for
good), `unban <identifier|#n>` and `banlist`. A player with ACE `command.kick`, `command.ban`... types the same
in the chat with a slash. Give it in `server.cfg`:

```
add_ace group.admin command.kick allow
add_ace group.admin command.ban allow
add_principal identifier.vimpkey:<their key> group.admin   # or identifier.license:<their license>
```

The default resource `admin` (docs/RESOURCES.md) adds `/players`, `/tp <id|name>`, `/bring <id|name>` and
`/announce <text>`, each with its own ACE `command.<name>`.

Bans are kept in `bans.json` beside `server.cfg` (without `--cfg`, until the server stops). `ban <id>` bans the
player's install (`license:`) and network address (`ip:`, but never the server's own computer), so others behind
the same address are kept out too. A player put out sees why on their screen; after a kick, they come back by
starting the game again. A resource that registers `kick` or `ban` of its own takes the place of these.

## License

Copyright (C) 2026 VI:MP contributors.

VI:MP is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as
published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. It
comes with no warranty; see `LICENSE` for the full text. Releases published before this change were under the MIT
license and stay under it.

What it builds on (full notices in `THIRD_PARTY.md`):

- ViceHook, MIT (Ethan Aldrich; `larp-support` branch by ACDevkit). Not included: build it yourself.
- CfxLua (Lua 5.4 with FiveM's syntax, from citizenfx/lua) and GLM, MIT, in `third_party/cfxlua`.
- Native names and ids: the GTA VI NativeDB of ScriptHook VI, CC BY 4.0, via ViceHook (`client/natives_fivem.inc`).
- SixM, MIT: the ban list (`server/src/bans.rs`) is adapted from it.
- Barlow, Barlow Condensed and Mr Dafoe typefaces, SIL Open Font License 1.1 (`assets/fonts`).
- FiveM (LGPL v2, taken as GPL): the limits on events from clients (`server/src/ratelimit.rs`) are ported from it.
- vimp (gecko-vimp), GPL-3.0-or-later: the vehicle table guard, one controller per game, how PvP hits are judged
  and the default resources `playerblips`, `hardcap`, `sessionmanager` and `spawnmanager` are ported from it.
- ReVIved-MP, GPL-3.0-or-later: the sync of a car's look and state, weapons and clothes on copies, and the PvP
  rules and shots are ported from it.
- viper, GPL-3.0-or-later: giving a copy its weapon and clothes is ported from it.
- Other ideas, not code, come from FiveM/OneSync, alt:V and gta6-coop (MIT), and from sixm (traidy2222), SixM,
  GotTwoApples, gecko-vimp, Sawgrass, Menyoo DX12 and 4PlayersCoop (`THIRD_PARTY.md`, `docs/PROJECTS-COMPARED.md`).

No game files are included. Grand Theft Auto and Rockstar Games are trademarks of Take-Two Interactive.
