# Couch: split screen for 2-4 players

By **vbinot100** ([MKDSrust-Couch](https://github.com/vbinot100/MKDSrust-Couch)), built into MKDSrust as the
**Couch** mod (and the **Camera** mod for zoom and the rear view). Experimental. See [credits](COUCH-CREDITS.md),
[history](COUCH-CHANGELOG.md) and the [validation checklist](COUCH-TESTING.md).

## How it works

Every player runs their own copy of the game in one window. The copies talk to each other over an emulated DS
wireless link, exactly as DS consoles would, so the game's own local multiplayer (races, battles) works unchanged.
One soundtrack plays, with every player's sound effects; the course map is shared.

## Play

1. Switch **Couch** on: in the game, **F10 > Mods > Couch**, then restart the game (or the launcher's Settings >
   Built-in mods, or `Mods = couch, widescreen` in `System/settings.txt`). It switches Widescreen on too, and needs
   the GPU renderer.
2. Connect one controller per player. The first controller is player 1, the second player 2, and so on.
   On a Steam Deck, order the controllers in Steam Input and put the Deck's own controls last.
3. As player 1: **Multiplayer > Create Group**. The pause menu asks how many players (2, 3 or 4).
4. The other players' games join by themselves. If a join fails, that player gets their controller back after a
   minute to join by hand once; that join is remembered (`System/couch/join-J2.csv` and so on).
5. **Return to solo** in the pause menu ends the session.

New players' saves start as a copy of player 1's save (same unlocks), in `System/couch/players/J2/saves/...`.

## Controls added by Couch

| Button | What it does |
| --- | --- |
| START | Pauses every player |
| SELECT (held) | Blows into the microphone (balloon battles) |
| R3 | Opens the pause menu (Return to solo, camera zoom with the Camera mod) |
| Y (held, Camera mod) | Rear view in a race |

## Troubleshooting

If a four-player lobby stalls, keep the game log (`Game/logs/game.log`) showing `JOIN`, `START_MP`, `MP_DROP` or
`[couch-net]` lines and report it. For comparison you can turn parts off before starting the game:
`MKDS_COUCH_SHARED_MAP=0` (no shared map), `MKDS_COUCH_REAR_VIEW=0`, `MKDS_COUCH_VISIBILITY=0`. Never share your
ROM, saves or extracted game files.
