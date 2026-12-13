# Rooms: joining a server behind a router (NAT punching)

A server at home is often behind a router with no port open, and sometimes behind a provider's shared address
(CGNAT), where UPnP (`sv_upnp 1`) cannot help. An **introducer** gets players in anyway: a small UDP service on any
machine with a public address. It only introduces; the game goes straight between the player and the server.

## Hosting

```cfg
# server.cfg
set sv_introducer "intro.example.org"      # host[:port], port 7790 by default
```

At start the server makes (or reads) its key, `server.key` beside `server.cfg`, the same one that signs masterlist
heartbeats. Its room code comes from that key, so it stays the same across restarts and moves (keep the file). The
window says:

```
introducer: keeping room YPSDKH22SFXS at 203.0.113.10:7790
introducer: room YPSDKH22SFXS, seen as 198.51.100.7:40001; players join with room:YPSDKH22SFXS@203.0.113.10:7790
```

Give players `room:YPSDKH22SFXS@intro.example.org`.

## Joining

- `vimp play room:YPSDKH22SFXS@intro.example.org`, or `server=room:YPSDKH22SFXS@intro.example.org` in `vimp.ini`.
  The code is read like a join code: upper or lower case, dashes ignored, `i`/`l` as 1 and `o` as 0.
- `vimp-bot --server room:...@...` and `vimp-bot --audit 10 --server room:...@...` test it.

## Running an introducer

```
vimp-introducer --bind 0.0.0.0:7790
```

Open UDP 7790. It keeps rooms in memory (forgotten 70 s after the server's last REGISTER), answers at most 20
datagrams per IP address in 10 s, and prints one line a minute (rooms, registrations, introductions). It stores
nothing on disk. Answers are no bigger than the questions, so it cannot be used to amplify a flood.

## The relay (when punching fails)

Started with `--relay <its public IP>`, the introducer also passes the game for players whose routers do not let
punching through (two "symmetric" NATs: some mobile and company networks):

```
vimp-introducer --bind 0.0.0.0:7790 --relay 203.0.113.10
```

A player whose client got no PUNCH from the server within 1.5 s asks for the relay (RELAY_REQ); the introducer
opens a UDP port for that player and offers it (RELAY_OFFER). The client sends the game there as to the server; the
introducer passes each datagram to the server inside RELAY_DATA, over the mapping the server's REGISTERs keep open,
and back. The server sees each relayed player at an address of its own (`fd56:5652:454c:4159::<tag>`), so bans,
limits and everything else work per player. At most 64 players are relayed at once, 256 KB/s each way each, only
datagrams from the IP address that asked are passed, and an idle relay closes after 60 s. Its ports are ephemeral
ones: open that range in the firewall. The relay costs its machine the players' bandwidth (a player sends about
2-5 KB/s and gets 5-40 KB/s, more in a crowd).

`vimp-bot --relay --server room:...@...` goes through the relay even when punching works, to test it.

## How it works

Every 20 s the server sends REGISTER from its game socket: its public key, the time and an Ed25519 signature of
both, so nobody else can take its room and an old REGISTER cannot be replayed (the time must be within 5 minutes of
the introducer's clock). Sending from the game socket keeps the router's mapping for that port open, and the
introducer learns the public address and port the world sees.

A player's client sends LOOKUP with the room code from its own game socket, before HELLO. The introducer answers
INTRO with the server's address and, at the same moment, sends INTRO with the player's address to the server. The
server sends three PUNCH datagrams to the player: its router now lets the player's packets in, and the player's
HELLO (which the client repeats until WELCOME) reaches the server. Layouts: `proto/src/rendezvous.rs`
(`client/rendezvous.h` in the game).

## Limits

- Two "symmetric" NATs (some mobile networks and company firewalls, which change the port for each destination)
  cannot punch through; they need an introducer started with `--relay` (above).
- IPv4 and IPv6 both work, but the player, the introducer and the server must share one family.
- The introducer sees the public addresses of servers and players who use it, as any server they join does.
