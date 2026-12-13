# Shared people and traffic (`vimp_population`)

By default VI:MP is a world with players only (FIVEM-COMPAT decision 3): each game's own people and traffic are
taken away, so nothing differs between players' games. `vimp_population` turns on a shared population instead:

```cfg
set vimp_population 8      # up to 8 people and 4 cars per area; 0 (default): players only; 32 at most
```

## How it works

- **Hosts.** Every second the server names one player in each area the population host: a player is a host
  unless another host is within 150 m in the same routing bucket; a host keeps hosting while no earlier host is
  that near. Each player is told its role (`KIND_POPULATION`: host or guest, the limits, the radius 120 m).
- **The host's game** keeps the game's own people and traffic and shares the nearest within 120 m: people as
  entities (`ENTITY_PED`), cars as `ENTITY_TRAFFIC` claims, which become ordinary vehicles to the others. Each one's
  pose goes out ten times a second; a person at the wheel of a shared car says so (its copy sits there). It lets go
  of what goes past 144 m, dies or leaves the game, and a person in a car it does not share is not shared.
- **Guests** keep their world empty and see the host's people and cars as copies, as they see players.
- **The server** takes claims of people and traffic from hosts only, within the limits; removes a host's people and
  cars when it leaves, stops hosting or leaves them 240 m behind; never hands them to another player.

Code: `server/src/lib.rs` (`population_hosts`, `population_step`), `client/popshare.h` (what a host shares, tested by
`popshare_test.cpp`) and `popsharing` in `client/vimp.cpp` (the pools, as `clearworld` reads them).

## Limits (to try in the game)

- The host's game finds people and cars by walking the game's entity pools and making references the way
  `clearworld` does (checked both ways); in a game build other than 1.0.2.1 nothing is shared.
- Copies of people move by the host's poses (position, heading, gait); what they do (talking, fleeing, scenarios)
  is not sent. A host's people are not hit by a guest's shots on the host's game.
- At the edge of two areas, a guest may see people from both hosts.
- Ideas from ReVIved-MP, sixm, gecko-vimp and GotTwoApples, which share NPCs from one player's game.
