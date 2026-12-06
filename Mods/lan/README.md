# Local network play

Mario Kart DS's own local multiplayer between PCs on the same network (wired or Wi-Fi, also Steam Decks), as
nearby DS consoles would play.

1. Every player switches **Local network play** on (in the game, **F10 > Mods**, or the launcher's Settings > Built-in
   mods) and restarts the game. Every player needs a game built from the same cartridge by the same MKDSrust version.
2. One player: **Multiplayer > Create Group**.
3. The others: **Multiplayer > Join Group**; the list shows every group on the network.
4. Windows asks once whether MKDSrust may use the network: allow it on private networks.

Off while Couch is on: Couch keeps all its players on one PC. Groups are found by a broadcast on UDP port 28471;
networks that block broadcasts between devices (some public or guest Wi-Fi) hide the groups.

The emulated DS wireless is Couch's, by vbinot100 ([MKDSrust-Couch](https://github.com/vbinot100/MKDSrust-Couch)),
which follows the protocol documented by DS-Kart-Recompiled (alontube, MIT).
