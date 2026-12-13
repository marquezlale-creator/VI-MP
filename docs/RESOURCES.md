# Resources and scripts (FiveM-compatible)

VI:MP runs resources shaped like FiveM's: a folder with an `fxmanifest.lua` and Lua 5.4 scripts for the server, the
client, or both, started from `server.cfg`. The goal is to copy a FiveM resource into `resources\` and have it work
unchanged (the test case is pma-voice). `docs/FIVEM-COMPAT.md` has the full picture.

```
vimp-server --cfg server.cfg [--resources folder]
```

`server.cfg`: `ensure`/`start`/`stop`, `set`/`setr`/`sets` (convars; `setr` also reaches the clients), `exec`.
`[category]` folders inside `resources\` are walked as in FiveM. What you type in the server window runs as a
command (`RegisterCommand`, source 0). `testdata\example` is a small working example, with the default
resources below; the release zip's `server\` folder is made from it.

## Default resources

The server comes with these in `resources\`, and its example `server.cfg` ensures them. Remove an `ensure` line
to do without one.

| Resource | What it does |
|---|---|
| `playerblips` | A minimap blip on every other player. Only for players in range (`vimp_range`, 300 m by default): further away there is no copy to put it on. The client does the same itself (`player_blips=1` in vimp.ini, the default since 0.2.7): then this adds none (it reads the client convar `vimp_client_player_blips`) |
| `hardcap` | Refuses a player while the server holds `sv_maxclients` players, also when a script lowers it while the server runs |
| `admin` | `/players` (ids, names, distance), `/tp <id\|name>`, `/bring <id\|name>`, `/announce <text>`. Each needs ACE `command.<name>`; `players` typed in the server window also shows licenses |
| `sessionmanager` | `exports.sessionmanager:getSession()`, `GlobalState.sessionPlayers`, `session` in the server window, and an answer to the old `hostingSession` event |
| `worldsync` | One time of day and one weather for everyone, kept by the server: `worldsync_time` ("08:30"), `worldsync_minute_ms` (2000 real ms per game minute), `worldsync_frozen`, `worldsync_weather` ("CLEAR"), `worldsync_transition` (seconds); `worldsync_cycle true` changes the weather by itself every `worldsync_cycle_minutes` ("8-20") to a weather next to it. `/time 18 30`, `/weather RAIN`, `/freezetime` with ACE `command.time`, `command.weather`, `command.freezetime`; exports `setTime`, `getTime`, `freezeTime`, `setWeather`, `getWeather`; `GlobalState.worldsync`. A game's clock is set only when it is more than 2 game minutes off. Remove its `ensure` when another resource (a trainer) sets the time. Ideas from ReVIved-MP, sixm and gecko-vimp |
| `wantedshare` (optional, not ensured) | When a player's wanted level goes up, teammates within `wantedshare_range` (200 m) get at least that level; only up, never from shared stars. `wantedshare_everyone true`: anyone near. Needs `freeroam_wanted=1` in vimp.ini. Server side tested; not tried in the game yet. Ideas from GotTwoApples and Kerosene |
| `races` (optional, not ensured) | Checkpoint races judged by the server: `/race record <track>` adds where you stand as the next checkpoint (kept with the resource's KVP), `/race laps`, `/race join <track>`, `/race start` (who opened the lobby, after `races_countdown` s), `/race leave`, `/race list`, `/race delete`. A checkpoint counts within `races_radius` (12 m) and in order; a jump of over 150 m between two looks puts a racer out; places and times go to everyone in the race, and `races:finished` (track, winner) to other resources. A blip on the next checkpoint. Server side tested; not tried in the game yet. Ideas from GotTwoApples, gecko-vimp and Kerosene |
| `revive` (optional, not ensured) | A player who dies is down (`Player(id).state.down`); E within `revive_reach` (3 m) of them revives them, checked by the server; `revive_auto_seconds` gets them up alone. Server side tested; not tried in the game yet. Idea from 4PlayersCoop |
| `spawnmanager` | FiveM's exports (`addSpawnPoint`, `spawnPlayer`, `setAutoSpawn`...) for gamemodes that call them. It does nothing until a script uses it; a spawn point's model is not applied |

`playerblips`, `hardcap`, `sessionmanager` and `spawnmanager` are adapted from vimp (gecko-vimp), GPL-3.0-or-later
(`THIRD_PARTY.md`). Its other resources are not included: `chat` and `playernames` are part of VI:MP itself;
`mapmanager` needs resource metadata on the client (`onResourceStarting` exists now), and
`basic-gamemode` needs `mapmanager`; `races` is driven by client commands, which cannot be typed in VI:MP's chat
yet, and draws with natives VI:MP has no names for; `rconlog` logs chat lines through an event VI:MP's server does
not raise.

Files a resource lists for the players (`files`, `client_script`, `ui_page`) that are programs or scripts Windows runs
(`.exe`, `.dll`, `.asi`, `.bat`, `.ps1`..., or anything starting with `MZ`), archives (`.zip`, `.rar`, `.7z`, `.rpf`)
or bigger than 4 MB are not sent: the console says which (`server/src/manager.rs`, idea from Sawgrass).

## Changing resources while the server runs

Edit a script and restart its resource from the server window; the server keeps running and players stay in.

| Command | What it does |
|---|---|
| `restart <resource>` | Stops it, reads its folder and `fxmanifest.lua` from disk again, and starts it. Only for a started resource |
| `ensure <resource>` | Starts it if it is stopped, restarts it if it runs |
| `start <resource>` | Starts it, and first its dependencies that are not running |
| `stop <resource>` | Stops it, and first the started resources that depend on it |
| `refresh` | Scans `resources\` again and lists new resources (start reads the folder anyway, so this is only needed to see what is there) |

Stopping a resource runs `onResourceStop` and `onServerResourceStop` in every resource (the stopping one too), then
closes its Lua state: its event handlers, threads, timers and exports go with it, and so do its commands
(`RegisterCommand`) and the access entries they added. State bags and convars stay, as in FiveM: they belong to the
server. Every player that runs scripts gets STOP (the client runs `onClientResourceStop` and `onResourceStop`,
closes the resource's Lua state, removes its commands and key mappings) and, on a restart, the new files and START.
Players who join later get the new version. A restart also restarts the resources that depend on the restarted
one, after it.

**Autoreload.** With `set vimp_autoreload 1` in `server.cfg` (off by default), the server looks at the files of
every started resource a few times a second and restarts a resource once its files changed and then stayed unchanged
for 300 ms (one save often writes several files). Folders starting with a dot and `node_modules` are left out. A
script can turn it on or off with `SetConvar('vimp_autoreload', '1')`.

**Permissions.** From the server window the commands are always allowed. From a script, `ExecuteCommand('restart
x')` runs as `resource.<name>` and needs the right, as in FiveM:

```
add_ace resource.myadmin command.restart allow
add_ace group.admin command allow    # every command, these included
```

The command runs once the script that asked has returned, so a resource may restart itself.

## Status

| Part | Status |
|---|---|
| `fxmanifest.lua`, globs, dependencies, `convar_category` | done (`server/src/resources.rs`) |
| Server scripts: one Lua state per resource | done (`server/src/script.rs`, `prelude.lua`), with an instruction and memory limit |
| Events: AddEventHandler, RegisterNetEvent, TriggerEvent, TriggerClientEvent(Internal), `source`, GetInvokingResource | done |
| Threads: CreateThread, Wait, SetTimeout, promise, Citizen.Await | done |
| Exports between resources, function references | done |
| Convars, commands, msgpack, json, vector2/3/4, GetHashKey | done |
| Database: oxmysql's `MySQL.*` (callbacks and `.await`), `MySQL.Async`/`MySQL.Sync`, `exports.oxmysql` | done: SQLite in `vimp_sql` (`vimp.sqlite3` beside server.cfg), `server/src/db.rs`; see FIVEM-COMPAT.md decision 4 |
| What the server knows of a player, in its state bag (replicated): `Player(id).state.pvpPassive` (passive mode now) and `pvpTeam` (0 none, 1-8), set on change | done (idea from ReVIved-MP) |
| Server KVP: SetResourceKvp(Int/Float), GetResourceKvp*, DeleteResourceKvp, StartFindKvp/FindKvp/EndFindKvp | done: `kvp/<resource>.json` beside server.cfg (`server/src/kvp.rs`); `quit` in the console writes it before leaving |
| State bags: Player(id).state, GlobalState, Entity(id).state, AddStateBagChangeHandler | done; replicated to clients |
| Players: GetPlayers, GetPlayerName, GetPlayerPed, GetEntityCoords, DropPlayer, `vimp:<name>` identifiers | done |
| Events playerJoining, playerDropped, onResourceStart, onResourceStop | done |
| `playerConnecting` with deferrals | done (`server/src/deferral.rs`, below) |
| Latent events: TriggerLatentClientEvent(Internal), TriggerLatentServerEvent(Internal) | done (`proto/src/latent.rs`, `client/latent.h`) |
| `restart`, `ensure`, `start`, `stop`, `refresh` while the server runs; `vimp_autoreload` | done (`server/src/manager.rs`) |
| ACE permissions | done (`server/src/ace.rs`) |
| FiveM's limits on events from clients (`rateLimiter_netEvent*`) | done (`server/src/ratelimit.rs`) |
| Kick and ban: console, chat commands with ACE, `bans.json`, TempBanPlayer (10 minutes) | done (`server/src/bans.rs`, `admin.rs`) |
| Client scripts in vimp.asi | done (`client/scripts.cpp`) |
| JS scripts | no (skipped with a warning) |
| Voice (Mumble* functions) | state only, no audio yet |
| NUI (resource HTML pages) | done: a WebView2 window over the game (`docs/NUI.md`) |

## Limits on server scripts

One resource cannot stop the server any more. Every call from the server into a resource (an event, a tick of its
threads, a command, an export from another resource) may run at most `vimp_script_instruction_limit` Lua
instructions (50 000 000, about a quarter of a second) before it is stopped with an error in the console:
`ran N instructions without a Wait (vimp_script_instruction_limit ...): stopped`. A thread that `Wait`s starts a new
count each time it wakes, so long work split by `Wait(0)` is never stopped. Once a call has been stopped, `pcall`,
`xpcall` and `coroutine.resume` in it pass the error on, so a loop around them cannot catch it for good. Each
resource's Lua may also hold at most `vimp_script_memory_mb` (256) of memory; past it, allocations fail with "not
enough memory". `0` turns either limit off. Set them in `server.cfg` before the resources start:

```
set vimp_script_instruction_limit 100000000
set vimp_script_memory_mb 512
```

The ideas come from SixM, sixm and Sawgrass, which each stop runaway scripts this way (written anew for VI:MP).

## The chat

VI:MP's chat is part of VI:MP, not a resource. What a server script says to it with FiveM's
`TriggerClientEvent('chat:addMessage', target, message)` is shown there: a string, or a table with `args` (the
author first, when there is more than one). Colours and templates are not drawn, and a line is cut at 150
characters. A client script's own `TriggerEvent('chat:addMessage', ...)` shows nothing yet.

A line typed with a slash runs the command of that name that a **server** script registered
(`RegisterCommand`); it needs ACE `command.<name>` when the command is restricted. Commands registered by client
scripts do not run from the chat yet (key mappings and `ExecuteCommand` do run them).

## playerConnecting

As in FiveM: `name`, `setKickReason` and `deferrals`, with `source` the temporary id of the player.
GetPlayerName, GetPlayerIdentifiers, GetPlayerEndpoint, IsPlayerAceAllowed, DropPlayer and TempBanPlayer take that
id; GetPlayers does not list it. `playerJoining` then gets it as its argument.

```lua
AddEventHandler('playerConnecting', function(name, setKickReason, deferrals)
    local src = source
    deferrals.defer()
    Wait(0)
    deferrals.update('Checking the list...')
    if not IsPlayerAceAllowed(src, 'join') then
        return deferrals.done('You are not on the list.')
    end
    deferrals.done()
end)
```

- `defer`, `update(message)`, `done()`, `done(reason)` and `CancelEvent()` with `setKickReason` work as FiveM's.
  A resource that stops while it defers a player refuses that player.
- The player sees `update`'s text above the connection badge, and the reason when refused. A client of VI:MP 0.2
  keeps showing "Connecting..." and reads only the first 32 bytes of a reason.
- `presentCard`: VI:MP draws no Adaptive Cards. It shows the text of the card's TextBlocks as an update, says so
  once in the console, and never calls the callback: a resource that waits for an answer to a card keeps the
  player waiting until the time runs out.
- `handover` does nothing (there is no loading screen that would read it).
- `set vimp_deferral_timeout 300` in `server.cfg` gives a long queue more time (seconds; 120 by default).

## On the wire

Client files, events, state bags and replicated convars travel as *blobs* (`docs/PROTOCOL.md`). The server only
sends them to a vimp.asi that said HELLO_SCRIPTS.

On the client, `GetConvar` also answers a few convars the client sets itself, all named `vimp_client_*`, for what it
already does on its own (a server convar of the same name does not hide them): `vimp_client_player_blips` is `1`
while `player_blips=1` in vimp.ini. An older client answers nothing (the default you pass).

## Testing without the game

`vimp-bot --scripts` says HELLO_SCRIPTS and prints what it receives; `--event name:hex` sends an event with its
arguments in msgpack. An example with pma-voice (a player joins radio 5):

```
vimp-server --cfg pma.cfg --resources C:\fivem-resources
vimp-bot --count 1 --prefix radio --event pma-voice:setPlayerRadio:9105
```
