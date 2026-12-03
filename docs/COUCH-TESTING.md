# Validation before a release

Do not label the preview stable until these checks pass. Use a fresh clone and a personally dumped USA rev0 cartridge. Keep game output outside the checkout.

- [ ] Source comparison against the upstream v0.8.0 tag passes.
- [ ] Full clean build with the modified generator and widescreen mod.
- [ ] Fresh solo save and existing-save backup/restore.
- [ ] Title demo plays without automatic touches.
- [ ] 2-player race, 3-player race, 4-player race; repeated join/leave/rejoin; no Waiting stalls or persistent queue drops.
- [ ] First manual join learning; later automatic join; timeout recovery.
- [ ] All controllers independent; reorder in Steam Input; START from each; R3 return to solo.
- [ ] One music stream; guest SFX in races only; no double menu sounds.
- [ ] Shared map in all layouts; correct full-course view and player markers.
- [ ] Solo and multiplayer zoom at min/max; rear view on each player; return to original camera; no HUD changes.
- [ ] Rival visibility at wide aspect ratios and low zoom; observe FPS at four players.
- [ ] Mission 1-2 and other missions; balloon battle with SELECT; time trials.
- [ ] Linux/Steam Deck tested; no claim of Windows support until verified.
- [ ] Audit third-party provenance, retain upstream and MIT notices; no Nintendo payloads or private files in Git diff/history.

Report device, game mode, ROM region/revision (hash only), controller count, version, settings, reproduction steps and a short redacted log. Never attach a ROM, save or extracted game data. No full end-to-end test of the publication snapshot has been run by the package preparer.
