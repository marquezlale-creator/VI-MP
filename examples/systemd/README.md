# vimp-server as a systemd service (Linux)

Runs `vimp-server` on a Linux machine (a VPS, a home server) as a service: it starts at boot, comes back if it
stops, and runs under a user of its own that can read and write only its folder. The game itself is Windows-only;
the server is not.

| File | What it is |
|---|---|
| `vimp-server.service` | The service: user `vimp`, folder `/srv/vimp`, UDP and TCP 7788, sandboxed (no new privileges, read-only system, no devices, a system-call filter, memory and task limits). |
| `90-vimp-udp.conf` | Bigger UDP buffers, so bursts with many players are not dropped by the kernel. |

## Setup

As root, on a machine with Rust (`rustup`):

```
git clone https://github.com/bcortezf/VI-MP && cd VI-MP
cargo build --release -p vimp-server
useradd --system --home /srv/vimp --shell /usr/sbin/nologin vimp
install -d -o vimp -g vimp -m 750 /srv/vimp
install -o root -g vimp -m 755 target/release/vimp-server /srv/vimp/
cp -r testdata/example/resources testdata/example/server.cfg /srv/vimp/   # or your own server.cfg and resources/
chown -R vimp:vimp /srv/vimp/resources /srv/vimp/server.cfg
install -m 644 examples/systemd/vimp-server.service /etc/systemd/system/
install -m 644 examples/systemd/90-vimp-udp.conf /etc/sysctl.d/ && sysctl --system
systemctl daemon-reload
systemctl enable --now vimp-server
```

Open the port: `ufw allow 7788/udp` and `ufw allow 7788/tcp` (the TCP port serves `info.json` to server lists), or
the same in your provider's firewall. Set `sv_master 1` in `server.cfg` to be listed (the heartbeat goes through
`curl`: `apt install curl` if it is missing).

## Day to day

- Its console output: `journalctl -u vimp-server -f`.
- Restart after changing `server.cfg`: `systemctl restart vimp-server`. Resources can also be restarted while it
  runs (`vimp_autoreload 1` in `server.cfg`, `docs/RESOURCES.md`).
- Update: build again, `install` the new `vimp-server` over the old one, `systemctl restart vimp-server`.
  `server.cfg`, `resources/`, `bans.json` and `kvp/` stay.
- The service has no console to type into (stdin is closed). Kicks and bans: from the chat with ACE rights
  (README, "Kick and ban").

Another folder or port: change `WorkingDirectory`, `ExecStart` and `ReadWritePaths` together, then
`systemctl daemon-reload`.

The hardening and UDP buffer ideas come from Menyoo DX12's relay hosting guide; these files are written for VI:MP.

## The masterlist and the introducer

`vimp-masterlist.service` and `vimp-introducer.service` run the public list (docs/MASTERLIST.md) and the rooms /
relay service (docs/INTRODUCER.md) the same way, from `/srv/vimp`. Edit the `--relay` address (or remove it) in the
introducer's unit, put a TLS proxy in front of the masterlist, then
`systemctl enable --now vimp-masterlist vimp-introducer`. Neither keeps anything on disk.
