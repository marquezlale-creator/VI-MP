# Trying the new client parts in the game

These parts of `vimp.asi` build in CI (MSVC) and their logic is tested without the game, but only the game can
show they behave. Each check names what to do and the `vimp.log` lines (in the game layer's `mods` folder) that say
it worked or why not. A server on the same PC (`vimp-server --cfg server.cfg`) and two games (or one game and
`vimp-bot`) are enough for most.

## 1. Copies of people and server-made entities

server.cfg: a resource with `CreatePed(4, 'a_m_m_aa_bigshot_beachpop_mixed_high_00', x, y, z, 0.0)` and
`CreateObject('prop_bench_01a', x, y, z)` near the spawn.

- Expect: `entity <id>: kind 3, owner 0`, then the ped made like a player copy; `entity <id>: kind 5`, then
  `object <id>: 0x... made in N ms`.
- If not: `object <id>: spawnObject ... failed` (the model key, or ViceHook's object task), or no `kind 3/5` line (the
  server did not make it: its console says `CreatePed: id ... could not be made`).

## 2. Shared people and traffic

server.cfg: `set vimp_population 8`. Two players 20 m apart.

- The host's log: `population: the server says we host this area's people and traffic`, then once a minute
  `population: sharing N people and M cars (K near)`.
- The guest's log: `... another player hosts ...`, and `entity <id>: kind 3` / `kind 2` lines for the host's NPCs.
- Look for: copies walking where the host's people walk; drivers sitting in their cars; nothing left standing when
  the host drives off (the server removes what is 240 m behind).
- If the host shares nothing: `population: sharing 0 people` with `K near` > 0 means the references failed
  (`clearworld` has the same check: try `clearworld` in the chat, its log says why).

## 3. Rooms and the relay

An introducer (`vimp-introducer --bind 0.0.0.0:7790 --relay <its IP>`), a server with `sv_introducer`, and a player
joining with `server=room:<code>@<introducer>`.

- Direct: `room <code>: the server is at ...`, then `the server's punch came through: joining it directly`.
- Relay: `no punch from the server: through the introducer's relay at ...`; the server's console shows the player
  joining `from [fd56:5652:454c:4159::...]:1`.
- Force the relay to try it: run the introducer, and block UDP from the server's address to the player (or test with
  `vimp-bot --relay`).

## 4. Discord status

`vimp config discord_app_id <a Discord application id>`, Discord open, `vimp play --wait`.

- The launcher prints `discord: showing the game's status`; the profile shows "In a VI:MP server". A resource's
  `SetRichPresence('Racing')` changes the first line within a second.
- If not: `discord: Discord did not accept the application` (wrong id), or nothing (Discord not running: it is tried
  again every 15 s).

## 5. Races

`ensure races`; `/race record test` at three places, `/race join test`, `/race start`.

- Chat: `Go!`, then `checkpoint 1/3, lap 1/1: N m` and a blip at the checkpoint; `Finished 1. in ...`.
- No blip but the chat lines come: `BlipAddForCoords` with the buddy style is refused by the game; the race still works.

## 6. Launcher language

Settings > Language > Română: the window's labels change at once and stay after a restart (`language` in config.ini).

Report what each check printed (the lines above, or the ones around a failure) in an issue: each names the code to
look at.
