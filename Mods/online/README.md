# Online play (Nintendo WFC)

Mario Kart DS's own **Nintendo WFC** menu (USA and European versions), online again through [WiiLink WFC](https://wfc.wiilink.ca), an open-source
community replacement for Nintendo's servers. You race whoever is online on it: consoles, emulators and MKDSrust.

1. Switch **Online play** on (in the game, **F10 > Mods**, or the launcher's Settings > Built-in mods) and restart the
   game.
2. Main menu > **Nintendo WFC** > **Nintendo WFC Match**, and answer the game's first-time questions. The game creates
   your WFC profile and friend code on the server.
3. Windows asks once whether MKDSrust may use the network: allow it.

How it works: the game's code is unchanged. MKDSrust plays the part of a home Wi-Fi access point and router, and gives
the game the server's DNS address (WiiLink WFC: 5.161.56.11), exactly as a DS owner types it into the console's
settings. To use another WFC replacement server, type its DNS address under **F10 > Mods > Online server** (or
`WfcDns = <address>` in settings.txt; the environment variable `MKDS_WFC_DNS` overrides it for one run).

Your profile (the console's address and WFC settings, with the user ID the server gave it) is kept in `wfc.bin` next
to your saves: keep it to keep your friend code. Play by the server's rules. Off while Couch is on.

**Two games on one PC** can play each other: start the second with `MKDS_WFC_IP` set to another address of this PC
(for example a virtual adapter's), so the two consoles have different addresses.

**Server patches.** WiiLink WFC sends real DS consoles a patch as code, through a deliberately oversized matchmaking
message (an exploit of the game's buffer). A recompiled game cannot run code sent to it, so MKDSrust does not pass such
malformed messages to the game (it would stop); the game plays as an unpatched cartridge. This also protects the game
from oversized messages sent by anyone else.

The access-point and router design follows DS-Kart-Recompiled (alontube, MIT).
