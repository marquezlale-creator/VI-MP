# Examples: running a VI:MP server elsewhere

Ways to run `vimp-server` outside `vimp host`, one folder each. Every folder holds all it needs and its
own README; nothing in the rest of the repository depends on them, so one can be added, changed or
dropped on its own.

| Folder | For |
|---|---|
| [`pterodactyl/`](pterodactyl/) | A Pterodactyl panel (1.x): an egg that builds the server from source on the node, follows a branch or the stable or beta releases, and a node updater that restarts servers when there is something new. |
| [`systemd/`](systemd/) | A Linux machine (VPS, home server): a sandboxed systemd service under a user of its own, and bigger UDP buffers. |

Each one runs the same `vimp-server` (`vimp-server --help`): the game on a UDP port and the server list's
`info.json` on the TCP port of the same number, 7788 when none is given.

To add one (Docker Compose, a systemd service, another panel...): a new folder here with a README that
says what it is for, what it needs and how to set it up, and a line in the table above.
