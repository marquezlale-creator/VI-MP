# VI:MP protocol, version 2

UDP. One datagram is one message. Each one starts with the magic `VM` (2 bytes) and a type byte.
Numbers are little-endian; floats are IEEE f32 and must be finite. A string is a length byte (at most 32)
and that many UTF-8 bytes; *data* is a length byte (at most 200) and that many bytes.

- Reference implementation: `proto/src/lib.rs`, with the client side in `proto/src/client.rs`.
- The game client's C++ copy: `client/wire.h`.
- Design: `docs/SYNC-V2.md`.

A v1 client (HELLO with version 1) is answered REFUSE "protocol 1, server speaks 2: update vimp.asi".

## Concepts

- **Entity**: anything the network knows. It has a network id (`net`, u16) and an owner (the player whose
  game drives it). A player's own entity has the player's id as its `net`. A client gets more entities
  (its car, later) with a CLAIM.
- **Shared clock**: the server's milliseconds since it started (u32 on the wire, wrapping). Each client
  estimates it from PING/PONG. Of the last 8 answers it keeps the one with the quickest round trip,
  and assumes the way there took half of it. Every pose and event carries the moment it happened on
  this clock. A receiver plays them all on one timeline, `delay_ms` (120) behind; the game client goes further
  behind for a sender whose poses come later than that (`adaptive_delay`, below).
- **Pose**: 37 bytes. Position x, y, z (f32, game metres); heading (f32, degrees); velocity x, y, z
  (f32, m/s); flags (u8); pitch and roll (f32, degrees: a vehicle on a slope, 0 for a ped). Flags bits 0-1 are the gait: 0 still, 1 walk, 2 run, 3 sprint. The other
  bits: 2 jumping, 3 falling or ragdoll, 4 ducking, 5 in a vehicle, 6 swimming, 7 climbing.
- **Reliable lane**: REL carries one *item* with a sequence number (from 1, one counter per direction
  and per client). The receiver hands items over once each and in order, and answers ACK. The sender
  sends again until an ACK covers the item: after twice the round trip the ACKs measure plus 30 ms, 60 to 200 ms (200
  before the first measure; it was always 200 ms before 0.2.7-beta.5).

## Messages

| Type | Name | Body | Direction, when |
|---|---|---|---|
| 1 | HELLO | u16 version (2), string name; then (each optional, in this order) u8 + install key, u8 + password field, u64 session number, u8 flags (1: I answer CHALLENGE) | client: every 1 s until WELCOME or REFUSE |
| 9 | REBIND | u64 the session's token (WELCOME) | client: after 2 s with nothing from the server, once a second (below) |
| 17 | CHALLENGE | 16 bytes of salt | server: this server has a password; answer with its proof (below) |
| 16 | CONNECTING | u64 the HELLO's session number (0: it had none), u16 + text (UTF-8, at most 512 bytes) | server: not let in yet (below); an older client ignores it |
| 2 | MOVE | u16 net, u32 seq, u32 t, pose | client: 20 Hz, for each entity it owns; the server drops a seq not newer than the last |
| 3 | BYE | (none) | client, on leaving |
| 4 | PING | u64 client time (ms) | client: every 1 s (from its own thread: also keeps it alive) |
| 5 | PONG | u64 the PING's time, u64 server ms | server, answer to PING |
| 10 | WELCOME | u16 player id, u16 tick rate, u64 server ms; u64 session number, when the HELLO had one | server, answer to HELLO (again if HELLO repeats) |
| 11 | REFUSE | string reason; then, optionally, u16 + the whole reason (UTF-8, at most 512 bytes) | server: wrong version, server full, banned, kicked |
| 12 | SNAPSHOT | u32 tick, u8 count, count × (u16 net, u32 t, pose) | server: 20 Hz, the entities in your range, at most 27 per datagram. An entity may come more than once: the poses that arrived since the last tick (at most 3), oldest first, then its newest. With `vimp_relay instant` (default) each MOVE also goes on at once to the players who see it, and the tick leaves out a pose that already went: a player is sent such a SNAPSHOT at most once in `vimp_relay_batch_ms` (10), the poses that came meanwhile together; reliable items go as soon as they are queued. In a crowd (a player who sees more than `vimp_crowd_near`, 20, entities) only the nearest 20 and any within 60 m go at full rate; the others go with the tick at most every 100 ms (at once when their pose flags change), newest pose only (idea from sixm) |
| 6 | INFO | u64 asker's time | anyone, no HELLO needed: the server list (`vimp servers`) and freeroam |
| 13 | INFO_REPLY | u64 the INFO's time, u16 version, string server name, u8 players, u8 max, u8 has spawn, then if 1: f32 x, y, z, heading | server, answer to INFO |
| 7 | VOICE | u16 seq, u8 flags (1: proximity), f32 range m, u8 n + n i32 channels, u8 m + m u16 players, data (one 20 ms Opus frame) | client, unreliable: see [VOICE.md](VOICE.md) |
| 8 | VOICE_STATE | i32 channel (0: none), u8 n + n i32 listened channels | client, on change and every second |
| 14 | VOICE_FROM | u16 speaker, u16 seq, f32 range, data | server, a VOICE passed on to one listener |
| 15 | VOICE_ACK | u16 seq, u16 heard by (players the frame went to), u8 flags (1: muted by a server script) | server, to the speaker, at most every 250 ms while frames arrive |
| 20 | REL | u32 seq, item | both ways |
| 21 | ACK | u32 upto, u32 mask | both ways: every item ≤ upto arrived; bit i of mask: item upto + 2 + i arrived |

## Items (inside REL)

| Kind | Name | Body | Meaning |
|---|---|---|---|
| 1 | ENTITY | u16 net, u16 owner, u8 kind, u16 local | server: this entity is in your range (kind 1 player, 2 vehicle, 3 ped). `local` echoes the owner's CLAIM, only to the owner |
| 2 | GONE | u16 net | server: it left, or is out of your range. Client: I drop this entity of mine |
| 3 | NODE | u16 net, u8 node, u16 version, data | a state node of the entity (below). The server keeps the newest version of each and gives them all to whoever starts to see the entity |
| 4 | EVENT | u16 net, u32 t, u8 event, data | something that happened at `t`: 1 jump, 2 enter vehicle, 3 leave vehicle, 4 shoot, 5 melee |
| 5 | CLAIM | u16 local, u8 kind | client: give me a network id for an entity of mine |
| 6 | BLOB | u8 kind, u8 more, data | a piece of a blob (below); `more` 1: further pieces follow |

Nodes:

| Node | Name | Data | Sent by |
|---|---|---|---|
| 1 | IDENTITY | the name (UTF-8) | the server, from HELLO (a client cannot change it) |
| 2 | APPEARANCE | u64 model key, u64 outfit (0: unknown) | the owner, when it changes |
| 3 | WEAPON | u64 weapon (0: unarmed), u8 flags (bit 0 aiming); while aiming also f32 x, y, z (where it aims) | the owner, when it changes; the weapon is the game's item hash (low 32 bits; `weapon_give` maps an info hash back to its item and sends empty hands as 0) |
| 4 | VEHICLE | u16 vehicle net (0: on foot), i8 seat (-1 driver) | the owner, when it changes |
| 5 | HEALTH | i16 health, u8 dead | the owner, when it changes (at most 4 times a second; a death or a respawn at once) |
| 6 | MOTION | u8 motion, u8 bits, u16 vehicle net, i8 seat | the owner, when it changes (at most 10 times a second) |
| 7 | CONTROLS | i8 steering (-127..127), u8 throttle, u8 brake, u8 handbrake (0..255) | a vehicle's owner while driving it, when they change (at most 10 times a second) and once a second besides; versioned per vehicle (`car_controls_send`; what a receiver does with them: `car_controls`) |
| 8 | VEHSTATE | u8 doors open, u8 doors broken, u8 tyres burst, u8 windows gone (bit = index), u8 body health x 250, u8 engine health x 250, u8 flags (see below), u32 preset (0: not known) | a vehicle's owner, when it changes (`veh_state`) |
| 9, 10, 11 | OUTFIT | u8 format (1 or 2), u8 parts (1 to 3), u8 items in all (at most 64), u8 0 or item byte size (12 for format 2), u32 fold; then items: format 1 — up to 24× (u32 hash, u32 variant); format 2 — up to 15× (hash, variant, u32 MetaPed category) per part | a player, about itself, when what it wears changes (`outfit_sync`); see below |

Event data: JUMP none; ENTER_VEHICLE u16 vehicle net, i8 seat; LEAVE_VEHICLE u16 vehicle net;
SHOOT f32 x, y, z (where the shot went: the copy fires a bullet of 0 damage there, `shot_sync`, and keeps its weapon up at it for a moment, `aim_sync`; damage goes as HIT and HURT, see PvP); MELEE u8 phase (1 fights or changes
target, 0 stops), u16 the target's net id (0: no one), u64 weapon, f32 x, y, z (where the fighter is).

MOTION (animation sync, client/anim.h) is one state, beside the pose flags (which stay as they were): 0 idle,
1 walk, 2 run, 3 sprint, 4 jump, 5 fall, 6 swim, 7 climb, 8 ragdoll, 9 cover (this build has no native for it:
never sent yet), 10 in a vehicle, 11 dead. Bits: 0 ducking, 1 getting into vehicle `net` (0: one without an id),
seat `seat`. A copy walks into that vehicle with the animation when it is near (`enter_anim`).
Nodes 6-7 and event 5 are new in 0.2.5: the server passes every node and event kind on as it is, and an older
client ignores the kinds it does not know, so 0.2.x servers and clients keep working with them.

VEHSTATE (client/vehsync.h) is a vehicle's look and state, from whoever drives it: the others' copies take it, and
the server keeps the newest one for whoever starts to see the vehicle, as any node. The preset is the game's hash of
a vehicle's variant, paint and fitted parts; a car handed over keeps the one it came with. Its versions count per
vehicle: the next one sent is the last one seen plus 1, so a new owner's is newer than the old one's. Longer data
is read as far as it is known. A 0.2.x client ignores the node and a 0.2.x server passes it on.
The owner reads the car it is in, and its own cars within 30 m, four times a second, and sends when something
changes (health only by 8 or more), and again every 15 s while the car is not whole. A copy applies only what
differs from what it last applied; a broken part that is whole again is the game's own repair; its doors are left
alone while someone gets in or out and for 3 s after.

A copy is given the weapon in WEAPON (`weapon_give`, client/weaponsync.h): into its inventory with 120 rounds, drawn once it is
there (or given up after 5 s), and put away for 0 or WEAPON_UNARMED; a weapon the receiver's game does not define is
logged and left alone. When the inventory refuses it or it does not show up, `weapon_give_internal` gives it once more
with the inner steps of the game's give-weapon function (the same item hash: joaat of its `WEAPONSPEC_*` name). Nothing changes on the wire: an older client still only calls SET_CURRENT_PED_WEAPON with it.

OUTFIT (client/outfit.h, client/outfitsync.h) is what a player wears: the item and variant pairs of the game's outfit
capture of its ped, read once a second and sent when they change. A node holds 200 bytes, so the list goes in up to
three nodes, each a part with the same header; the fold (FNV-1a of the count and the pairs) ties the parts of one list
together. A receiver takes a list once part 0 and every part it names carry the same fold and add up to the count; a
part of an older, longer list that is still stored (a shorter list sends fewer parts) has another fold and is set
apart. The server keeps each part as any node and gives them to whoever starts to see the player, so a later joiner
gets the list; nothing on the server changed for it, and a 0.2.x server passes and keeps the parts the same way. A
0.2.x client ignores the nodes. A copy is dressed in the list only if its model is its player's (a copy made as
`fallback_model` is not), one copy at a time: an outfit is made, given the copy's own body and filled with the items
that have a slot (`outfit_body`), their bodies added to the game's list of allowed bodies (`outfit_allow`), requested,
applied once
loaded (given up after 10 s, 3 attempts 2 s apart), kept 8 s and released; 1.5 s after the apply what the copy wears
is read back and the copy is dressed again while items are missing and each pass helps (at most 4 passes).

VEHSTATE flags: bit 0 burnout, bit 1 headlights on, bit 2 high beams, bit 3 siren (`veh_siren`), bits 4 and 5 left and
right indicators (reserved), bit 6 the sender could read the lights, bit 7 paint items follow (u32 PAINT1 item, u32 PAINT2 item).
Without bit 6 bits 1 and 2 say nothing and a copy's lights are left alone. A copy compares them with its own reading and sets what differs (`veh_lights`).

Vehicles: the player who drives a vehicle of its own game CLAIMs it, sends its APPEARANCE (model) and
its MOVE while it keeps it (near it), and GONE when it leaves it behind. A passenger of someone
else's vehicle only says so in its VEHICLE node.

Vehicles handed over (the idea comes from SixM's server-side vehicle owner and seats; no code was taken).
A client that sends blob HELLO_VEHICLES (10) after WELCOME, to a server that answers it with the same
blob, takes part; an older client or server ignores the blob and everything stays as above.
- The server decides whose game drives (simulates and reports) each vehicle: whoever sits at the wheel;
  when the driver gets out, the nearest player within 150 m; when the owner leaves, the nearest, else the
  server keeps it still (owner 0) for up to 5 minutes. An older client keeps its own vehicles and is
  handed none.
- Once a second, a vehicle with no driver goes to who is near it (ideas from GotTwoApples, sixm, SixM and
  gecko-vimp): its owner keeps it within 150 m; between 150 and 250 m, only a player at least 50 m nearer
  takes it; beyond 250 m the nearest within 150 m does, else the server keeps it. A vehicle the server keeps
  goes to the first player who comes within 150 m (before, it stayed still until it was removed). Players of
  another routing bucket, and one passed over for sending no pose of it, are not picked.
- Each hand-over raises the vehicle's epoch and is told with blob OWNER (11): u16 vehicle, u16 owner (0:
  the server), u16 epoch, u8 reason (1 new driver, 2 nearest after the driver got out, 3 owner left,
  4 the last owner sent no pose, 5 its owner went far (above); 0 the state as it is, when the vehicle comes into range). A client that
  takes part puts the epoch after the pose of its vehicle MOVEs (u16; an older server does not read it),
  and the server drops a MOVE with another epoch. A new owner that sends no pose of it within 2 s loses
  it to the next nearest, or to the server.
- Seats: SEAT_REQUEST (12, client): u16 vehicle, i8 seat, u8 1 take / 0 leave / 2 jack (take it from the
  player in it). SEAT (13, server): u16
  vehicle, i8 seat, u16 player (0: free), u8 result: 0 the seat's state (to everyone who takes part and
  sees the vehicle), or to the asker alone 1 taken (by player), 2 too far (over 12 m), 3 no such vehicle;
  4 jacked, to the player pulled out alone (player: who took it; their game gets them out).
  A jack is given when the server's `vimp_jacking` is on (default) and the asker is within 12 m; else it is
  refused as a take would be (an older server reads 2 as a take). For 6 s after, the VEHICLE node of the
  player pulled out naming that seat does not take it back.
  A seat asked for is held 10 s for the player's VEHICLE node to say they sit there; the VEHICLE node
  also fills and frees seats. Asking for the wheel of a vehicle with no driver hands it over.
- Joining again (a new session, a new id): the game's client asks for each of its vehicles back under its
  old entity (the wheel, when the server keeps it; it is the same car: same model, within 25 m) and claims
  one anew only if that entity does not come back within 4 s (an older server) or is refused. If someone
  else drives it by then, it is theirs: the car in our game becomes their copy and we get out of it.

Blobs (`proto/src/blob.rs`) carry what does not fit in one item: resource files and script events.
The lane is in order, so the receiver appends pieces until one has `more` 0. Strings inside a blob are a
u16 length and UTF-8. A blob over 4 MB is dropped. Kinds:

| Kind | Name | Body | Direction |
|---|---|---|---|
| 1 | HELLO_SCRIPTS | (none) | client: I run scripts. Until then the server sends this client no BLOB, so an older vimp.asi never gets an item it cannot read |
| 2 | EVENT | string name, msgpack arguments | both ways: TriggerServerEvent / TriggerClientEvent |
| 3 | FILE | string resource, string path, bytes | server: a client file of a started resource |
| 4 | START | string resource, then its client scripts in run order (strings) | server: every file of it was sent; start it. A START of a resource that already runs replaces it |
| 5 | STOP | resource name, the whole body (no length) | server: stop it and forget its files. A restart is STOP, the new FILEs, START |
| 8 | CHAT | client: the line (UTF-8). Server: u16 sender's player id (0: the server), string name, string line | both ways: text chat (below) |
| 9 | HELLO_CHAT | (none) | client: I show chat. Until then the server sends this client no CHAT |
| 10 | HELLO_VEHICLES | (none) | both ways: I take part in vehicles handed over (below) |
| 11 | OWNER | u16 vehicle, u16 owner, u16 epoch, u8 reason | server |
| 12 | SEAT_REQUEST | u16 vehicle, i8 seat, u8 take (0 leave, 1 take, 2 jack) | client |
| 13 | SEAT | u16 vehicle, i8 seat, u16 player, u8 result | server |
| 14 | HELLO_LATENT | (none) | both ways: I put latent events back together (below) |
| 15 | LATENT | u32 transfer number, u32 total, u32 offset, bytes | both ways: a piece of a latent event |
| 16 | HELLO_COMBAT | client: (none). Server: u8 PvP rule (0 off, 1 opt-in, 2 on, 3 teams) | both ways: I report hits and take hurts (PvP, below) |
| 17 | HIT | u16 player hit, u16 damage, u64 weapon | client: our shot or blow took that much health from their copy here |
| 18 | HURT | u16 player who did it, u16 damage, u64 weapon | server: take that much health off your own player |
| 19 | SYNC_REPORT | u8 version (1), u32 own SHOOT events sent, u16 count, then per other player: u16 id, u16 its shots arrived, u16 shown, u16 not shown, u32 the weapon its copy holds, u8 flags (1 copy exists, 2 hand compared, 4 weapon could not be given, 8 its player aims, 16 copy has an aim order, 32 copy was not aiming with an order), u8 aim orders refused | client, every 5 s: counts since its last report. The server compares them with what it relayed and with each player's WEAPON node and writes what does not match to its console as `sync:` lines (a shot lost on the way, a shot that arrived and was not shown, a copy holding another weapon than its player, a copy not aiming while its player does), and a count per shooter once a minute. An older server ignores it; a client that sends none is listed as such |
| 20 | HELLO_DROPS | (none) | both ways: I take part in weapons on the ground (below); the server then sends a DROPPED for each |
| 21 | DROP | u64 weapon, u16 ammo (0: the game's default), f32 x, y, z | client: we dropped this weapon here |
| 22 | DROPPED | u32 drop id, u16 player who dropped it, then a DROP's body | server: a weapon lies here |
| 23 | PICKUP | u32 drop id | client: give us this one |
| 24 | PICKED | u32 drop id, u16 player who got it (0: gone, nobody) | server: it is no longer on the ground |
| 25 | HELLO_LOGS | (none) | both ways: client, I can send my log (`log_upload=1`); server, keep sending it (`vimp_client_logs on`) |
| 26 | LOG | the next whole lines of the client's log, UTF-8, at most 1024 bytes | client: appended to its file on the server (below) |

Chat: the server cleans each line (control characters and new lines become spaces, runs of spaces fold, at most
150 characters), lets a player send at most 5 lines in 5 s (past that it answers that player alone with a server
line), and hands every line to every player that sent HELLO_CHAT, the sender included: that copy is how the
sender sees its line went through. Its own lines (from 0, no name) say who joined, left or lost connection, and
say <text> typed into the server's console sends one.

Latent events (`TriggerLatentClientEvent`, `TriggerLatentServerEvent`; `proto/src/latent.rs`,
`client/latent.h`): a client sends HELLO_LATENT after WELCOME (before HELLO_SCRIPTS) and the server answers
with the same. Between peers that said so, the EVENT body goes in LATENT pieces of at most 1000 bytes, at the
bytes a second the script gave (25 000 when it gave none); the receiver appends them and treats the whole as
an EVENT. No piece is queued while 128 reliable items wait to be acked, so later events and chat are not held
back. A sender works on 8 transfers at once (8 MB between them) and keeps at most 32 MB waiting per peer; one
event is at most 4 MB. A piece that does not follow the one before drops its transfer. A peer that never said
HELLO_LATENT (0.2.x) gets the event as an ordinary EVENT at once, as it did before.

## PvP

Damage between players is decided by the shooter (ReVIved-MP's model; `server/src/combat.rs`, `server/src/pvp.rs`,
`client/combat.h`, `client/combatsync.h`). A client sends HELLO_COMBAT after WELCOME; the server answers with its
rule, and from then on takes this client's HITs and sends it HURTs. An older client or server ignores the three
blobs: shots stay shown, nothing is hurt. Health and damage are in the game's own points (a player has about 200).

- The shooter's game sees its bullet or blow take health from another player's copy, puts the copy's health back
  (a copy only dies when its player does) and sends HIT: who, how much, the weapon (as NODE_WEAPON has it). Which
  drops are its own is the shooter's `damage_by_me` (default 1: a drop of 2 or more that the game's damage record puts
  on its ped or car, or that one of its shots passed by; elaaabozak's VI-MP filter; since 0.2.7, with `melee_blame=1`,
  also one on a copy within reach while its ped fights in melee). A blow with bare fists goes with the unarmed hash
  0xA2719263 (not 0), so the victim's game takes it as a blow (`melee_react`: a cry and a small push).
- The server drops a HIT on oneself, on a player that did not say HELLO_COMBAT, with damage 0, between players
  more than 1000 m apart, or past 20 a second (burst 30); damage over 250 is cut to 250. Then the PvP rule: with
  `vimp_pvp off` no hit goes; a passive player can't hurt or be hurt; on a `teams` server teammates can't. With
  resources running, the scripts' `weaponDamageEvent` (source the attacker; arguments the sender and a table with
  `hitGlobalId`, `hitGlobalIds`, `weaponType`, `weaponDamage`, `damageType` 3 and `willKill` false) can cancel
  it with CancelEvent. What is left goes to the victim alone as HURT, and its game takes the health off its player.
- When a player's HEALTH node says they died, the server says so in the chat to everyone (`vimp_death_messages`, on by default): "A killed B" for the last player whose hit reached them within 10 s, "A ran over B" when that hit came with no weapon (a car), else "B died".
- The victim's HEALTH node then tells everyone; a copy whose player is dead is killed and stays down until its
  player is alive again, and is then made again where they are (`death_sync`). A copy that died here of something
  else while its player lives is made again too.
- SHOOT events of a player's own ped are relayed only within 20 a second (burst 30), with a finite target no
  farther than 1500 m from the shooter.

The rule is the convar `vimp_pvp` in server.cfg: `on` (the default: everyone can hurt everyone), `opt-in` (players
start passive), `teams` (as on, and `/team N`, 1 to 8, 0 for none, protects teammates) or `off`. Chat commands
(answered by the server, not relayed): `/passive` (refused for 2 minutes after hurting a player), `/pvp` (back to
PvP after 30 s, passive until then), `/pvp status`, `/team N`. A player's state is kept by its license (its name
when it has none), so leaving and coming back does not clear the 2 minutes.

## Weapons on the ground

Weapons dropped by players (`server/src/drops.rs`, `client/drops.h`). A client sends HELLO_DROPS after WELCOME;
a server with `vimp_weapon_drops on` (the default) answers the same and sends a DROPPED for each weapon on the
ground, so a player who joins late sees them. An older client or server ignores the five blobs.

- A client sends DROP when its player dies with a weapon (`weapon_drop_on_death`) or lets one go
  (`weapon_drop_key`). The server keeps it (a finite place within 10 m of the player's last pose; 2 a second,
  burst 4; at most 8 per player, the oldest goes; at most 128 in all) and tells everyone who said HELLO_DROPS:
  DROPPED, and PICKED with 0 for one that made room.
- PICKUP: the server gives the weapon to the first who asks within 4 m of it by their last pose (4 a
  second, burst 8), and sends PICKED with their id to everyone; the taker's game adds it. Asking for one that is
  gone gets a PICKED with 0. A weapon nobody takes goes after 5 minutes (PICKED with 0); a player's drops stay
  when they leave.
- The server writes `drops:` lines (each drop and pick-up, and a count once a minute while any lie).

## Client logs

A server's owner can keep its players' logs to find what went wrong in their games (`client/logup.h`,
`Core::take_client_logs` and `ClientLogs` in `server/src/main.rs`). Off by default.

- After WELCOME a client with `log_upload=1` (the default) sends HELLO_LOGS. A server with `vimp_client_logs on`
  answers the same, says in the chat to that player alone that it keeps their log, and writes a `client log:` line.
  The client then sends its log (`vimp.log`, or the file `log=` names) from its first line, and each line written
  after, as LOG pieces of whole lines (a line over 1024 bytes is cut), about 16 KB a second and only while little
  waits on its reliable channel. A server that keeps none never answers, and nothing is sent.
- The server appends them to `<vimp_client_logs_dir>/<UTC date>/<UTC time>-<name>-id<id>.log` (default
  `client-logs` beside `server.cfg`), one file per visit, which starts with a `#` line: the player's name, id,
  `license:` identifier, and the server's name and version. In a name only letters, digits, `-` and `_` stay.
- Limits: 32 KB a second from one player (past that it is dropped, and the file says how much),
  `vimp_client_log_max_mb` a file (50) and `vimp_client_logs_total_mb` for the folder (2000; past that nothing is
  written and the console says so once). Control characters but tab and new line become `?`.
- The client's log holds no password or key. Old files are not removed by the server.

## Limits on a client's events

As FiveM's server (`server/src/ratelimit.rs`): each EVENT takes one token of `netEvent` (50 a second, burst 200);
past it the event is ignored and takes one of `netEventFlood` (75, 300), past which the client is put out with
"Reliable network event overflow.". Then its name and arguments take that many bytes of `netEventSize`
(128 KB a second, burst 384 KB): past it, "Reliable network event size overflow: <name>". A latent event counts
only once it is whole, against `netEvent` and `netEventFlood` ("Unreliable network event overflow.", FiveM's
words). Convars `rateLimiter_<name>_rate` and `_burst` set them.

## Waiting to be let in

A server with resources asks them about every new player (`playerConnecting`, `server/src/deferral.rs`) before it
answers WELCOME. Meanwhile the player is *connecting*: no entity, no slot, a temporary id from 65000. While the
resources defer, the server sends CONNECTING (a line `resource: message` for each one still at work), at once and
again for each repeated HELLO. It ends with WELCOME or with REFUSE and the reason. A connecting player is given
up after 20 s without a HELLO, and refused ("connection timed out") after `vimp_deferral_timeout` seconds (120).
At most 32 connect at once, 4 from one address; past that a HELLO is not answered yet. "server full" is said
only once the resources have let the player in, so that they can keep a queue.

## Putting players out

A player kicked or banned (`kick`, `ban`, DropPlayer, TempBanPlayer) is sent REFUSE and dropped; for 30 s its
PINGs, and a HELLO of the same session, are answered with that REFUSE again, in case the first was lost. A banned
client's HELLO is answered with REFUSE. A client refused sends no more HELLOs. The short reason fits what an
older client reads (32 bytes); the whole one follows it. A chat line that starts with `/kick`, `/ban`, `/unban`,
`/banlist` or the name of a command a server script registered (`RegisterCommand`) is a command, not chat: it is
not shown to anyone, and needs ACE `command.<name>` unless the command is not restricted.

## Rules

- Range: an entity enters your view within 300 m and leaves beyond 350 m (`--range`). A player with
  no pose yet sees every entity that has one. Entering sends ENTITY and then every node; leaving
  sends GONE.
- A player who sends nothing for 20 s is dropped, with all its entities. A client that hears nothing
  from the server for 8 s joins again. A client that gets no pose of an entity for 5 s removes it.
- Session number: a random u64 per start of the client (it starts over when it joins again: its reliable lanes
  begin at 1 again), after the password in HELLO; the key and the password fields then always go, empty when
  there is none (the server takes an empty password as none). The server repeats it in WELCOME. A HELLO from
  a player's address with the same number (a lost WELCOME, a repeated or late HELLO) gets the WELCOME again; with
  another number the old session goes ("reconnecting") and a new one begins. The server remembers the last 4 numbers an
  address replaced: a HELLO with one of them (a late copy from an earlier start) is ignored, with no WELCOME and
  no drop. A client takes no WELCOME that
  repeats another number (one for an earlier start, late). An older client sends none and is answered as
  before; an older server reads the key and the password where they always were and nothing after them (a
  client with no password then hears "wrong password" from an older locked server, not "needs a password").
  A HELLO with the same install key and name from another address drops the old session too.
- Playback (the game client, `client/jitter.h`): it stamps and draws with a millisecond clock from the performance
  counter (GetTickCount64 moves in 15.6 ms steps), and with the shared clock's offset reached a little at a time
  (0.05 ms a ms; past 250 ms off at once), so a new PING/PONG estimate does not make every remote jump. Each sender's
  newest poses are measured as they come (the shared clock then minus their time); a remote is drawn behind by the
  90th percentile of the last 60 of them plus one pose interval (50 ms) and 10 ms, never under `delay_ms` nor over
  `delay_max_ms` (400), moving toward it at 0.15 ms a ms up and 0.03 down. A vehicle goes with its owner's.
- A remote with no pose for 5 s (the network stopped, then came back before the client joined again) loses its copy
  but not its record: the server still counts it in range and sends no ENTITY again, so its next pose makes it again.
  It is forgotten after 60 s without news, or at its GONE.
- The server never simulates anything. It keeps the latest pose and the newest nodes of each entity,
  and forwards events.

## Tests

- `cargo test`: round trips; the reliable lane over a simulated network (10 % and 30 % loss, delay,
  jitter, duplicates); the server with simulated clients. The server tests cover the late joiner, the
  newest node, events in order and on time, range, claimed vehicles, and a real recording replayed
  and measured.
- `wire_test.exe`: the C++ side (`client/wire.h`) against a running server, with datagrams dropped
  both ways.

## The challenge: a proven address, and the password without sending it

(Ideas from ReVIved-MP, a password challenge, and gecko-vimp, a stateless connection cookie; written for VI:MP.)
A newer client sends HELLO with an empty password field and flag 1. The server answers CHALLENGE: 16 bytes of salt
and a flags byte (1: this server has a password). The salt is SHA-256 of a secret random per start, the client's
address and the 30 s window, so the server keeps nothing for an address until it answers: forged addresses fill no
table, and the 20-byte CHALLENGE is never bigger than the HELLO. The client sends HELLO again with the password field
0xFF and then SHA-256("vimp-password-v1" | salt | password), 33 bytes (0xFF never starts text), the password being
the server's when flag 1 is set and empty otherwise. The server makes the salt again for this and the last window
and compares. So:
- a client gets a place only once it showed it receives what is sent to its address (a forged address gets one
  CHALLENGE and nothing else);
- a player who proved its address cannot be put out by a forged HELLO that starts a new session from it: that HELLO
  needs a valid proof too;
- the password never crosses the network, and a proof seen on it is no good from another address or after 60 s;
  wrong proofs count as wrong passwords (`server/src/guard.rs`).

Compatibility:
- an older client (no flag) is let in as before, its password in clear, unless `vimp_require_challenge` is on, or
  `vimp_password_plain` is off on a password server ("update vimp.asi");
- an older server never challenges; it lets the client in, or answers "this server needs a password", and the newer
  client then sends the password in clear, once;
- a client with no password challenged with flag 1 stops with "this server needs a password".

## Keeping a session when the address changes

(The idea comes from GotTwoApples; written for VI:MP.) A router may give a player another port in the middle of a
game; the server did not know the new address, dropped the player 20 s later, and its scripts saw a drop and a new
join. Now WELCOME carries, after the session number, a secret u64 token. A client that hears nothing from the server
for 2 s (a PONG does not count: the server answers anyone's PING) sends REBIND with it once a second. The server
moves the session to the REBIND's address, keeping everything (id, lanes, entities, scripts' state), but only once
the old address has been silent for 3 s, so a duplicated or replayed REBIND cannot take a live session; a ban on the
new address still applies.

## Resource files kept between visits

(The idea comes from gecko-vimp; written for VI:MP.) Every join sent every resource file again. Now a game keeps
each file it gets under the hex of its SHA-256 (`vimp-cache` beside vimp.ini, 512 MB at most, the oldest go first),
and before HELLO_SCRIPTS sends blob HELLO_CACHE (27): u16 count and the first 8 bytes of each kept file's hash. For a
file whose hash is on that list the server sends FILE_CACHED (28): str resource, str path and the whole SHA-256,
instead of the file. The game takes its kept file only if its bytes hash to that; else it sends FILE_WANT (29): str
resource, str path, gets the file itself, and holds that resource's START until every file it asked for came. A
second visit to a server with 168 KB of client files cost 1.7 KB in the tests. An older client sends no HELLO_CACHE
and gets every file as before; an older server ignores it.

## What the server list sees

INFO_REPLY ends, after the locked byte, with what newer servers add (an older client stops before): u8 + description
(at most 128 bytes, `sets sv_projectDesc`), u8 count + up to 5 tags (`sets tags "roleplay, economy"`), the game type
(`sets gametype`), u32 seconds the server has run, and u8 its PvP rule (0 off, 1 opt-in, 2 on, 3 teams; 255 an older
server). `vimp servers` shows the tags and a password mark, `--json` everything, and `vimp servers --best` names the
saved server to join now: of this version, open, not full, the lowest ping and of those within 30 ms of it the
fullest (ideas from ReVIved-MP's status query and quick join).

## The player's key (`vimpkey:`)

(The idea comes from sixm and Sawgrass; written for VI:MP.) A game makes an Ed25519 key once (32 random bytes in
`%LOCALAPPDATA%\VIMP\identity.key`, beside `license.key`) and never sends it. Its HELLO answering a CHALLENGE carries,
after the flags: u8 1, the 32-byte public key and the 64-byte signature of "vimp-identity-v1" | salt. The server checks
it against the salt it made for that address and window, and the player gets the identifier
`vimpkey:<40 hex digits of SHA-256("vimp-key:" | public key)>`, in `GetPlayerIdentifiers`, ACE
(`identifier.vimpkey:...`) and bans. `license:` is unchanged, so servers keep the data they have under it; but it
comes from a key the game sends in clear, which any server it visits could replay elsewhere, while `vimpkey:` cannot
be claimed by anyone who only saw a HELLO. Give admin rights to `identifier.vimpkey:...` rather than
`identifier.license:...`. What it does not stop: a server the player is connected to relaying another server's
challenge to them in real time (that would need a key infrastructure). Ed25519 in the game is Orson Peters'
(third_party/ed25519, zlib), on the server ed25519-dalek; both are checked against RFC 8032 and against each other.


## Meeting through an introducer (`VR` datagrams)

Outside the game protocol: datagrams starting `VR` (not `VM`) go between a server or a player and an introducer,
and one kind (PUNCH) from the server to a player, who ignores it. `proto/src/rendezvous.rs` has the layouts:
REGISTER (server: key, time, Ed25519 signature of `vimp-rdv-v1` and the time), REGISTERED (room, the address seen),
LOOKUP (player: room), INTRO (found, address), PUNCH, and for the relay RELAY_REQ (room), RELAY_OFFER (found,
address) and RELAY_DATA (tag, a game datagram). Addresses are a family byte (4 or 6), the address and the
port, little-endian. Use: docs/INTRODUCER.md.
