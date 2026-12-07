# Contributing to MKDSrust

Pull requests are welcome. Every one is read and checked by hand before it is merged.

## The rules

1. **Never share the ROM** or anything taken from it: no `.nds` files, ripped assets, generated game code, saves or
   screenshots of copyrighted art in commits, issues or pull requests. Everyone builds from their own dump.
2. **Gameplay must not change.** A change to the runtime, the generator or the build must leave a race identical:
   the acceptance route has to finish on the same frame, with the same telemetry, inputs, screenshots and audio. Say
   in the pull request how you checked it, or that you could not, and it will be checked before merging.
3. **New features start switched off** in F10 (vanilla by default), and do not add steps to setup: one program, the
   ROM asked for once.
4. **Licence.** MKDSrust is GPL-3.0 (see `LICENSE` and `LICENSES/`). By opening a pull request you agree that your
   contribution is published under it. Credit for outside work goes in the README.
5. **Mods** go in [`Mods/`](Mods/README.md) and follow its README.

## Before you open a pull request

- `cargo test --locked` in `build_tool` and `launcher`, and `cargo check --locked` in `native_game/native`, pass (CI runs these on Windows and
  Linux; on a first pull request CI starts once it has been approved).
- One topic per pull request, with a short description of what changes for players.
- Bigger ideas (a new platform, a change to the generator's output): open an issue first, so the work is not wasted.

See the [documentation](https://mkdsrust.com/docs/) and [`docs/ROADMAP.md`](docs/ROADMAP.md) for how it fits
together and what is planned.
