# Couch (split screen)

By **vbinot100** ([MKDSrust-Couch](https://github.com/vbinot100/MKDSrust-Couch)), upstreamed into MKDSrust.

2-4 players on one screen, each with their own controller, using the game's own local multiplayer: every player
runs their own copy of the game, and the copies talk over an emulated DS wireless link.

## Use
1. Switch **Couch** on (launcher: Settings > Built-in mods). It switches Widescreen on too.
2. Plug in a controller per player. The first controller is player 1, the next player 2, and so on.
3. In the game: **Multiplayer**, then create a group as player 1. The pause menu asks for the number of players.
4. The other players' games join by themselves. The very first time, join once by hand on each guest's view; the
   join is remembered (`System/couch/join-J2.csv` ...).
5. Pause menu: **Return to solo** ends the session.

Extra controls: START pauses everyone; SELECT (held) blows into the microphone (balloon battles).

## Notes
- Each guest has its own save (`System/couch/players/J2/saves/...`), started from a copy of player 2's.
- The wireless service follows the protocol layouts documented by DS-Kart-Recompiled (MIT, see
  `LICENSES/DS-Kart-Recompiled-MIT.txt`).
- Experimental: four-player sessions can stall in the lobby; report it with the game log.
