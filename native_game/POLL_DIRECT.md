# Direct functions with loop polls

Direct functions with loop polls are a **generator** feature of native timing, on by
default (`MKDS_POLL_DIRECT=0` opts out). It composes with boundary calls (`MKDS_BOUNDARY=0`
opts out), typed signatures (`MKDS_TYPED_SIG=0`) and the default flag locals. Exact generation
ignores the switch. ARM7 is unchanged, and selection adds no direct functions in
the online area.

Flat-mode copies (the pre-poll graph that flat dispatch selects, `*_flat_t1` and `direct::__poll_flat_*`) are
emitted only with `MKDS_FLAT_COPIES=1`: play runs in fibers, where every bus can suspend, so they only serve the
`MKDS_FLAT=1` diagnostic mode. Without them flat dispatch falls back to T0 (different native timing in flat mode
only). They were about 30% of the generated code: a first build is 2 minutes shorter and the game 15% smaller, and
the native fiber race is IDENTICAL (1st at frame 11,260, 335,036,416 instructions, telemetry, inputs and 38
captures byte-equal, 2026-12-06).

A poll still uses `R::spend` and `Bus::slice_end`, with the same charge and block
address. A suspending bus keeps the direct Rust frame alive. Flat dispatch selects
a separately emitted copy of the previous T1/direct graph; it cannot unwind a
nested poll-direct call, and falling back wholesale to T0 changes native timing.
That flat graph uses the unchanged boundary-off selection even when the fiber
graph enables boundary calls; the legacy boundary graph can return non-locally
under flat dispatch.

The generator checks a conservative superset of IRQ handlers (all address-taken
entries, plus the SDK IRQ dispatcher and rescheduling exit) using
`preserved_regs`. Unknown helpers, computed transfers, implicit saved-register
inputs and unproven callees reject the proof. Volatile incoming values must not
be implicit handler arguments either. If every candidate passes, polls synchronize
sp/lr and flags and reload no registers. Otherwise polls synchronize and reload
r0-r14. The current ROM's context-switching IRQ path fails the narrow proof, so
its polls use the full form. This is intentional, not a successful IRQ proof.

The full form makes its register reads explicit in signature liveness, including
values overwritten after a poll. It restores the dispatcher's previous register
file after reloading the locals, so a nested direct frame cannot leak its stack
pointer into an outer frame. Normal direct returns must preserve sp; this is
checked after signature convergence. Flags dead to an ordinary return still need
their incoming values for the IRQ's CPSR snapshot.

Context-save/load and rescheduling entries, their transitive callers, and paths
through unknown transfers remain full-spill raised functions. A narrow dispatcher
boundary cannot call an unproven polled function. Dispatcher boundaries also
synchronize/reload flag locals, including tail calls.

Generation prints the IRQ proof failures, direct counts before/after for each
requested boundary mode, and the remaining exclusion reasons. The differential
tests exercise ARM/Thumb loops, nested calls, both IRQ proof outcomes, a handler
that observes/clobbers saved registers, suspending/flat buses, both flag modes,
boundary composition, rejected handlers and unchanged exact output.

## Validation (2026-11-10, base b26989a)

| Selection | Before | Poll-direct |
|---|---:|---:|
| Boundary off | 3,474 | 4,889 |
| Boundary on | 4,327 | 4,982 |

Release tests: 244 passed, zero failed, three ignored; `t1_differential`: 23
passed. The poll test covers 6,144 program states, including repeated IRQs on
every loop iteration. Optional ROM-dependent unit samples were not enabled in
the final unit run; full-ROM races provide the integration proof below.

Both poll-direct alone and poll-direct plus boundary calls produce IDENTICAL
race output files versus the unchanged native baseline: 1st at frame 11,260
with fibers, 1st at frame 11,533 in flat mode. `frame_compare` is EQUAL in every
region and event: 12,161 logical frames / 71,750 events with fibers, 12,433 frames
/ 73,402 events in flat mode.

Exact timing with the poll switch set is IDENTICAL to the reference race in
both fiber and flat modes: 1,707,950,080 instructions, 581,521 IRQs, 1st at frame
11,462. The narrow IRQ form remains conservatively disabled for the ROM's
unproven dispatcher/context path.

## Bus arguments in direct functions

Direct functions omit the bus argument when the generated body and its direct
callees have no guest memory accesses, dispatcher calls, or polls. The generator
finds local bus use, then follows call and tail-call edges back to callers. Poll
macros count as bus use even though their invocation does not spell out the bus.
The fiber graph and the optional flat graph each use their own direct signatures.
Dispatcher entries marshal registers and pass the context arguments each direct
variant needs.

In a native AMCE generation, 269 of 4,978 direct functions omit the bus. Of those,
201 also omit the CPU.

## Auditing remaining readable-source work

Run `python dictionary/t3_metric.py <build>/source --json audit.json --remaining remaining.csv`
from the repository root. The JSON includes all known functions and their dependencies;
the CSV lists in-scope functions still needing conversion (ARM7 and online code excluded).
Flat-dispatch copies and helpers absent from `tiers.csv` are not additional game functions.

The audit includes macro bodies. The older script discarded all macro definitions,
including loop polls that use the CPU and bus, so its published body-use percentages
were optimistic. These are conservative syntactic dependency counts, not proof of
readable idiomatic Rust, equivalence, or portability. A function with no CPU/bus use
can still have register-shaped locals, guest addresses, and ABI-shaped returns.
New unused-bus elimination changes actual signatures, independently of the audit.

Audit regression checks: `python -m unittest discover -s dictionary -p test_t3_metric.py -v`.
Generated game code and per-ROM reports remain local, outside the repository.

## Gameplay readable pilot

`native::gameplay::BounceState::tick` advances a kart's vertical bounce using signed
20.12 fixed-point values. At zero height the bounce stays active for the next tick.
A negative height ends the bounce and clears the height and speed. The lifted game
calls the same physics through an adapter for `kart_update_bounce_physics`
(`arm9_autoload1_itcm`, `0x01FF9C40`).

With `MKDS_NATIVES=gameplay` set during both generation and execution, the game
installs the trial adapter. The pilot remains opt-in pending whole-race comparison.

With `MKDS_ROM` set to the local AMCE revision 0 ROM, run
`cargo test --manifest-path native_game/Cargo.toml --locked --test native_gameplay`.
The adapter matched the ROM interpreter in 2,916 cases, including signed overflow,
all four pointer alignments, and wrapping addresses. The test also checked the
original suspension points and compared the standalone physics with aligned ROM calls.

Additional gameplay leaves: `kart_add_bounce_to_vertical_speed`,
`kart_apply_coast_friction`, and `kart_update_speed_limit` now use public typed
fixed-point cores. The ROM differential matrix passed 7,776 complete calls and
nine budget suspension cases for these additions. Together with bounce, the
four entries passed 10,692 complete calls and twelve suspension cases. They
remain opt-in; these function comparisons do not establish full-race parity.
