# Math readable-source pilot

The initial pilot covered 13 of the 121 `code_sys_math` entries. The current
pilot has 34 trial entries selectable with `MKDS_NATIVES=math` or
`MKDS_NATIVES=all`. The race evidence below covers the initial 13 entries.

The next 11 leaves cover three vector arithmetic operations, rounded vector
length and cross product, halfword dot and cross products, and four matrix
shape or transpose operations. The value functions use fixed-point arithmetic
and matrices represented as arrays of rows. The adapters retain streaming
reads and writes where a partial overlap can affect the following component or
matrix row. The halfword dot product retains both the wrapping x/y accumulator
and its sticky overflow flag.

The ROM differential passed 4,096 cases per leaf (45,056 cases). This
includes partially overlapping storage, unaligned and wrapping addresses, and
a case that sets the halfword dot product's overflow flag.

Ten further leaves cover the 2D and axis rotation constructors, scale matrix
construction, row scaling, and a row-vector transform with translation. The
transform truncates each linear component before adding translation. Its
adapter preserves the intermediate stores and reloads, including when the
destination aliases part of the matrix. Tests cover CPU flags and rotated
unaligned loads through the ABI. The ROM differential passed 4,096 cases per
matrix leaf (40,960 cases), including exact straight-line instruction costs.
All six math unit tests passed, including the new rotation, scaling, and
translation test. The added leaves still need whole-race shadow and timing
evidence.

## Pattern and semantics

`Fx32`, `VecFx32`, and the four matrix shapes are ordinary values. The public
arithmetic functions take values and return values: no CPU, flags, Bus, guest
pointers, floats, ROM tables, or assets. ABI adapters below them preserve the
legacy scratch registers, flags, stack stores, and math-unit transactions.

The two dot products deliberately differ: one truncates; the SDK-shaped one adds
2048 before shifting 12 bits. Signed 64-bit accumulators wrap before narrowing.
Cross products truncate. Distance wraps component subtraction and the squared
sum, shifts that sum left two, takes an integer floor square root, then performs
the original signed rounding shift. Consequently extreme, non-coordinate inputs
can produce a negative distance: preserving behavior is intentional.

The mode-0 divider handles zero and MIN/-1 without Rust panics, including the
hardware's quotient high-word anomaly. Hardware behavior was checked against
[GBATEK](https://problemkaputt.de/gbatek.htm#dsarithmeticunits). The sqrt uses only
integer arithmetic, including at `u64::MAX`. Adapters retain device writes in the
original width/order and busy/result reads; their numerical answer comes from
the value core. No Nintendo SDK source was consulted or copied.

## Evidence

- Unchanged native baseline: first at frame **11260**, zero interpreted instructions.
- ROM differential: **4096 cases per pilot entry (53,248 total)**, comparing all
  r0-r14, CPSR, live RAM, ordered hardware reads/writes, and final math-unit state.
  Includes edge scalar inputs, unaligned/overlapping vector storage, wrapping
  addresses, saved-stack inputs, and finite busy polling. Output must not corrupt
  the callee's saved-register frame (normal ABI precondition).
- Additional tests: 4096 full-range integer-sqrt inequalities (using u128),
  49 full-divider hardware edge pairs, fixed-point tie and wrapping cases.
- Required `cargo test --release --locked --features gen`: **227 passed, 0 failed,
  3 ignored**, without optional ROM sweeps. The ROM SDK test was run separately
  with `MKDS_ROM`; all 24 registered natives passed 4096 cases each.
- An additional whole-suite run with `MKDS_ROM` passed the 300-function T1 ROM
  sweep, but its existing no-spill ROM sweep did not terminate after several
  minutes on random inputs. Only this lane's generated child was stopped. That
  optional sweep is incomplete; no unrelated generator/test code was changed.
- Exact default races, fibers and flat: **IDENTICAL** to `race_main` for telemetry,
  inputs and every screenshot. Both: first at frame **11462**, **1,707,950,080**
  instructions and **581,521** IRQs. The fiber-only overlay-instruction counter
  remains its documented zero; the flat log also matches the reference's counter.
- Shadow: `MKDS_FLAT=1 MKDS_SHADOW=1`, **0 mismatches**. Default fiber execution
  bypasses the current shadow hook and produced an empty tally; that run is not
  counted as evidence. No runtime/shadow plumbing was changed in this lane.
- Native-timing race, math pilot on the dispatcher (bundle generated and run with `MKDS_NATIVES=math`):
  first at frame **11262**, place 1, 335,249,408 instructions, 567,054 IRQs; the unchanged native baseline
  is frame **11260**, place 1, 335,036,416 instructions, 567,039 IRQs. So place is kept, but the finish is
  2 frames later and telemetry is NOT identical (first difference at frame 2572, a position delta). Native
  timing charges per-entry costs instead of per-instruction time, so any native that is switched on moves
  timing slightly; this is not a correctness failure of the maths (shadow shows 0 mismatches), but the
  "keep finish frame exactly" goal is not met and the entries stay on trial. The earlier all-trials
  runs (`MKDS_NATIVES=all`) finished at 11481/11575 for the same reason (existing trial natives).
- Exact-timing race (default natives): telemetry, inputs and all screenshots identical in both modes.
  The fiber run's only difference from `race_main` is the overlay-instruction counter (0 vs 77,107) in the
  stats line, which the lane before this one recorded as the documented fiber-mode artifact; flat mode
  prints IDENTICAL outright.

## Shadow coverage

| Function | Calls | Mismatches | At least 50 calls |
|---|---:|---:|---|
| `fx_abs` | 20,153 | 0 | yes |
| `fx_mul_091f44` | 0 | 0 | no |
| `FX_Mul` | 3,472 | 0 | yes |
| `vec_dot_product` | 1,760,843 | 0 | yes |
| `VEC_DotProduct` | 514,368 | 0 | yes |
| `vec_cross_product` | 175,456 | 0 | yes |
| `VEC_Distance` | 0 | 0 | no |
| `MTX_Identity22` | 738 | 0 | yes |
| `MTX_Identity33` | 380 | 0 | yes |
| `MTX_Identity43` | 22,873 | 0 | yes |
| `MTX_Identity44` | 8 | 0 | no |
| `FX_Mod` | 0 | 0 | no |
| `FX_DivS32` | 0 | 0 | no |

Eight entries meet this race's call threshold; five need more corpus coverage.
The pilot entries account for **2,498,291 checked calls** (final run: `MKDS_NATIVES=math`, flat, `MKDS_SHADOW=1`, bundle generated with the same selector), with zero mismatches.
All remain on trial as requested.

## Cost per call

Optimized x64 release, five batches of 100,000 calls, median ns/call. Core numbers
measure throughput on fixed representative inputs passed through `black_box`;
matrix constructors are constants. Adapter and lifted columns include identical
CPU reset overhead, dense simulated RAM, and the production math-device model.
The lifted column is freshly emitted ROM T0 with instruction-budget charges
removed. Core costs exclude ABI, simulated memory and device traffic; they are
not an end-to-end speedup claim. Other fleet lanes were active; timings are indicative.

| Entry | Function | Core ns | Adapter ns | Lifted ns |
|---|---|---:|---:|---:|
| `0x020738f8` | `fx_abs` | 0.19 | 9.11 | 9.30 |
| `0x02091f44` | `fx_mul_091f44` | 0.36 | 9.91 | 9.99 |
| `0x021488e8` | `FX_Mul` | 0.38 | 10.29 | 10.89 |
| `0x02039828` | `vec_dot_product` | 0.79 | 13.21 | 18.25 |
| `0x0214848c` | `VEC_DotProduct` | 0.86 | 13.92 | 19.12 |
| `0x020397a8` | `vec_cross_product` | 1.18 | 17.45 | 27.57 |
| `0x02147f50` | `VEC_Distance` | 13.08 | 66.97 | 66.25 |
| `0x02146c98` | `MTX_Identity22` | 0.82 | 15.22 | 16.93 |
| `0x02146cbc` | `MTX_Identity33` | 0.73 | 12.36 | 24.61 |
| `0x021471bc` | `MTX_Identity43` | 0.73 | 18.62 | 32.45 |
| `0x02147954` | `MTX_Identity44` | 0.73 | 23.95 | 42.61 |
| `0x02147cd8` | `FX_Mod` | 1.28 | 60.77 | 61.17 |
| `0x02147d30` | `FX_DivS32` | 1.28 | 59.73 | 61.85 |

Dot/cross and matrix adapters save work even before removing simulated memory.
Distance currently gains nothing at the boundary: it retains hardware sqrt
traffic and also computes the integer result. Divider adapters have the same
transition cost. Keep these observational adapters until T3b owns device state.
Tiny scalar adapters are dominated by the legacy ABI, while their cores inline
into a handful of operations. Per-function machine-code sizes were not isolated
because inlining and shared helpers make executable-size subtraction misleading.

## Scaling and remaining work

- This is a template, not automatic conversion or a replacement for the T3b design.
  Scale by separating mathematical values from ABI artifacts, then generate the
  scratch-register/flag glue from verified liveness instead of hand-maintaining it.
- Preserve rounding variants explicitly. Do not substitute floats or ordinary
  unchecked addition, or assume that every similarly named entry is a true leaf.
- Table-backed trig needs a typed, owner-supplied table view. Random/RTC routines,
  normalization and matrix concatenation need their own call/device review.
  Those entries and the rest of the 121-function area remain lifted.
- Keep all 34 entries on trial. A single race is not the battle/mission/menu corpus;
  entries with fewer than 50 shadow calls do not qualify even for this race.

Reproduce from this worktree using the fleet build/race commands. For the benchmark:
`MKDS_ROM=<private ROM> MKDS_MATH_SCRATCH=<private lane folder> cargo test --release
--locked --features gen --test native_math_bench -- --ignored --nocapture`.
The benchmark emits Rust only to that private folder and writes `math_bench/results.csv`.

## Why the math natives moved native timing (t3-math-timing lane) and the fix

Finding: the natives are not the cause. A bundle generated with `MKDS_NATIVES=math` and run with every math
native skipped (`MKDS_NATIVES_SKIP=<entries>`, a diagnostic that leaves the lifted code in place and keeps the
generated call graph) produced exactly the same slice trace and the same telemetry divergence (first at
frame 2572) as the run with the natives on. So the cause is the changed call graph.

Mechanism. In `--timing native` a slice's budget (32 units) is spent only at poll points. When it reaches 0 the
slice does not end at once: the fiber dispatch loop (`fibered.rs`, `run`) ends it, and takes the pending IRQ,
at the next *dispatch* (`budget == 0` check before each dispatched block or call). Calls to closed functions
are direct Rust calls and are not dispatch points. The math entries are excluded from the direct graph (they are
natives), and so are all their transitive callers: 45 functions went from direct to dispatched (3474 -> 3429
closed). Each of those calls became a dispatch point, so with an empty budget the slice (and the IRQ) ended a few
instructions earlier, for example at the entry of `vec_dot_product` (0x02039828) instead of later. The IRQ
handler and thread switch then ran at a different place in the game's code, which changed game state (slice
instruction count per frame stayed equal, `irqs` per frame stayed equal, position differed).

Fix (only when `MKDS_NATIVES=math|all` at generation; nothing is emitted otherwise). `mkds_gen` computes the
closed set of the default graph (no math trials excluded; it reproduces the baseline's 3474 exactly, with the
same 3 "returns elsewhere" drops) and, for the functions closed there but not in this graph, emits calls to
them as `m.call_quiet(..)` (`rt::Bus::call_quiet`, default = `call`). The fiber runtime (`Guest.quiet`) skips
the `budget == 0` slice-end check for that one dispatch. Dispatch points are therefore exactly those of the
default graph. A diagnostic `MKDS_NATIVES_SKIP` (comma list of hex entries) was added to `native::selected`.

Evidence (native timing, `MKDS_NATIVES=math`, bundle generated with the same selector): telemetry
IDENTICAL to the unchanged native baseline, finish frame 11260 in 1st, 335,036,416 instructions, 567,039 IRQs.
Exact timing (`--timing exact`, rebuilt with this change): telemetry, inputs and screenshots IDENTICAL to
`race_main` in fiber mode (only the documented overlay-instruction counter, 0 vs 77,107, differs) and flat mode
prints IDENTICAL; finish 11462, 1,707,950,080 instructions, 581,521 IRQs.
Not done: unit tests were not re-run in this lane; the math natives remain opt-in (`MKDS_NATIVES=math`).
