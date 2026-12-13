# Resource pages (NUI)

VI:MP shows a resource's `ui_page` with FiveM's NUI functions, so a resource can bring its own HTML menu or HUD.

The trainer (`vimp-trainer`, an F1 menu for vehicles, teleports, weapons and the server's time and weather) is a
resource of its own, kept and shipped apart from VI:MP: it is not in this repository, the example `server.cfg` or the
release. A server adds it like any resource (copy it into `resources` and `ensure vimp-trainer`).

## How resource pages work

FiveM draws every resource's `ui_page` with a Chromium inside the game. VI:MP uses the WebView2 that Windows already
has, in a window of its own over the game (decision of 2026-12-10, see FIVEM-COMPAT.md section 7):

1. The server sends a resource's client files, and its `ui_page` path as one more file (`__vimp_ui_page`). An older
   client keeps that as a file nobody reads.
2. When such a resource starts, vimp.asi (`client/nui.cpp`) starts `vimp.exe nui` once: the `vimp.exe` that started
   the game says where it is (`VIMP_NUI_HOST`; `nui_host` in `vimp.ini` also works). It listens on a free local
   port and hands it over with the game's window. With it goes a random secret (`--token`): the window's first frame must carry it, or the game
   closes the connection, so another program on the PC cannot read the pages' files or call their callbacks.
3. `vimp nui` (`cli/src/nui.rs`) opens a borderless, transparent window owned by the game's window, on top of its
   client area, which it follows ten times a second. Every page is an iframe of one root page, served from memory
   at `http://nui.localhost/<resource>/<file>`.
4. Into every HTML file goes a small script first: `GetParentResourceName()`, and `fetch` or `XMLHttpRequest` to
   `https://<resource>/<name>` (also jQuery's `$.post`) become a call to that resource's `RegisterNUICallback`. The
   answer comes back as the response body (JSON).
5. `SendNUIMessage(data)` reaches the page as a `message` event, as in FiveM (`window.addEventListener('message')`).
   Messages sent before the page loads wait for it.
6. While no page has the focus the window lets the mouse through and never takes the keyboard. `SetNuiFocus(true,
   true)` brings it to the front (vimp.asi allows it to take the foreground) and gives the page both; the game does
   not get keys meanwhile, and key mappings (`RegisterKeyMapping`) wait. `SetNuiFocus(false, false)` gives the game
   the foreground back.

The frames on the socket are `u32 length`, then `u8 kind` and its fields (each `u32 length` and bytes):

| Kind | Way | Fields |
|---|---|---|
| 1 file | to the window | resource, path, bytes |
| 2 page | to the window | resource, ui_page path |
| 3 drop | to the window | resource |
| 4 message | to the window | resource, JSON |
| 5 focus | to the window | resource, keyboard `1`/`0`, cursor `1`/`0` |
| 6 reply | to the window | call id, text |
| 10 call | to the game | resource, callback name, body, call id |
| 11 hello | to the game | (none) |

Limits, for now:

- It does not work with the game in exclusive fullscreen (a window cannot be drawn over it). Larp's windowed and
  borderless modes are fine.
- No DUI (pages drawn on textures in the world), no `nui://` URLs, no loading screens.
- `SetNuiFocusKeepInput` is accepted and ignored: with the focus, the game gets no input.
- A page that holds the focus also covers the game's own cursor; the mouse is the page's until it lets go.

## Functions added with it

Added for the first menu built on NUI (a trainer), and open to any resource:

| Function | Notes |
|---|---|
| `SendNUIMessage`, `RegisterNUICallback`, `SetNuiFocus`, `IsNuiFocused`, `GetParentResourceName` in the page | See NUI below |
| `CreateVehicle(model, x, y, z, heading)` | GTA VI makes vehicles over a few frames: the script's thread waits (call it from a thread or a callback). Returns 0 if the game would not make it |
| `DeleteEntity`, `DeleteVehicle` | The native takes a pointer; this hides it, as FiveM does |
| `GetGroundZFor_3dCoord(x, y, z)` | Returns `found, z`, as in FiveM |
| `GetVehiclePedIsIn(ped, last)` | On top of `GET_VEHICLE_PED_IS_USING` |
| `GetEntityModel(e)` | The whole 64-bit key (the plain native keeps 32 bits) |
| `GiveWeaponToPed(ped, weapon, ammo)` | GTA VI keeps weapons as inventory items: `weapon` is the item's hash (joaat of its `WEAPONSPEC_*` name, or that name), not a GTA V weapon hash. Only the player's own ped; needs `weapon_give=1` (the default). Returns `true`, or `false` and why |

Natives GTA VI does not have, so resources must do without: `SetPedArmour` (no armour), ammo by weapon, `NetworkOverrideClockTime` (keep the clock on the server and set it in each game).
