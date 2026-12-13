# Discord status (Rich Presence)

While `vimp play --wait` runs the game (the window's Play button does), the player's Discord profile can show
that they play VI:MP: "In a VI:MP server · With 4 other players · 12:34 elapsed". The launcher sends it to the
Discord app on the same PC over Discord's local IPC (`\\.\pipe\discord-ipc-0`); nothing goes over the Internet
from VI:MP for it. Discord shows it to the player's friends. Code: `cli/src/discord.rs`.

## What it needs

A Discord application id (a number, from Discord's developer portal), in this order:

1. The server's, when its client scripts call `SetDiscordAppId("1234...")` (the images then come from the
   server's application).
2. `discord_app_id` in config.ini (`vimp config discord_app_id 1234...`).

With neither, nothing is shown. `vimp config discord 0` turns it off whatever a server asks.

## What is shown

| State in the game | Text | Second line |
|---|---|---|
| connecting, in the queue | Joining a VI:MP server | Connecting |
| connected | `SetRichPresence` text, else "In a VI:MP server" | With N other players, and the time since joining |
| refused, lost, game closed | nothing (Discord clears it) | |

The server's address is shown (as the image's text) only with `vimp config discord_show_server 1`.

## For server scripts (FiveM's natives)

Client scripts call the same functions as on FiveM:

```lua
SetDiscordAppId("123456789012345678")
SetRichPresence("Racing at the docks")
SetDiscordRichPresenceAsset("logo")            -- an image of the server's application
SetDiscordRichPresenceAssetText("My server")
SetDiscordRichPresenceAssetSmall("police")
SetDiscordRichPresenceAssetSmallText("On duty")
SetDiscordRichPresenceAction(0, "Join our Discord", "https://discord.gg/example")  -- buttons 0 and 1, http(s) only
```

They reach the launcher through the game's status file (`vimp-status.txt`, `rp_<key>=` lines; client/status.h)
at most once a second. Texts are cut to 128 characters (button labels to 32); a server leaving resets them.
