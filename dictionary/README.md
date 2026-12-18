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
| `globals.csv` | Global variables of the static image (address, name, type: `ptr<Struct>` for a pointer to a struct, `Struct` or `Struct[8]` for one stored there). Over 800 come from the decompilation's declarations (December 2026) |
| `overlay_globals.csv` | Global variables of the overlays, by segment, since the overlays share addresses: a function sees its own overlay's (overlay 3 also overlay 0's, which runs beside it). From the decompilation's declarations |
| `source_files.csv` | The original source files (segment, start, end, path): which address range each of the game's 1,600 files held, from the decompilation's USA layout. Used to lay out the readable Rust like the original source |
| `declared_types.csv` | Struct-pointer parameters (r0-r3) and results as the decompilation's prototypes declare them (segment, address, register, struct, its name there). The generator types a register with it where the code shows nothing else, or a struct the declared one extends |
| `online_functions.csv` | The online area's functions (segment, address, the name that put them there): online code stays outside the readable-source work, so the generator never makes these direct. A fixed list, so renaming a function does not move it |
| `direct_baseline.csv` | Functions generated as direct Rust in 2.2.1 (segment, entry): calls to any other function keep the check the dispatcher made there, so the game runs exactly as before |

Research methods, maintenance scripts and technical notes live in the
[documentation repository](https://github.com/CameronStorer/MKDSrust-Docs).

## Credits
Many function names, and later struct and signature facts, come from the
[tylzars/mkds](https://github.com/tylzars/mkds) matching decompilation (MIT, Tyler Zars and RonyxDumb). Only names, types, layouts and source-file boundaries are used; no code from it is included. Over 1,400 names that were still placeholders (an address, `getter`, `thunk`, `maybe`) were replaced by its names in December 2026. Later in December 2026 its names replaced our
remaining guessed names too (9,910 functions, and 170 we had not named), except the 12 we had confirmed and the 74
that our own code refers to by name; game names are written in snake case (`UpdateKeyInput` as `update_key_input`),
library names as they are (`OS_GetTick`). Rows taken from it say so in their notes. In December 2026 its struct layouts were imported too: 76 of its structs are aliases of ours (their fields fill offsets we had no name for), 837 more came in under their own names (139 as subtypes of the struct they embed, such as `Balloon` of `MapObj`), marked `tylzars/mkds layout`, along with `declared_types.csv`.
