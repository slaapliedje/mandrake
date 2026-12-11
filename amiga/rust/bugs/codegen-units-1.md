# One code-generation unit per crate: two miscompiles (2026-12-11)

Building the 68k programs with `profile.release.codegen-units = 1` lets GCC inline more.

- **The sim's crates** (mandrake-sim, -math, -tag, -rec) with one unit each: the test film's random
  draws are identical for 2,000 ticks (volamos), the game step is ~11% faster on the V4 (Willow
  Creek: 9.85 → 8.78 ms a tick). `env.sh`'s `amiga_cargo` uses this.
- **Every crate** with one unit: m2view jumps to a bad address right after building the Maggie
  tiles (volamos: `Illegal { opcode: 4162 }` at `0x200006`; on the V4 it hung and needed a power
  cycle).
- **mandrake-sprites and mandrake-view** added to the sim's crates: m2view runs, but scenery
  sprites (fence posts, bushes) are drawn shifted against the fence rails, which come from the
  same positions by another path.

Neither is narrowed to rustc_codegen_gcc or GCC's m68k backend yet. Check any wider use with a
picture comparison on the V4, not just a run that finishes.
