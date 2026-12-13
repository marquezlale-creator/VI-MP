# Security and trust

VI:MP is a game mod: a launcher (`vimp.exe`) puts a plugin into a game, and the game then talks to a server over
the network. Antivirus programs and Windows SmartScreen are suspicious of exactly that kind of program, so this page
says what VI:MP does on your PC, what it never does, why a warning may still appear, and how to check that the
files you downloaded are the ones built from this repository.

Everything below is checked against the source; file references are to this repository.

## What VI:MP does on your PC

### Programs that run

| Program | Started by | Window | Why |
|---|---|---|---|
| `vimp.exe` (the window) | you | yes (WebView2) | server list, settings, hosting, updates (`cli/src/window.rs`) |
| `vimp.exe play` | the window, or you in a terminal | no (from the window) | puts the client into the game layer's `mods` folder and starts the layer (`cli/src/main.rs`) |
| `vimp.exe mods-guard` | `vimp play` | no | waits until the game closes, then takes the client back out of `mods` and puts back any file it replaced; then exits. `vimp play` prints its pid and log path; it writes `mods-guard.log` beside `config.ini` (`cli/src/modguard.rs`) |
| the game layer (`larp.exe`, `vodka.exe`, `victory.exe`...) | `vimp play` | its own | the program that runs the game; VI:MP starts it the way its own launcher would (`cli/src/runtime.rs`) |
| `vimp.exe nui` | `vimp.asi`, inside the game | a transparent page over the game | shows a server resource's HTML page (WebView2), talking to the game over a local-only socket (`cli/src/nui.rs`, `client/nui.cpp`) |
| `vimp-server.exe` | the window's Host server screen, `vimp host`, or you | no (from the window) | the server you host; it stops when the window closes; output in `server.log` (`cli/src/window.rs`) |
| `curl.exe`, `tar.exe` (Windows' own, from System32) | the updater | no | download a release over HTTPS and unzip it; they run for seconds (`cli/src/update.rs`) |

Every program VI:MP starts is one of these, started with ordinary user rights.

### Files it writes

- **`%APPDATA%\ViMP\`** (or beside `vimp.exe` if a `config.ini` is there, a portable copy): `config.ini` (your
  settings), `mods-installed.txt` (what `vimp play` put into a game, so it can be taken out), `mods-guard.log`, and
  `server\` (the Host server screen's `server.cfg`, its `resources\` and `server.log`).
- **`%LOCALAPPDATA%\ViMP\`**: `webview\` and `nui\` (WebView2's own data for the window and the resource pages), and
  for VIctory-family layers a `<family>\...\data` folder, made once from the layer's, because VIctory refuses data
  inside its own folder.
- **The game layer's folder**, only while a game started by VI:MP runs: `ViceHook.dll` and `vimp.asi` in its
  `mods` folder (a file already there under the same name is kept as `<name>.vimp-saved` and put back afterwards),
  `vimp.ini` there once (your in-game settings; never replaced), and for a layer with no mods loader of its own,
  ViceHook's loader as `xinput1_4.dll` beside the layer's program. A foreign `xinput1_4.dll` is never overwritten:
  VI:MP refuses to start instead. `vimp-play-<name>.log` (the layer's output) goes in the layer's folder;
  `vimp.log` (the client's) in `mods`.
- **`%TEMP%\vimp-update\`**: an update's download, deleted after installing or when the check fails.
- **The folder `vimp.exe` is in**: an update replaces the release files there (the running ones are renamed to
  `<name>.old` and deleted at the next start). `config.ini`, `vimp.ini` and files already in `server\` are never
  replaced. `client.sha256` lists the SHA-256 of the client binaries the launcher copies into a game (see
  [Client file integrity](#client-file-integrity)).

### Network

- **Server list** (the window, `vimp servers`): small UDP "info" requests from a random local port to your saved
  servers, to ports 7700-7999 and 17900-17999 on `127.0.0.1`, and one broadcast on your local network to port 7788.
- **Playing**: the game (`vimp.asi`) talks UDP to the one server you connect to, voice chat included.
- **Hosting**: `vimp-server` listens on UDP and TCP (the TCP side answers FiveM-style `info.json`/`players.json`)
  on `127.0.0.1:7788` by default, which only this PC can reach. It listens on `0.0.0.0` (every network) only when you
  choose "Who can join: Network and internet" on the Host server screen, pass `vimp host --lan`, or give an address with
  `--bind` / `endpoint_add_udp` in `server.cfg`. Windows Defender Firewall may then ask whether to allow it.
- **Resource pages**: `vimp.asi` listens on a random port on `127.0.0.1` only, for its own `vimp nui` window
  (`client/nui.cpp`). The launcher window serves its page from inside `vimp.exe` (`http://vimp.localhost`), not from
  a port.
- **Updates**: `https://api.github.com/repos/bcortezf/VI-MP/releases...` to ask for the latest release, then the
  release's files from `https://github.com/bcortezf/VI-MP/releases/download/...` (GitHub redirects to its own
  download host). The request says `VI-MP-updater/<version>` as its user agent.

#### Public server list (masterlist)

This part applies only to versions that include the public server list (the Servers > Public tab and `sv_master`
in `server.cfg`); versions without it never contact the masterlist.

- **The launcher window** downloads the list with an HTTPS `GET https://masterlist.vimp.app/servers`, through
  Windows' own `curl.exe`, with `VI-MP-launcher/<version>` as its user agent and nothing else in the request
  (`cli/src/masterlist.rs`). It does so only while the Servers > Public tab is on screen: once when you open the
  tab, then again when the last try is a minute old, and on Refresh (at most every 5 seconds) (`fetch_public` in
  `cli/src/window.rs`). Opening the window, or any other tab (Added, Local, Favorites, Recent, My server,
  Settings), sends nothing to the masterlist. Like any web server, the masterlist sees the IP address the request
  comes from.
- While the Public tab is open, it also asks every listed server (up to 500, IPv4 only) itself for its ping and
  player count, with the same small UDP "info" requests as for your saved servers, every few seconds (the same loop
  that refreshes the whole list). Those servers, run by other people, see your IP address too. When you leave the
  tab, those requests stop.
- `masterlist` in `config.ini` changes the address: another `https://` list, or a `file://` one, which keeps the
  window off the Internet for this.
- **A server you host** contacts the masterlist only with `sv_master 1` in `server.cfg`, which is off by default
  (`server/src/master.rs`). It then posts, at start and about once a minute (sooner, but no more than every
  15 seconds, if the masterlist asks for it), `https://masterlist.vimp.app/heartbeat` with exactly six fields:
  `name`, `port`, `players`, `max_players`, `version` and `locked` (whether it asks for a password), with
  `VI-MP-server/<version>` as its user agent, plus `t`, `key` and `sig`: the time, the server's public key and its
  Ed25519 signature (the private key stays in `server.key` beside `server.cfg`, docs/MASTERLIST.md). No user name, path or e-mail. The masterlist sees the server's public
  IP address and lists it, with those fields, for anyone to see. `sv_masterUrl` in `server.cfg` sends it to another
  `http(s)://` address instead.

- **An introducer**, only with `sv_introducer` in `server.cfg` (a server) or a `room:` address (a player): every
  20 s the server sends it a REGISTER signed with `server.key` (its public key, the time, the signature); a player
  sends the room's code once. The introducer sees both sides' public addresses and gives each to the other, which is
  what NAT punching needs; no game traffic goes through it (docs/INTRODUCER.md).
- **Discord status**, only with a Discord application id (the server's `SetDiscordAppId` or `discord_app_id` in
  `config.ini`) and the Discord app running: `vimp play --wait` writes to Discord's local pipe on the same PC what
  the player is doing (docs/DISCORD.md). The server's address only with `discord_show_server 1`; `discord 0` turns
  it off.

Nothing else is contacted: no analytics, no telemetry, no crash reporting, no accounts.

### Mod loading into the game

VI:MP does not inject code into a running process. It drops files where the game layer looks for plugins:
`vimp.asi` and `ViceHook.dll` in the layer's `mods` folder, which larp and VODKA load themselves, and for layers
without a loader, ViceHook's `xinput1_4.dll` beside the layer's program, which Windows loads in place of its own
(a "proxy DLL"; ViceHook's loader then loads ViceHook, which loads `vimp.asi`). There is no `CreateRemoteThread`,
`WriteProcessMemory` or `VirtualAllocEx` anywhere in VI:MP. Inside the game, ViceHook (ACDevkit/vicehook, built from
source at a pinned commit in the release workflow) hooks game functions, and `vimp.asi` patches one import of the
game (`GetAsyncKeyState`, `client/phone.h`) so the game does not see the keys that would open its phone
(`phone_key` in `vimp.ini`).

Server resources can send Lua scripts and HTML pages to the players' games, as in FiveM. What the client accepts
(`client/script_sandbox.cpp`, `client/script_guard.h`, `docs/FIVEM-COMPAT.md`):

- `scripts=0` in `vimp.ini` turns client scripts off: the client then ignores every script, file, start and stop
  message the server sends, not only the ones it would run.
- Client scripts run in a Lua sandbox: no `io`, no `package`, `require`, `dofile` or `loadfile`, no binary chunks
  (`load` takes text only, `string.dump` is gone), `os` reduced to the clock and date, and `debug` reduced to
  `traceback`.
- Resource names may only use `A-Z a-z 0-9 _ -`, and file paths inside a resource must be plain relative paths;
  anything else is refused and logged. Data a script stores (`SetResourceKvp`) stays in one file per resource in the
  game's `mods` folder, and the client checks that the final path is inside that folder.
- Natives called from scripts get copies of the strings they are given and only their own result buffers, and a
  native that returns text is read only from readable memory.

Pages run in WebView2 (`cli/src/nui.rs`), which also checks resource names and page paths. Even so, only join
servers you trust, as with any game that runs server-provided scripts. Server-side resources are code the server's
owner chose to run, with the server's rights.

The microphone is opened only for voice chat (`voice=0` in `vimp.ini` turns it off) and by the Settings screen's
level meter.

### Updates

`auto_update` in `config.ini` (Settings > Updates): `auto` (default: install when the window opens), `notify` (only
tell you) or `off`. An update:

1. asks GitHub for the latest release of your channel (Stable or Beta, `docs/UPDATES.md`);
2. refuses any download address outside `https://github.com/bcortezf/VI-MP/releases/download/`, and makes `curl.exe`
   use HTTPS for redirects too;
3. downloads the zip and the release's `SHA256SUMS.txt`, works out the zip's SHA-256 itself and compares it with
   GitHub's digest of the asset and with `SHA256SUMS.txt`. If the two published values disagree, if neither exists,
   or if the file does not match, nothing is installed and the download is deleted;
4. unzips it with `tar.exe` and copies the files beside `vimp.exe`; if one cannot be written, the ones already copied
   are put back;
5. in the window, starts the new `vimp.exe` and closes the old one (`vimp update` in a terminal only installs).

It never runs anything from the download other than the new `vimp.exe` it just installed and checked.

6. after the files are in place, writes or refreshes `client.sha256` beside `vimp.exe` from the installed copies
   (`cli/src/client_digest.rs`, `cli/src/update.rs`). If that step fails, the update rolls back like any other
   install error.

### Client file integrity

The game client is three files beside `vimp.exe` that `vimp play` copies into the layer's `mods` folder (and the
loader when the layer needs one): `vimp.asi`, `ViceHook.dll`, and `loader/xinput1_4.dll`. Swapping one of them
while the launcher is open would otherwise let a different build join after Connect; the release layout guards that.

- **`client.sha256`**: one line per file: the SHA-256 in lowercase hex, a tab, then the path (forward slashes, as in
  the zip). It is in every release zip (`tools/package-release.ps1`) and rewritten when an update installs
  (`cli/src/client_digest.rs`).
- **Before Connect** (`install_parts` in `cli/src/main.rs`): if the source file is the copy beside `vimp.exe`, its
  SHA-256 must match `client.sha256`. A mismatch refuses install with a message to run Update or restore the zip
  files. Paths set with `vimp config asi`, `vicehook` or `loader` to another folder (a developer build) are not
  checked.
- **While the window is open** (`cli/src/window.rs`): `vimp.exe` keeps a read-only handle on each of those files
  when they are present, with sharing that does not allow replace or delete from another program. That is a
  convenience lock, not a kernel barrier; the hash check is what Connect enforces.
- **A `vimp.exe` built from the repository** (`target\release` or `target\debug` next to `Cargo.toml`): checks are
  off when `client.sha256` is missing (`cli/src/update.rs` `dev_build`), so local builds work as before.

This is not anti-cheat: someone with full control of the PC can edit or replace both the binaries and
`client.sha256`. It keeps the installed release and what goes into the game aligned for normal use and updates.

## What a server does against abuse

A server answers anyone on the internet, and UDP's source address can be forged. `vimp-server` keeps these limits
(`server/src/guard.rs`, `server/src/lib.rs`), with no setting needed:

- **The server list's INFO** is answered at most 10 times a second per address (20 at once) and 2000 in all, so a
  forged address cannot make the server send its bigger answer to a victim as often as asked.
- **HELLO from an address that is not a player** is answered at most 5 times a second per address (10 at once). The
  game repeats it every second, so a real player never notices. The local machine is not limited.
- **A game proves its address before it gets a place**, and **the password never crosses the network**: the server
  sends a salt made of a secret, the address and the time, and the game answers with SHA-256 of it (and of the
  password, on a password server). A forged address gets one 20-byte answer and nothing else, and cannot put a
  player out with a forged "new session" HELLO (`docs/PROTOCOL.md`). `vimp_require_challenge on` refuses older games
  that don't answer; `vimp_password_plain off` refuses those that would send a password in clear.
- **Passwords**: after 5 wrong ones from one address within a minute, its HELLOs are refused for a minute without
  looking at the password ("too many wrong passwords: wait N s").
- **MOVE** (a position): at most 60 a second per entity (the game sends 20), 120 at once; more, and positions
  farther than 100 km from the map's origin, are dropped, since each is relayed to everyone near.
- **A key nobody can replay**: besides `license:` (made from a key the game sends in clear), each player has
  `vimpkey:`, proved with an Ed25519 signature of the server's challenge; the secret never leaves the game. Give admin
  rights to `identifier.vimpkey:...` (`docs/PROTOCOL.md`).
- **Impossible jumps** of a player's own position (over 250 m/s and 50 m, outside 3 s after joining or a respawn)
  are counted and logged, once a minute per player, not refused: a script's teleport looks the same.
- **A game that pings but never acks** the reliable lane is put out ("network overflow") once 65 536 items wait for
  it, instead of the server keeping and resending them for good.
- **Resource pages (NUI)**: the local socket between the game and the page window takes only the window the game
  started (a random secret on its command line, checked before anything is sent; idea from ViceM).
- **Server scripts** may run 50 million Lua instructions per call and hold 256 MB each (`docs/RESOURCES.md`).

What was turned away is counted on the server's 10-second stats line. Ideas from GotTwoApples, gecko-vimp, SixM and
Menyoo DX12, written anew.

## What VI:MP never does

- **No administrator rights.** Every program carries a manifest with `requestedExecutionLevel asInvoker`
  (`packaging/winres.rs`), and nothing calls for elevation (`runas`). If Windows asks for administrator rights for
  VI:MP, something else is going on: do not accept.
- **No drivers, no services, no scheduled tasks, no start-up entries.**
- **No registry writes, no changes to `PATH`, no firewall rules.**
- **No writes to `Program Files` or Windows' folders** (unless your game layer itself is installed there).
- **No telemetry**: the only Internet addresses it contacts by itself are GitHub, for updates (turn them off with
  `auto_update off`), and, in versions with the public server list, `masterlist.vimp.app` and the servers it lists
  (see [Public server list](#public-server-list-masterlist)).
- **No packers.** The programs are plain Rust and C++ builds (no UPX or other compression or obfuscation), with a
  version resource you can see in Properties > Details.

## Why SmartScreen or an antivirus may still warn

- **The programs are not code-signed yet.** SmartScreen shows "Windows protected your PC" / "unknown publisher" for
  unsigned programs downloaded from the Internet until a file has built up reputation, and every release is a new
  file. The release workflow has a place for signing (`.github/workflows/release.yml`) for when a certificate is
  chosen.
- **What a mod loader does looks like malware to heuristics**: a DLL named like a Windows one (`xinput1_4.dll`)
  placed beside another program, plugins loaded into a game, windowless helper processes, and a program that
  replaces its own `.exe` when it updates.
- **It is new and has few users.** Reputation-based engines flag rare files.

If your antivirus quarantines a file, check the download (below) before allowing it, and report the false positive
to the antivirus vendor. Never turn your antivirus off for VI:MP.

## How to check a download

Releases are built by GitHub Actions from this repository (`.github/workflows/release.yml`), never on a personal PC.

1. **SHA-256.** Each release has `SHA256SUMS.txt` (also pasted at the end of its notes): the zip's hash on the first
   line, then every file inside it. In PowerShell:

   ```
   Get-FileHash .\VI-MP-v0.2.5-windows-x64.zip -Algorithm SHA256
   Get-FileHash .\vimp.exe -Algorithm SHA256
   ```

   The hash must equal the one listed for that file name.
2. **`client.sha256`.** After you unzip or update, the folder with `vimp.exe` also has `client.sha256`. You can
   confirm the client files the launcher will use:

   ```
   Get-FileHash .\vimp.asi -Algorithm SHA256
   Get-FileHash .\ViceHook.dll -Algorithm SHA256
   Get-FileHash .\loader\xinput1_4.dll -Algorithm SHA256
   ```

   Each hash must match the first field on the line for that path in `client.sha256` (same order as in
   `SHA256SUMS.txt` for those three files).
3. **Build provenance.** Releases made after this page was added carry a GitHub artifact attestation, which proves
   that the release workflow of `bcortezf/VI-MP` built that exact file from a given commit. With the GitHub CLI:

   ```
   gh attestation verify .\VI-MP-v0.2.5-windows-x64.zip --repo bcortezf/VI-MP
   gh attestation verify .\vimp.exe --repo bcortezf/VI-MP
   ```
4. **Version resource.** Right-click `vimp.exe` > Properties > Details: product "VI:MP", the release's version,
   "GPL-3.0-or-later".

## Build it yourself

Everything shipped is built from this repository plus ViceHook (at the commit pinned in
`.github/workflows/release.yml`, with `third_party/vicehook-patches`) and libopus 1.5.2 (`tools/fetch-opus.ps1`
checks its SHA-256). See the README's "Build and install": `tools\build.cmd <ViceHook folder>`, then
`tools\package-release.ps1 -Version <version> -ViceHook <ViceHook folder>` makes the same zip, its
`SHA256SUMS.txt`, and `client.sha256`. A `vimp.exe` built from the repository (`target\release`) never updates
itself and does not require `client.sha256` while you develop.

## Reporting a vulnerability

Please report security problems privately, not in a public issue: use **Report a vulnerability** on the repository's
Security tab (GitHub private vulnerability reporting). If that is not available, open an issue that only asks for a
private contact, without details. Say what is affected (version, file), how to reproduce it, and what an attacker
gains. Fixes go into the next beta and stable release; the release notes credit the reporter if they want.

- **Supported versions:** only the latest stable release (and the current beta, if there is one) gets security
  fixes. Update before reporting if you can.
- **In scope:** VI:MP's own code: the launcher and `vimp.exe`, `vimp.asi`, `vimp-server`, the updater and the
  release workflow. That includes a malicious server attacking the players who join it (through scripts, pages,
  files or network messages), and a malicious player attacking a server. Bugs in the game, larp or other game
  layers, ViceHook or WebView2 belong to those projects.
- **Response:** VI:MP is a small volunteer project, so this is best effort: we aim to acknowledge a report within
  7 days and to say what we plan to do once we have reproduced it. Please give us a reasonable time to ship a fix
  before publishing details.
- Good-faith research on your own machine and your own servers is welcome; don't test against other people's
  servers or players without their consent.
