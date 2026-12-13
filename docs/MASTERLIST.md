# Public server list (masterlist heartbeat)

A server can ask to appear in the launcher's **Public** tab. It does so by sending a small heartbeat to the
masterlist about once a minute. This is **off by default**, so a private or test server is never listed by
accident.

## Turning it on

In `server.cfg`:

```
sv_hostname "My VI:MP server"
sv_maxclients 32
endpoint_add_udp "0.0.0.0:30120"

set sv_master 1
# Optional: another masterlist (http or https)
# set sv_masterUrl "https://masterlist.vimp.app/heartbeat"
```

| Convar | Default | Meaning |
|---|---|---|
| `sv_master` | `0` | `1` sends the heartbeat; `0` (or unset) sends nothing |
| `sv_masterUrl` | `https://masterlist.vimp.app/heartbeat` | Where the heartbeat goes. Only `http://` and `https://` URLs are accepted |

The server must listen on an address other players can reach (`0.0.0.0`, with the UDP port and the TCP port of
the same number open in the firewall). If it listens on `127.0.0.1` only, the server warns in its window.

## What is sent

A `POST` with a JSON body, every 60 seconds (sooner if the masterlist's `ttl` is under two minutes), starting
right after the server starts:

```json
{"name":"My VI:MP server","port":30120,"players":3,"max_players":32,"version":"0.2.5-beta.4","locked":false}
```

- `name` comes from `sv_hostname` (or `--name`), without FiveM colour codes (`^0`..`^9`) or control
  characters, at most 64 characters.
- `port` is the port the server listens on, `players` the players connected now, `max_players` comes from
  `sv_maxclients` (or `--max`), and `version` is the server's version.
- `locked` is `true` when players need a password to join (`sv_password` or `--password`), else `false`. The
  password itself is never sent.

Nothing else is sent: no Windows user name, no file paths, no e-mail. The masterlist sees the IP address the
request comes from, as any server you connect to does.

### Signed heartbeats

The server makes an Ed25519 key the first time it publishes, in `server.key` beside `server.cfg` (64 hex
digits; keep it private, and keep it when you move the server: it is what ties the listing to you). Every heartbeat
then carries three more fields:

```json
{"name":"My VI:MP server", ..., "locked":false,"t":1700000000,"key":"<public key, 64 hex>","sig":"<128 hex>"}
```

- `t` is the server's clock in unix seconds, `key` the public key.
- `sig` is the Ed25519 signature of the bytes `vimp-heartbeat-v1` followed by the body exactly as sent, up to
  (without) `,"sig":...` and with the closing `}`.

A masterlist that checks them can keep one listing per key (a second server cannot take over a name someone else
holds), refuse a forged heartbeat, and refuse a replayed one whose `t` is far from its own clock. A masterlist that
does not know the fields ignores them. `master::check_signed` in `server/src/master.rs` is the check, for a
masterlist written in Rust. The log shows the public key at start. If the file cannot be written, the server says so
and sends unsigned heartbeats.

The masterlist answers `{"ok":true,"verified":true|false,"ttl":120}`. `verified` tells whether the masterlist
could reach the server back on that port; `ttl` is how many seconds the entry stays listed without another
heartbeat.

## The server's log

One line at start (`masterlist: off ...` or `masterlist: publishing to ...`), then one line only when the
outcome changes, for example:

```
masterlist: listed (verified)
masterlist: heartbeat failed: Failed to connect to masterlist.vimp.app port 443
masterlist: listed (verified)
```

The heartbeat runs Windows' own `curl.exe` on a thread of its own, so a slow or unreachable masterlist never
delays the game's tick.

## Running a masterlist

`vimp-masterlist` (in the release, and `cargo build --release -p vimp-server`) is the list's service:

```
vimp-masterlist --bind 0.0.0.0:8080 [--require-signed]
```

- `POST /heartbeat`: what servers send (above). It checks every field, the signature of a signed heartbeat and its
  time (within 5 minutes of its own clock), and keeps each address for the key that signed it: another key, or an
  unsigned heartbeat, cannot take it while the listing lives (120 s without a heartbeat); a key that moves takes its
  listing along. `--require-signed` refuses unsigned heartbeats. One heartbeat per address every 10 s.
- It asks each new server over UDP (an INFO request to the address the heartbeat came from) whether it answers;
  `verified` in the answer says so.
- `GET /servers`: the verified servers, as the launcher reads them (`cli/src/masterlist.rs`), most players first;
  `GET /servers?all=1` all of them. Each entry also says `"signed"`.
- It keeps everything in memory, at most 5,000 listings and 256 connections at once. It speaks plain HTTP: put it
  behind a TLS proxy (Caddy, nginx) for the `https://` address servers and launchers use.

Code: `server/src/masterlist.rs` (tested) and `server/src/bin/vimp-masterlist.rs`.
