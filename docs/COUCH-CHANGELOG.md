# Couch development history — 2026-12-03

The numbering below is internal to the couch fork, not upstream release numbering. Historical intermediate patch scripts are not necessary for a fresh build and are intentionally not distributed.

- **0.1–0.6:** experimental local wireless service, discovery/association, bidirectional multiplayer packets, Thumb switch-table discovery fix. Two-player racing confirmed by the maintainer.
- **0.7–0.8.1:** move from multiple windows to one native window, shared GPU, guest join recording, independent controller routing including Linux joydev.
- **0.9 SFX:** full-width split views; one soundtrack, private guest audio data and combined SFX. Maintainer confirmed the build worked.
- **1.0–1.0.1:** player count selector (2/3/4), quadrants, per-player saves, exit to solo, guest race-only SFX.
- **1.1–1.1.1:** shared track map, guest pause, guest join replay, title demo input guard.
- **1.2:** separate camera zoom for solo/multiplayer.
- **1.3.3:** bounded per-sender local mailboxes, distinct MAC addresses, adaptive guest join, experimental SELECT mic, mission 1-2 generator discovery fix. Build confirmed; gameplay fixes not individually confirmed.
- **1.4:** hold DS Y for rear-view camera, per-instance camera state. Build and rear view confirmed by maintainer.
- **1.4.1:** solo zoom minimum 40% (source patch).
- **1.5-dev:** visibility planes follow zoom and overscan, preserving near/far limits (source patch, not yet validated in game).

Publication cleanup: consolidated 23 Rust files from the actual v1.2 source archive plus verified successive patch application; converted the mission ROM-word verification to an equivalent SHA-256 comparison, added attribution and portable build/run helpers. This publication snapshot needs its own build and regression tests; it is not an already tested release.
