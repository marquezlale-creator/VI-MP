# VI:MP: FiveM compatibility specification

Version 1, 2026-12-10.

The goal of VI:MP is that a resource written for FiveM can be copied into `resources\` and work: the same client
and server functions, the same events, exports, state bags, convars and permissions. This document says, area by
area, what exists today, what can be done, what cannot and why, and what still needs research. The numbers come
from [FIVEM-NATIVES.md](FIVEM-NATIVES.md), which `tools/compat_report.py` generates.

## Summary

| Area | Today | Verdict |
|---|---|---|
| Lua (server and client) | CfxLua, FiveM's own Lua: its syntax and native vectors. Runs pma-voice unchanged | Done. Matrices and the `glm` library are left out |
| JavaScript | None | Possible, expensive. It blocks the most resources (oxmysql, txAdmin) |
| C# | None | Possible in theory. Not for now |
| Events | The basics, `playerConnecting` with deferrals | Fully possible. Missing: resource and game events |
| Exports | Done between Lua resources | Fully possible, including the `__cfx_export_` scheme bridges use |
| Game natives | 1501 by name | Partial forever: GTA VI shares only 26 % of GTA V's names |
| FiveM's own functions | 122 of 388 | Those that do not depend on the game are possible. Entity ones depend on sync |
| State bags | Player, global, entity | Fully possible |
| Resources | `fxmanifest` (run as Lua), `server.cfg`, hot `restart`/`ensure`/`start`/`stop`/`refresh`, cached download | Done for what resources use |
| NUI | WebView2 window over the game: `ui_page`, messages, callbacks, focus | Done for menus and HUDs. No DUI, no exclusive fullscreen |
| Voice | Functions that only keep state | Possible with our own voice. It will not be real Mumble |
| Entities and OneSync | Players synced by hand | Partial. There is no game netcode: each thing is synced separately |
| ACE permissions | Done | Complete |
| txAdmin | None | Not for now. It needs JavaScript, NUI and FXServer's process interface |
| Cfx.re services | Do not apply | Not possible: licences, server list, `license:`/`steam:` identifiers, Tebex |

## 0. What shapes everything

**The game is not GTA V.** GTA VI has 6829 known natives, and only 2053 have a name (1501 reviewed, 552 unreviewed
guide names). FiveM names 3629 GTA V natives and only 978 exist in GTA VI under the same name. A resource that
calls a native the game does not have cannot work, unless VI:MP emulates it with others.

**Handles are different.** In GTA V an entity is an integer. In GTA VI it is a 128-bit GUID. `vimp.asi` already
translates them to integers for scripts.

**GTA VI here is a single-player game.** There is no online session and no netcode we can use. FiveM leans on GTA
Online's code to sync entities. VI:MP syncs on its own, through natives (see `SYNC-V2.md`). Everything FiveM gets
for free from the networked game has to be done by hand.

**FiveM's licence.** The repository has two licences. `code/components/citizen-*`, `code/client/shared`,
`citicore`, `vfs-core` and `code/tools` are LGPL 2. Everything else, including `data/` (the `scheduler.lua` and the
native loaders) and `ext/`, is under Rockstar's platform agreement, which does not allow reuse. The rule for VI:MP:
names, signatures and behaviour are used as an API reference, and everything is written from scratch. No file is
copied.

## 1. Scripting

### Lua

**Exists.** CfxLua (FiveM's Lua 5.4) on the server (mlua) and in `vimp.asi`, one state per resource, with the same prelude
(`server/src/prelude.lua`). Threads (`CreateThread`, `Wait`, `SetTimeout`), basic promises, `Citizen.Await`,
`Citizen.InvokeNative` with its result markers and pointer values, `msgpack`, `json`, vectors as tables,
`` `hash` `` literals and `debug.traceback`.

**Possible and clear.**

- `Citizen.CreateThreadNow` with a name, full `promise` (chained `next`, `promise.all`), `Citizen.Trace` without
  the extra newline, `os.time`/`os.clock`/`os.date` and nothing else from `os` or `io` (as in FiveM).
- `source` as in FiveM: a number in network events, an empty string in local ones.
- Errors shaped `SCRIPT ERROR: ...` with a traceback, which is what people look for in the console.

**Done: VI:MP's Lua is CfxLua.** FiveM does not use standard Lua but CfxLua, a variant with extra syntax: compound
operators (`+=`, `-=`, `..=`), safe navigation (`a?.b`), unpacking with `in`, `/* */` comments, hashes between
backticks, and vectors and quaternions as native types. Modern resources with `lua54 'yes'` (ox_lib, ox_inventory)
use that syntax. Decided 2026-12-10; this is how it was done:

- `third_party/cfxlua`: branch `luaglm-548` of `citizenfx/lua`, commit 4b086dc, the one FiveM pins as a submodule.
  MIT (Lua, LuaGLM and GLM). Built with the same options FiveM uses (`code/vendor/lua.lua`), minus the `glm` library
  and the serialization ones.
- Server: `third_party/mlua-sys` is mlua-sys 0.14.0 with two changes: it builds CfxLua instead of the Lua of
  `lua-src`, and the type numbers are CfxLua's (the vector is type 4 and the others shift).
- Client: `vimp.asi` links the same CfxLua (`client/CMakeLists.txt`).

**Native vectors: done.** `vector2`, `vector3`, `vector4` and `quat` are CfxLua's own type, as in FiveM:
`type(v) == 'vector3'`, `#v`, `v.xy`, arithmetic. They travel through events, state bags and exports (msgpack
extensions 20 to 23), `json.encode` writes them as an `{x, y, z}` object, and the client's natives take and return
them. mlua does not know the type, so the server asks the prelude for the numbers (`__vimp_vecparts`). Matrices and
the `glm` library are left out.

### What client scripts can reach

Client scripts come from the server a player joins, so `vimp.asi` treats them, and everything the server sends
for them, as untrusted.

- **Libraries** (`client/script_sandbox.cpp`): base, `coroutine`, `table`, `string`, `math`, `utf8`; `os` with
  only `clock`, `date`, `time` and `difftime`; `debug` with only `traceback`. No `io`, `package`, `require`,
  `dofile`, `loadfile`, `string.dump` or FFI. `load` reads text only: a binary chunk is refused whatever mode is
  asked for.
- **Names and paths** (`client/script_guard.h`): a resource name is 1 to 64 of `A-Z a-z 0-9 _ -` and not a
  Windows device name (`CON`, `NUL`, `COM1`...); a blob with any other name is dropped (and said once in
  `vimp.log`). The path of a file in a resource is relative, `/`-separated, with no empty, `.` or `..` part, no
  `\`, `:`, control characters or device names; such a file is left out, and so is a `ui_page` that is not such a
  path. The one file the client writes for scripts, `vimp-kvp-<resource>.txt` (`SetResourceKvp`), is checked
  again after its path is resolved: it must stay in the data folder. `vimp nui` checks names and paths again.
- **`scripts=0`** in `vimp.ini`: the client does not ask for scripts, and any script blob the server sends anyway
  (files, start, stop, events, state, convars) is ignored, both in `vimp.cpp` and in the script host.
- **Natives.** `Citizen.InvokeNative` calls only natives in the client's table (`natives_fivem.inc`), with the
  table's argument types; an unknown id is an error. The table types an argument as int, hash, float, bool,
  entity, vector3 or *any*, and *any* may be a value, a string or a pointer: the table cannot say which. So for
  *any*, a pointer is only one the client made itself: a string (copied into a buffer of its own first, with spare
  room) or `Citizen.PointerValueInt()`, `PointerValueIntInitialized(v)`, `PointerValueFloat()`,
  `PointerValueFloatInitialized(v)` or `PointerValueVector()`, whose values after the call come back as extra
  results, as in FiveM. A plain integer is a value, cut to its low 32 bits, as the game's script values are. A
  string result (`Citizen.ResultAsString()` on an *any* result) is read only from committed, readable memory, at
  most 4 KB.

  **Limits.** Cutting integers to 32 bits keeps a script from naming addresses above 4 GB (where the game's image is
  loaded), but an address below 4 GB can still be passed to a native that takes a pointer typed
  *any*, and a native's *any* result is still given to the script as a number (which can be an address). A
  native that writes through a pointer more than a string's spare room (64 bytes) can still write past it. Which
  natives take pointers is not in the table; typing them there would close this.

### JavaScript

**Does not exist.** `.js` scripts are skipped with a warning.

**Possible, expensive.** FiveM uses V8 with Node on the server and V8 without Node on the client. The server JS
resources that matter (oxmysql, Discord bridges, txAdmin) use Node modules, so a JS engine without Node is not
enough. Options:

1. One Node process per server (Node installed separately), holding the JS resources, with a bridge to the VI:MP
   server. FiveM's functions are synchronous, so the bridge has to block. This unlocks the most resources.
2. Embed V8 (`rusty_v8`/`deno_core`). Good for simple JS and for the client. It does not give Node.
3. Skip JS and cover what matters natively: an internal resource that **provides** `oxmysql` with its same exports
   (`query`, `single`, `scalar`, `insert`, `update`, `prepare`, `transaction`), written in Rust. ESX, QBCore and ox
   depend on it, and it is the first thing a real server needs.

The recommendation is to start with option 3, which is bounded, and decide on option 1 later.

### C#

**Does not exist. Not for now.** FiveM loads Mono inside the game and the server. Mono or .NET can be embedded, but
it is a lot of work and most resources today are Lua.

## 2. Events

**Exists.** `AddEventHandler`, `RemoveEventHandler`, `RegisterNetEvent`, `TriggerEvent`, `TriggerClientEvent` (to
one, or to all with -1), `TriggerServerEvent`, network event protection, `source`, `GetInvokingResource`,
`CancelEvent`, `WasEventCanceled`, latent events (`TriggerLatentClientEvent`, `TriggerLatentServerEvent`: in
pieces at a rate, `docs/PROTOCOL.md`), the limits on events from clients (`netEvent`, `netEventFlood`,
`netEventSize`, with their convars), and the events `playerJoining`, `playerDropped`, `onResourceStart` and
`onServerResourceStart`.

**Possible and clear.**

| Missing | Note |
|---|---|
| `presentCard` in `playerConnecting` | VI:MP shows a card's text and never calls its callback. Drawing Adaptive Cards depends on the launcher UI |
| `playerEnteredScope`, `playerLeftScope` | The server already filters by distance (300 m): it only has to emit the event |
| `rconCommand`, `__cfx_internal:commandFallback` | The second is what the `chat` resource uses for unknown commands |

**Depends on sync.** `entityCreating`, `entityCreated`, `entityRemoved`, `onPlayerBucketChange` and
`onEntityBucketChange` need the server's entity registry (section 9).

**Needs research.** `gameEventTriggered` and the `CEventNetwork...` events (damage, death, entering a vehicle) come
from GTA V's network event system. In GTA VI the equivalent has to be found, or emulated by comparing state every
frame. The `baseevents` resource (`baseevents:onPlayerDied`, `enteredVehicle`) is pure Lua over natives and will
work as soon as those natives exist. **Done on the server (no resource needed):** when a player's game says they died, the server
dispatches `baseevents:onPlayerKilled(killerId, { weaponhash, killertype, killerinveh, killervehseat, killervehname,
killerpos })` (the killer is the last player whose hit reached them within 10 s) or `baseevents:onPlayerDied(-1,
{ x, y, z })`, with `source` the victim, so kill feeds, bounties and stats work. `vimp_baseevents 0` turns it off; it
is skipped while a resource named `baseevents` runs, so its client scripts do not count a death twice.

## 3. Exports

**Exists.** `exports('name', fn)`, `exports.resource:name(...)`, `exports['resource']:name(...)`, functions as
arguments between resources, and exports that wait (`Wait` inside).

- FiveM implements exports as events: asking for `exports.a:b` triggers `__cfx_export_a_b` with a function that
  receives the export. "Bridge" resources (the ones that pose as `es_extended` or `qb-core`) listen to that event
  directly to offer exports under another resource's name. VI:MP does the same: `exports()` also registers that
  event, and an export that is not found is looked up through it.
- Exports declared in the manifest (`export 'fn'`, `server_export 'fn'`): the global function with that name is
  exported.

**Possible and clear.**

- `provide`: a resource that says `provide 'mysql-async'` answers `exports['mysql-async']`.

**Depends on something else.** Exports between Lua and JS or C#.

## 4. Natives

### The game's

**Exists.** `vimp.asi` exposes, under their FiveM names, the 1501 GTA VI natives with a reviewed name
(`GET_ENTITY_COORDS` as `GetEntityCoords`), with types, vectors and handle translation. `Citizen.InvokeNative`
accepts the GTA VI identifier.

**As in the game.** The game's natives are exposed as GTA VI has them, nothing converted: GTA VI's names in
FiveM's CamelCase (`UI_PROMPT_SET_VISIBLE` is `UiPromptSetVisible`), GTA VI's arguments, GTA VI's results. There
are no aliases with GTA V's or RedM's names (no `PromptSetText`, no `CreateVarString`). What the community
documents about GTA VI's natives works in VI:MP as written, and nobody takes a GTA V native for one that behaves
the same. Natives the NativeDB leaves unnamed are `N_0x<hash>`, as in FiveM; when VI:MP works one out from the
game's code, it gets its name in `tools/natives_vimp_names.json` (with how it was found) and
`tools/gen_fivem_natives.py` puts it in the table. What is not a native stays FiveM's: events, exports, state bags,
`fxmanifest.lua`. That is the framework, not a conversion.

When the engine needs more than the natives to make something work, `vimp.asi` does it underneath, and the script
calls the natives as one of the game's scripts would. The case so far is the game's prompts, below.

**The game's prompts (`UiPrompt*`).** A script makes one as the game's scripts do:

```lua
local p = UiPromptRegisterBegin()
UiPromptSetControlAction(p, GetHashKey('INPUT_ENTER'))  -- 0-3: the control's slot; 4: refused
UiPromptSetText(p, 0x6C6FF39C)                          -- a game label's hash ("Omitir")
UiPromptSetStandardMode(p, 1)
UiPromptRegisterEnd(p)
-- every frame: UiPromptIsJustPressed(p), UiPromptIsPressed(p), UiPromptHasHoldModeCompleted(p)...
```

- In GTA VI a prompt is drawn only if its group was added to the prompt manager that frame, and no native adds a
  group: only the game's own systems do. So `vimp.asi` puts every prompt a script registered
  (`UiPromptRegisterEnd`) into VI:MP's group and adds that group, every frame. `UiPromptDelete` takes it out, and a
  resource that stops has its prompts deleted. This is checked against the game's bytes when `vimp.asi` starts; on
  another game build, or if a check fails, it stays off and says so in `vimp.log` (the prompts are made, not shown).
- `UiPromptSetText` is `0x62CFE87AB90C8339`, unnamed in the NativeDB; VI:MP named it from the game's code (see
  `tools/natives_vimp_names.json`). The native takes a game label's hash. **VI:MP extension:** a string instead
  of the hash is the text itself (`UiPromptSetText(p, 'Open the shop')`), since the game has no native to add a
  label of its own.
- `prompt_debug=1` in `vimp.ini` writes to `vimp.log` the state of the scripts' prompts (`ui=0` is drawn, any other
  number is why not) and the label (hash and text) of every game prompt you come near, to find label hashes.
- The game draws its prompts in the bottom right corner; VI:MP's voice chip sits above them.
- Test resource: `vimp-server --cfg testdata\prompts\server.cfg` (resource `native-prompt`).

**The real state.** Of 273 natives heavily used by resources, 169 exist (158 under the same name and 11 provided by
VI:MP) and 104 do not exist under that name. The full list is in FIVEM-NATIVES.md. By group:

| Group | Same name in VI | Reading |
|---|---|---|
| ENTITY 73 %, CLOCK 86 %, FIRE 80 %, DECORATOR 83 % | High | They work almost directly |
| TASK/BRAIN 53 %, STREAMING 44 %, PED 40 %, CAM 36 %, VEHICLE 33 %, WEAPON 33 % | Medium | The basics are there. Many are missing |
| PLAYER 23 %, GRAPHICS 17 %, AUDIO 17 %, MISC 17 % | Low | They have to be emulated |
| HUD 4 %, NETWORK 5 % | Almost nothing | GTA VI's interface and network are different |
| STATS, NETWORKCASH, NETSHOP, SOCIALCLUB, MOBILE, APP, DATAFILE, CUTSCENE | 0 % | They belong to GTA Online. They do not exist |

**Possible and clear: emulate with other natives or with VI:MP's own data.**

- Network: `NetworkGetNetworkIdFromEntity`, `NetworkGetEntityFromNetworkId`, `NetworkDoesNetworkIdExist`,
  `NetworkHasControlOfEntity`, `NetworkGetEntityOwner`, `NetworkIsSessionStarted`. They come from VI:MP's entity
  registry, not from the game.
- Maths: `GetDistanceBetweenCoords`, and `GetEntityVelocity` if there is another way to read it.
- The "disabled" variants of the controls (`IsDisabledControlPressed`): the game has the normal ones.
- Creation: GTA VI creates asynchronously (`VI_CREATE_PED_ASYNC`, `VI_CREATE_VEHICLE_ASYNC`,
  `VI_CREATE_OBJECT_ASYNC`). `CreatePed`, `CreateVehicle` and `CreateObject` can be offered with FiveM's signature
  by waiting inside the script's thread. The arguments of the vehicle one are not decoded yet.

**Needs research, one by one.**

- On-screen text and drawing (`DrawText`, `SetTextFont`, `BeginTextCommand...`, `DrawMarker`, `DrawLine`): GTA VI
  does not have GTA V's. There are `DRAW_RECT_RT` and `DRAW_SPRITE` (DRAW group). The realistic route is for VI:MP
  to draw with its own overlay and offer these functions on top. 3D markers need projecting to the screen.
- Blips: GTA VI has `BLIP_ADD_FOR_COORDS`, `BLIP_ADD_FOR_ENTITY`, `BLIP_ADD_FOR_RADIUS`, `SET_BLIP_SPRITE`,
  `SET_BLIP_SCALE`. `AddBlipForCoord` and friends can be offered on top. Icon and colour numbers will not be GTA
  V's.
- Clothing: there is no `SetPedComponentVariation`. There are `_GET_PERSCHAR_OUTFIT` and `_SET_PERSCHAR_OUTFIT` and
  an inventory system (ITEMDATABASE, INVENTORY). FiveM clothing resources will not work as they are: the component
  numbers belong to GTA Online's models.
- Weapons (`GiveWeaponToPed`, ammo), animations (`TaskPlayAnim`: VI has `PLAY_ENTITY_SCRIPTED_ANIM`), vehicle mods,
  plates, fuel, weather, sounds, screen fades (`DoScreenFadeOut`), notifications and on-screen help.
- The 552 natives with a guide name (they start with `_`) are not exposed to scripts. They can be, with an
  "unreviewed" warning.

**Not possible.**

- Calling natives by their GTA V identifier (`Citizen.InvokeNative(0x...)` with GTA V numbers): those numbers do
  not exist in GTA VI. The identifier can be translated to a name for the 978 that match, with a table. The rest
  fail.
- All of GTA Online: money, stats, shop, Social Club, phone.
- GTA V data: names of GTA V models, animations, weapons, zones, icons and controls. A resource that asks for the
  model `adder` or the animation `missheist...` will not find them even if the native exists. This is not fixed in
  VI:MP: it is fixed in the resource.

### FiveM's own

There are 388 that do not depend on GTA V, and VI:MP has 122. The missing ones fall into these groups:

| Group | Verdict |
|---|---|
| ACE, resource metadata, raw state bags, convars with change listeners, registered commands | Done |
| Players (`GetPlayerIdentifierByType`, `GetPlayerToken`, `DoesPlayerExist`, `GetPlayerPing`, `SetPlayerName`, `TempBanPlayer`, `GetPlayerTimeOnline`) | Possible and clear |
| Resources (`StartResource`, `StopResource`, `SaveResourceFile`, `ScheduleResourceTick`) | Possible and clear |
| HTTP (`PerformHttpRequest`, `SetHttpHandler`) | Possible. It needs an HTTP library |
| Entities on the server (about 110: `GetEntityHealth`, `GetVehiclePedIsIn`, `GetAllVehicles`...) | Depends on what VI:MP syncs. Each fact the server knows gives a function |
| Buckets and culling (`SetPlayerRoutingBucket`, `SetEntityRoutingBucket`, `SetPlayerCullingRadius`) | Possible and clear: it is filtering on the server |
| Colshapes | Possible: pure geometry on the server |
| Raw keys (`IsRawKeyDown`...), `GetCurrentServerEndpoint`, `IsNuiFocused` | Possible and clear in `vimp.asi` |
| NUI and DUI | Section 7 |
| Mumble | Section 8 |
| Timecycles, runtime textures, fonts, handling, doors (the `gta5` ones) | Research. They touch game memory |
| Commerce (`DoesPlayerOwnSku`...), `GetPlayerGuid` | Do not apply. They can stay as functions that answer "no" |
| Discord status (`SetRichPresence`, `SetDiscordAppId`, `SetDiscordRichPresence*`) | Done: the launcher shows it in Discord (DISCORD.md) |

## 5. State bags

**Exists.** `Player(id).state`, `LocalPlayer.state`, `Entity(id).state`, `GlobalState`, `:set(k, v, replicated)`,
`AddStateBagChangeHandler`, replication to clients, and the client can write its own player bag.

- As in FiveM, `LocalPlayer.state.x = v` on the client is **not** replicated: only `:set(k, v, true)` reaches the
  server.
- `GetStateBagValue`, `SetStateBagValue`, `StateBagHasKey`, `GetStateBagKeys`, `EnsureEntityStateBag`.
- `Player()` and `Entity()` accept an already created object, as in FiveM.

**Possible and clear.**

- The client can only write bags of entities it controls. Today, only its own player bag.
- Read-only `GlobalState` on the client.
- Entity bags by network identifier (`entity:<netId>`) and local ones (`localEntity:<handle>`).
- Sending entity bags only to those who have the entity in range.
- Rate and size limits.
- Deleting the bag when the entity goes away.

## 6. Resources

**Exists.** `fxmanifest.lua` and `__resource.lua`, globs, `dependency`, `server.cfg` with `ensure`, `start`,
`stop`, `exec`, `set`, `setr`, `sets`, `[category]` folders, sending client scripts, `LoadResourceFile`,
`GetResourceState`, `GetResourcePath`, `GetResourceMetadata`, `GetNumResourceMetadata`. The manifest runs as Lua, as in FiveM (every global name a directive; variables, `if` and
loops work), in a sandbox with only `string`, `table` and `math`, a million instructions and 16 MB; one that does not
run is read as text (`server/src/resources.rs`, the idea from SixM). Server KVP (`SetResourceKvp`, `GetResourceKvpString`/`Int`/`Float`, `DeleteResourceKvp`,
`StartFindKvp`/`FindKvp`/`EndFindKvp`) in `kvp/<resource>.json` beside `server.cfg`, written safely at most once a
second (`server/src/kvp.rs`). While the server runs:
the console commands `restart`, `ensure`, `start`, `stop` and `refresh` (also through `ExecuteCommand` with the
`command.<name>` right), `onResourceStop`, and `vimp_autoreload` (`docs/RESOURCES.md`). From scripts, `StartResource` and `StopResource`
(no command right needed, as in FiveM; done once the calling script returns), a cancelable `onResourceStarting`
and `onResourceListRefresh` (the idea of the script side comes from gecko-vimp). Cached, verified download: a game keeps the files it got (by
SHA-256, in `vimp-cache` beside vimp.ini, 512 MB at most) and the server sends a kept file's hash instead of its
bytes (`docs/PROTOCOL.md`).

**Possible and clear.**

| Missing | Note |
|---|---|
| `provide` | A resource alias |
| `dependency` constraints (`/server:5000`, `/onesync`, `/gameBuild:...`) | Accept them and answer yes where it makes sense |
| `server_only`, `lua54`, `game`, `fx_version`, `this_is_a_map` | Accept without complaining. `game 'gta5'` must not prevent loading |
| `@resource/file.lua` in `shared_script` | This is how ox_lib is loaded. It is dropped on the client side today: it has to be sent |
| `SaveResourceFile` | Only inside the resource's folder |

**Needs research.**

- `data_file` and the `stream/` folder: in FiveM they load models, maps, `handling.meta` and `vehicles.meta`. In
  GTA VI the formats are different and there are no tools. Added cars and maps stay out until that base exists.
- `loadscreen`: depends on NUI.
- FiveM's system resources (`sessionmanager`, `spawnmanager`, `mapmanager`, `chat`, `hardcap`, `baseevents`) come
  from `cfx-server-data`. Their licence has to be checked. Several resources require them as a dependency
  (`spawnmanager` above all), so VI:MP needs its own versions. VI:MP now ships `sessionmanager`, `spawnmanager`
  and `hardcap`, adapted from vimp (gecko-vimp), GPL-3.0-or-later (`docs/RESOURCES.md`); `chat` is part of VI:MP.
  `mapmanager` is missing; `baseevents`' server events are sent by the server itself (section 2).

**Decided (2026-12-10).** `GetGameName()` answers `fivem`, as in FiveM, so that resources that check it run
unchanged. `IsVimp()` answers `true` for those who want to tell the difference.

## 7. NUI

**Exists** (option 1 below, `docs/NUI.md`). A resource's `ui_page` shows in a transparent WebView2 window that
`vimp.exe nui` keeps over the game's window. `SendNUIMessage` (a `message` event in the page), `RegisterNUICallback`
(the page's `fetch` or `XMLHttpRequest` to `https://<resource>/<name>`), `SetNuiFocus`, `IsNuiFocused` and
`GetParentResourceName()` in the page work. Missing: DUI, `nui://` URLs, `SendLoadingScreenMessage`, and
`SetNuiFocusKeepInput` (accepted, ignored). With no page, callbacks that look like "ready" are still called once.

**How it is in FiveM.** A Chromium (CEF) inside the game draws the pages of every resource over the picture.
`ui_page` declares the page, `SendNUIMessage` sends it a message, the page answers with
`fetch('https://resource/callback')`, and `SetNuiFocus` gives it the mouse and keyboard. DUI draws a page onto a
texture in the world.

**Possible. One has to be chosen.**

1. **WebView2** (the Edge browser, already installed on Windows 11) in a transparent window over the game. The
   fastest to build, and it does not add 200 MB. It does not work in exclusive fullscreen and cannot draw inside
   the world.
2. **Off-screen CEF** in a separate process, with the image composited by the `vimp.asi` overlay. The same as
   FiveM: it always works and allows DUI. About 200 MB and considerably more work.

The recommendation is option 1, to have HUDs, menus and inventories soon, with the internal interface designed so
it can switch to option 2. Either way these have to be provided: `nui://resource/file` and
`https://cfx-nui-resource/`, `GetParentResourceName()` in the page, callbacks through `fetch`, `SetNuiFocus`,
`SetNuiFocusKeepInput`, `IsNuiFocused` and `SendLoadingScreenMessage`.

**Not for now.** DUI and runtime textures.

## 8. Voice

**Exists.** The `Mumble*` functions keep what the script asks for (channel, targets, proximity) but there is no
audio. The pma-voice client and server run without errors on top of that.

**How it is in FiveM.** A Mumble client and server inside FiveM, the Opus codec, 3D audio through the game's sound
engine, and effects through "submixes" (radio, phone).

**Possible.** Our own voice with Opus over UDP behind the same functions is the right plan: resources only see the
functions, not the protocol. What it has to honour for pma-voice, saltychat or mumble-voip to work:

- Channels (`MumbleSetVoiceChannel`, `MumbleGetVoiceChannelFromServerId`, `MumbleDoesChannelExist`,
  `MumbleCreateChannel` on the server) and listens (`MumbleAddVoiceChannelListen`).
- Whisper targets (`MumbleSetVoiceTarget` 1 to 30, with players and channels).
- Proximity by distance (`MumbleSetTalkerProximity`, `MumbleSetAudioInputDistance`,
  `MumbleSetAudioOutputDistance`) and per-player volume.
- `MumbleIsPlayerTalking`, `NetworkIsPlayerTalking`, `MumbleIsConnected`, `MumbleSetActive`.
- Muting from the server (`MumbleSetPlayerMuted`).
- The `mumbleConnected` and `mumbleDisconnected` events.
- The convars `voice_useNativeAudio`, `voice_use3dAudio`, `voice_useSendingRangeOnly`.

**Needs research.** Submixes (`CreateAudioSubmix`, `SetAudioSubmixEffectRadioFx`): they are audio filters that have
to be written. Our own 3D audio, outside the game's engine.

**Not possible.** Connecting to an external Mumble server (`voice_externalAddress`), unless the real Mumble
protocol is implemented.

## 9. Entities and OneSync

**How it is in FiveM.** The game serialises each networked entity into nodes. With OneSync the server reads them,
knows where each entity is and whose it is, decides who sees what (a 424 m radius and "routing buckets"), and can
create and delete entities. All traffic and pedestrians are synced too, because they are the game's network
entities.

**Exists in VI:MP.** Players with position, gait, weapon, aiming and jumping, with a network identifier given by
the server and a distance filter. Cars are in progress.

**Possible and clear.**

- An entity registry on the server (players, cars, and whatever scripts create), each with a network identifier,
  owner, model, position and bucket. From it come: `entity:<id>` for state bags, the `Network*` identifier and
  owner functions, `GetAllPeds`, `GetAllVehicles`, `GetEntityCoords`/`Heading`/`Model`/`Type` on the server,
  `DoesEntityExist`, `DeleteEntity`, and the `entityCreated` and `entityRemoved` events.
- Routing buckets: separate worlds on the same server. One number per player and per entity, and one more filter
  where distance is filtered today.
- Creating entities from the server (server-side `CreateVehicle`, `CreatePed`, `CreateObject`): the server asks a
  nearby client to create it and registers it.
- Ownership change (`NetworkRequestControlOfEntity`).

**Partial forever, unless the game's netcode turns up.**

- Every synced fact is manual work: health, damage, ragdoll, animations, doors, lights, wheels, mods. FiveM
  receives it ready-made. VI:MP will have a subset that grows.
- **Traffic and pedestrians.** Each player has their own single-player world with its own population. They will
  not see the same cars or pedestrians. Options: turn the population off (an empty world except for players), or
  have one "host" player per area share theirs. The second is a large project.
- Entity lockdown mode and server population control depend on the above.

**Needs research.** The GTA VI executable ships without class names, but GTAVI-Classes publishes `netObject`,
`CNetGamePlayer`, `CNetworkPlayerMgr` and a pool of "synced entity wrappers" with their addresses. A short probe is
worth it, to see whether the game's netcode is alive. If it were, the ceiling of all this changes.

## 10. ACE permissions

**Done** (`server/src/ace.rs`), with the same rules as FiveM:

- `add_ace <principal> <object> allow|deny`, `remove_ace`, `add_principal <child> <parent>`, `remove_principal`,
  `test_ace`, `list_aces`, `list_principals`, in `server.cfg` and in the console.
- A permission on `a.b` covers `a.b.c`. A deny always wins. Everyone inherits from `builtin.everyone`.
- A player is `player.<id>` and `identifier.<each identifier>`. The console is `system.console` and can do
  everything under `command`. A resource is `resource.<name>`.
- `RegisterCommand(name, fn, restricted)`: if not restricted, `builtin.everyone` receives `command.<name>`. If it
  is, the player needs that permission.
- `IsPlayerAceAllowed`, `IsPrincipalAceAllowed`, `IsAceAllowed`, and `ExecuteCommand` from a resource runs as
  `resource.<name>`.

**Missing.** Real identifiers. Today a player is `vimp:<name>`, which anyone can type, so an
`add_principal identifier.vimp:Alex group.admin` protects nothing. See section 12.

## 11. txAdmin

**Does not exist. Not for now.**

txAdmin is two things: a Node program that launches and watches FXServer (reads its console, sends it commands,
queries `/info.json` and `/players.json`), and the `monitor` resource, with Lua and JS scripts and an in-game NUI
menu. To run it unchanged, VI:MP would have to imitate FXServer's command line, console and HTTP ports, and have
JavaScript, NUI, ACE and `playerConnecting`. It is the sum of nearly this whole document.

**Proposed path.** First, a small administration of our own on what already exists: console commands (`status`,
`clientkick`, `say`), RCON, and `/info.json`, `/players.json` and `/dynamic.json` in FiveM's format, which also
serve server lists and bots. Real txAdmin is evaluated once JavaScript and NUI exist.

## 12. What does not apply: Cfx.re services

- **Identifiers.** `license:`, `license2:`, `steam:`, `discord:`, `fivem:`, `xbl:` and `live:` are certified by the
  Cfx.re platform. VI:MP does not have them. ESX and QBCore store everything by `license:`. **Done:** `vimp.asi` makes a key
  per install and the server gives `license:<hash of the key>` (see "What is implemented"). It does not stop
  someone from making another identity, but it is stable and makes the frameworks work. A verified identity
  (Discord or an account of our own) would be a separate service.
- The server licence key, the public server list, `cfx.re/join`, Tebex and the commerce functions.
- Game builds (`sv_enforceGameBuild`) and GTA V's DLCs.

## What is implemented

- `server/src/ace.rs`: full ACE, with its commands and functions. `add_ace` and `add_principal` lines in
  `server.cfg` are honoured.
- `server/src/prelude_compat.lua`: a second layer of the prelude, loaded on the server and in `vimp.asi`. It brings
  `CancelEvent`/`WasEventCanceled`, exports through the `__cfx_export_` event, manifest exports, resource metadata,
  raw state bags, `AddConvarChangeListener`, `GetRegisteredCommands`, `ClearTimeout`, identifiers by type, and the
  FiveM functions that do not apply (commerce, tokens) answering their neutral value.
- `tools/compat_report.py` and `docs/FIVEM-NATIVES.md`: the coverage count.
- `server/src/ident.rs`, `proto` and `client/vimp.cpp`: a per-install `license:` identifier. The key goes at the end
  of HELLO, so an older server or client keeps working.
- `third_party/cfxlua` and `third_party/mlua-sys`: the server's and the client's Lua is CfxLua, with native vectors.
- `server/src/http.rs`: `/info.json`, `/players.json` and `/dynamic.json` in FXServer's format, on the TCP port
  with the same number as the game's UDP port. It only publishes variables set with `sets`; those from `set` are
  left out, because they may hold secrets. It does not reveal player addresses.

Tested with `cargo test`, the pma-voice server with a bot joining radio 5, and the pma-voice client in
`scripts_test` with 0 script errors.

## Proposed order

1. Manifest as real Lua, `@resource/file` (hot stop of resources: done).
2. `playerConnecting` with deferrals: done (`docs/RESOURCES.md`).
3. The server's entity registry, network identifiers and routing buckets.
4. CfxLua with native vectors: done.
5. Native `oxmysql` and `PerformHttpRequest`.
6. NUI with WebView2: done (`docs/NUI.md`).
7. Emulated natives in batches: entity creation, blips, text and markers, controls.
8. JavaScript with Node. Then, txAdmin.

## Decisions taken

2026-12-10:

1. **NUI: WebView2 for now.** Technical debt noted: move to CEF as FiveM does, for resources that depend on CEF's
   details.
2. **Identity: a per-install `license:`.** Done. `vimp.asi` makes a key once (`%LOCALAPPDATA%\VIMP\license.key`)
   and says it in HELLO; the server publishes only its SHA-256 cut to 40 hex digits, as `license:` and `license2:`,
   and uses it in ACE (`identifier.license:<hash>`). It tells installs apart; it does not prove who somebody is.
3. **Population: a world with players only.** No shared traffic or pedestrians by default. Since 2026-12-13
   `vimp_population N` shares one player's people and traffic in each area with the others (docs/POPULATION.md).
4. **JavaScript: a native `oxmysql`.** The plan is an `oxmysql` resource of our own, written in Rust, with the same
   exports (`query`, `single`, `scalar`, `insert`, `update`, `prepare`, `transaction` and their `_async` variants,
   plus `MySQL.*`). **Done (2026-12-13)**, built into the server rather than as a resource: `MySQL.query/single/
   scalar/insert/update/prepare/transaction` with callbacks and `.await`, mysql-async's `MySQL.Async`/`MySQL.Sync`,
   and `exports.oxmysql:*` (and `*_async`) when no resource named oxmysql runs; `@oxmysql/lib/MySQL.lua` in a manifest
   is skipped. The database is SQLite in `vimp_sql` (default `vimp.sqlite3`, beside server.cfg; `off` for none), on a
   thread of its own, with `?`, `@name` and `:name` parameters, a 5 s limit per query, 10 000 rows, 64 waiting per
   resource and ATTACH refused (`server/src/db.rs`; the design follows SixM's). SQL only MySQL speaks (ENGINE=...) does
   not run. Technical debt noted: full Node, for txAdmin and server resources in JavaScript.
5. **`GetGameName()` answers `fivem`.** Done, with `IsVimp()`.
6. **Lua: CfxLua.** Done, with native vectors; see section 1.

2026-12-11:

7. **The game's natives as they are.** GTA VI's names in CamelCase and GTA VI's arguments, with no GTA V or RedM
   aliases, at least for now; see "As in the game" in section 4. What the engine needs on top is done by
   `vimp.asi` underneath. The GTA V-named functions proposed above (`CreatePed`, `AddBlipForCoord`...) wait.

## Server-made vehicles (2026-12-13)

Server scripts may call `CreateVehicle(model, x, y, z, heading)` (also `CreateVehicleServerSetter`): the model is
GTA VI's 64-bit key or its name (`'adder'`; `GetModelKey(name)` gives the key: the low 64 bits of MurmurHash3 of the
lower-case name, found by Kerosene), not a GTA V `GetHashKey`. It returns a network id at once (60000 and up); the
server keeps the vehicle still where it was made, everyone near sees it as any other car, and the nearest player
whose game takes vehicles drives it (as a car left behind). It stays until `DeleteEntity`, or until its resource
stops. Ideas from gecko-vimp and SixM. The server side is tested with protocol clients; the copy and the take-over in
the game use the client's existing car machinery.

`CreatePed(pedType, model, x, y, z, heading)` makes a person the same way (`DeletePed`/`DeleteEntity` removes it,
`GetAllPeds` lists it): it stands where it was made, everyone near sees a copy (as of a player, `ENTITY_PED`), and no
player's game drives it (a shopkeeper, a guard).

`CreateObject(model, x, y, z, ...)` (and `CreateObjectNoOffset`) makes an object (`ENTITY_OBJECT`): every game near
makes it once with ViceHook's `spawnObject`, frozen where it was made; `DeleteObject`/`DeleteEntity` removes it,
`GetAllObjects` lists it, `GetEntityType` says 3. Its heading is not sent yet (it faces north).

Copies of people (`ENTITY_PED`: these, and a population host's) are made the way players' copies are; before this
change the client made copies of players only.

