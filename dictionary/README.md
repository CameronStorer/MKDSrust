# Build dictionary

These CSVs contain research metadata used when translating a locally supplied ROM;
they contain no game code or extracted assets.

| File | Contents |
|---|---|
| `FUNCTION_BOUNDARIES.csv` | Function addresses and boundaries for translation |
| `functions.csv` | Function names, signatures, status and notes |
| `sdk_functions.csv`, `game_names.csv` | Refined function metadata applied by address |
| `structs.csv`, `fields.csv` | Structure layouts and field metadata |
| `field_uses.csv` | Evidence linking instructions to fields |
| `globals.csv` | Global address metadata |
| `direct_baseline.csv` | Functions generated as direct Rust in 2.2.1 (segment, entry): calls to any other function keep the check the dispatcher made there, so the game runs exactly as before |

Research methods, maintenance scripts and technical notes live in the
[documentation repository](https://github.com/CameronStorer/MKDSrust-Docs).

## Credits
Many function names, and later struct and signature facts, come from the
[tylzars/mkds](https://github.com/tylzars/mkds) matching decompilation (MIT, Tyler Zars and RonyxDumb). Only names, types and layouts are used; no code from it is included. Rows taken from it say
so in their notes.
