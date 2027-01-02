# Mandrake on the Apollo V4: plan

Goal: run Mandrake (github.com/bbeazley/mandrake, Rust, MIT/Apache) on the Apollo Vampire V4
(V4SA, 68080, CoffinOS/AmigaOS 3.x, core 12846). Myth II first; TFL later; Myth III, the editor,
the launcher and the server are out of scope. Mandrake replaces Fallen Engine (on hold).

Approach (decided 2026-12-06): keep upstream's Rust game core unchanged and compile it for the 68080
with nightly Rust's LLVM M68k backend. Replace only the platform and the renderer.

## Phase 0: toolchain spike (done, 2026-12-06)

Result: **Rust code runs as an AmigaOS hunk executable** (tested in volamos, not yet on the V4).
Recipe in `amiga/spike/rust-m68k/build.sh`.

| Finding | Consequence |
|---|---|
| Arch's rustc has no M68k backend; rustup nightly does | Isolated toolchain at `~/dev/toolchains/rust-m68k` (set `RUSTUP_HOME`/`CARGO_HOME`, see build.sh) |
| `m68k-unknown-none-elf` + custom JSON (`amiga/spike/rust-m68k/m68k-amiga.json`), `-Zbuild-std` | core builds; integer code is native (`divs.l`) |
| **LLVM M68k emits no FPU instructions**, whatever the cpu/features: every float op is a soft-float call (`__addsf3`...) | Sim is fixed-point: unaffected. Renderer/audio float code is slow. Fix in phase 1: our own `__addsf3`/`__mulsf3`/... written with FPU instructions, linked ahead of compiler_builtins; hot loops in C (gcc) or asm |
| Float **ABI mismatch**: gcc `-mhard-float` returns floats in fp0, Rust in d0 | Never pass `f32`/`f64` by value across the C/Rust boundary (pointers or fixed-point only) |
| Amiga C symbols carry a leading `_` | `objcopy --prefix-symbols=_` on the Rust archive |
| gcc16's amiga ld segfaults (`bfd/amigaos.c:2654`) on LLVM's per-function sections | `ld -m m68kelf -r -T merge.ld` first: one `.text`/`.data`/`.bss` ELF object, then the normal gcc16 link |
| `-C code-model=large` needed (default emits 16-bit PC-relative refs that overflow) | Bigger code; check cost later |
| Stripping at link (`-s`) also crashed ld | Strip separately |
| volamos needs `--cpu 68040 --fpsp-emulate` for gcc16 hard-float code | Local test loop without the V4 |
| Data layout aligns i32 to 2 bytes, as Amiga gcc does | `#[repr(C)]` structs match C |
| Core crates: 509 big-endian reads, 59 little-endian, 7 native-endian, 186 `std::fs` uses | Review the 7 `*_ne_bytes`; std needs real files |

## Phase 1: Rust std for AmigaOS

Status 2026-12-06: target `amiga/rust/m68k-unknown-amigaos.json`, std patch
(`amiga/rust/std-patch/`, 922 lines), C runtime (`amiga/rust/rt/amiga_rt.c`) and linker wrapper
(`amiga/rust/m68k-amigaos-link`) done: `cargo build` gives hunk executables. **Blocker found**: LLVM
M68k bug #152816 (a register copy is lowered to MOVE between a compare and its branch, so the branch
tests the copy). Every program hung at startup. Fixed in LLVM 24 (PR #168485); rustc nightly has LLVM
23.1.7, so we build our own rustc (nightly 522d96a57 + the cherry-picked fix) on the Stuff drive.
Lesson for the knowledge base: no 68k code from stock rustc can be trusted until it ships LLVM 24.

Later the same day, with our rustc (LLVM 23 + fix):
- Empty programs and plain output now run in volamos.
- gcc returns pointers in d0, LLVM's m68k ABI reads them from a0: the C layer's pointer
  functions are declared as returning usize. LLVM also tail-calls across that difference, so the
  target sets `--disable-tail-calls`.
- Still wrong: formatting of run-time integers and floats (garbage digits), and heap corruption
  with newlib's malloc (clean with an exec AllocVec debug allocator, `AMIGA_RT_CFLAGS=-DRT_ALLOCVEC`).
  volamos checked: MOVE to/from CCR and unaligned word/long accesses emulate correctly.
- rustc against LLVM main (24.0.0): crashes compiling compiler_builtins ("Cannot select: i32 =
  mulhu" in libm sqrt), a regression in the M68k backend.

Conclusion: the LLVM M68k backend is not usable for a 500k-line Rust program today. Next candidate:
rustc_codegen_gcc (GCC's mature m68k backend; m68k is its documented cross example; gives real FPU
code and gcc's own ABI). Needs a cross libgccjit from the rust-lang/gcc fork. GPL toolchain.

**Phase 1 result (2026-12-06): Rust std runs on AmigaOS through the GCC backend** (volamos, 68040):
args, HashMap, String/Vec, file create/write/read/metadata/remove, Instant, float formatting and
sqrt, exit code; the 64-bit LCG result matches the PC bit for bit. Binaries are a third the size of
LLVM's. Toolchain (all under `~/dev/toolchains/rust-m68k`):
- `rustc-m68k-gcc`: rustc nightly 522d96a57 with the GCC codegen backend (built in `rust-build`).
- `gccjit/install`: binutils 2.45 and libgccjit (rust-lang/gcc 5fbd0b0, GCC 17) for m68k-linux-gnu,
  default `-mcpu=68060` with hard float (gcc returns pointers in a0 and d0, floats in fp0).
- `amiga/rust/env.sh` sets it all up; `amiga_cargo build --release` gives a hunk executable.
- Known GCC bug: `sub.l mem,mem` emitted in proc_macro at -O2 (proc_macro built at -O0; it is never
  linked into 68k programs). Worth reporting upstream once reduced.
**On the real V4 (2026-12-06, ApolloOS R10, core 12887): same output, bit-identical; the 200k-step
64-bit loop took 180 ms.** Not yet done: FPU-backed `f32::sin` etc. come from compiler_builtins' soft libm
(GCC now emits real FPU code for arithmetic).


std built for the custom target (`singlethread: true`) fails on only three gaps: allocator, I/O
error decoding, thread-local keys. Plan:

1. Vendored, patched `library/std` with a `target_os = "amigaos"` platform layer, kept as a small
   patch file so it can be re-applied to new nightlies. Pin the nightly date.
   - alloc → C `malloc`/`free` from the gcc16 newlib, swapped for dlmalloc (VCMI measured 2-8x faster).
   - fs, stdio, env, time → newlib calls; `getenv` → dos `GetVar` (newlib can't see AmigaDOS vars).
   - TLS → statics (single thread). No `std::thread` at first: Mandrake's core needs none.
2. FPU-backed soft-float routines (asm). Measure the speedup against compiler_builtins.
3. A `cargo amiga` wrapper doing build → prefix → merge → link, in place of the spike's build.sh.
4. A test binary exercising HashMap, String, fs read and write, panic message, exit code: volamos,
   then Amiberry, then the V4.

## Phase 2: headless core and the go/no-go gate

Build `mandrake-common`, `-math`, `-tag`, `-rec`, `-sim` unchanged for the Amiga. Write a
small `mandrake-amiga-replay` binary: load the data, replay an original film to its end, print the
SYNC result and ms per tick.

- **Gate**: an original 1.8.5 film replays to its end with no SYNC mismatch on the V4, at
  under 33 ms per tick. This also catches LLVM M68k miscompiles (it is a tier-3, experimental backend).
- Compare tick by tick against the same binary built for the PC (the Ultima7 session's lockstep idea).
- Data: Myth II 1.8.5 at `$MYTH2_DATA_DIR` (Loki 1.3 tags + Magma 1.8.5 Linux plugins), checked with upstream m2-tag-dump.
- Still needed: original 1.8.5 films for the gate (record with the native Magma build, or download).
- If the gate fails on miscompiles that can't be worked around, fall back to rustc_codegen_gcc
  with the gcc16 toolchain, then (last resort) a C translation.

## Phase 3: the V4 frontend (`mandrake-amiga` crate)

The engine already separates the picture from drawing it: `mandrake-view` and `mandrake-dialogs`
describe frames as data; `mandrake-audio` mixes without a device; `mandrake-session` drives menus.

1. Split the wgpu-free logic out of `mandrake-client` (camera, interpolation, input stamping,
   selection, HUD state). About 64k of its 161k lines touch none of wgpu/winit/render; the rest is
   largely Myth III and TFL. Keep upstream's file layout so merges stay possible.
2. Renderer consuming `mandrake-view` data. Start with a CPU span renderer at 640x480 RGB565
   (Myth's art is 8-bit with shading tables, which suits table-driven spans). Add Maggie only where
   it measures faster (scaled sprites), through maggie.library as Apollo advises.
   Own triple buffers in fast RAM shown via `$DFF1EC` (P96 double-buffering flickers on vampiregfx).
3. Audio: `mandrake-audio`'s mixer output → AHI (ARNE driver).
4. Input: IDCMP RAWKEY and mouse (lowlevel's AddKBInt hangs the V4); pads at `$DFF220` later.
5. Files: read whole tag tables in one block (CoffinOS 6 ms per small Seek+Read).

## Phase 4: completeness and performance

Menus and dialogs, Smacker cutscenes, saved games, films. Profile on the V4 with pcsamp (not the
emulator). Then TFL. Networking last, if ever.

## Working rules (from the peer sessions)

- Build the off-screen test, `RAM:mandrakequit` / `RAM:mandrakeshot` trigger files and a log on day one.
- V4 is shared: ask the user before using it, write the session name into `RAM:v4-busy`, check
  `C:Status`, one graphics/Maggie program at a time, never force-kill.
- Free all memory at exit (AmigaOS doesn't reclaim it). No thread may be blocked at exit.
- Test in volamos/Amiberry first; a hang on the V4 needs a power cycle.
- No game data in git; keep upstream as a git remote and our changes as a small, rebasable set.

## Sharing

No public Rust target for AmigaOS exists (searched 2026-12-06; ApolloKnowledgeBase has nothing on
Rust or LLVM). Once phase 1 runs on the V4, package the target JSON, the std patch and the build
wrapper as their own repository, and write it up for ApolloKnowledgeBase (akb:akb-lesson). The
user approves the draft before anything is posted.

## Correctness check without original films

Mandrake on the PC records its own films; the V4 build replays them and compares the sim's
checksum each tick. A mismatch points at a miscompile.

## Phase 2 progress (2026-12-06)

- `mandrake-sim` and its dependencies build for the 68k (64-bit atomics via C helpers; AmigaOS arms in
  `mandrake-common/src/desktop.rs`; `-lm` and a `sincos` in the C runtime).
- `amiga/m2replay`: headless replay with only the sim crates, set up as the client's `--replay
  --headless` does. On the PC it matches the client's `--film-report` exactly (end state and all
  190,323 draws of the test film to tick 18,000).
- Test film: the PC client hosting a one-player co-operative network game headless on `cr01`
  (`--net-host 34539 --net-coop --net-map cr01 --net-players 1 --net-start-after 0 --net-film F`);
  headless `--play` records nothing. Films are game-derived data: kept with the data, never in git.
- PC client build needs nasm (built locally into ~/dev/toolchains/nasm).
- Volamos (68040 emulation): **the whole test film to tick 18,000 is identical to the PC**: end state,
  checksum and all 190,323 random draws. Setup 7.7 s, 18 ms a tick emulated.

Reference: https://github.com/rmahlert/m68k-rust (first pushed 2026-12-06): 41 LLVM M68k patches plus
rustc/std/crate fixes for m68k Linux, confirming the LLVM ABI problems found here (pointers in a0,
2-byte alignment of 32/64-bit values). Our path stays on the GCC backend; that series is the fallback
and the reference to cite in the knowledge-base write-up.

**Phase 2 gate PASSED on the real V4 (2026-12-06, CoffinOS, core 12846):** m2replay replays the test
film to tick 18,000 with the PC's exact end state (checksum 7618014899119316844, rng 3704984991,
190,323 draws). Setup 5.4 s; **8.6 ms a tick** on average (budget 33 ms), 3x real time, with the
sim built by GCC at -O2 for 68060 and no tuning yet. Data lives on the V4 at Games:mandrake/data.
Copying: scp only (CoffinOS rshd has no rcp), about 0.6-1 MB/s; send big files one at a time;
in zsh write "${H}:Games:..."; use `timeout -s KILL` around rsh.
Next: phase 3, the frontend (renderer, sound, input), and a longer film with heavy combat to find
the worst tick.

## Phase 3 progress (2026-12-06)

- Landscape geometry moved into `mandrake_view::landscape_mesh` (shared with mandrake-render).
- `amiga/m2soft`: CPU landscape renderer. Against the client's screenshot (`--fog off --lighting
  off --view-camera`), every terrain pixel matches to within one step; the 68k build's frame is
  byte-identical to the PC build's. PC: 4.7 ms a 640x480 frame (f32, untuned). Not yet: static
  shadows (scenery/model shade overlays), water, sprites, models.
- **Target data layout fix**: GCC's m68k ABI aligns f32, f64 and i64 to 2 bytes. The data layout
  must say so (`i64:16:32-f32:16:32-f64:16:32`), or rustc and GCC disagree about struct offsets:
  `"2.2".parse::<f32>()` returned 0xcccd0000 (an `Option<f32>` read 2 bytes off). The same fix is
  patch 01 of rmahlert/m68k-rust. Integer-only code (the sim) was unaffected.

### V4 measurements, 2026-12-06 evening (CoffinOS, core 12846)

- **Battle film** (`v4-test-23b1`, coop on 23 battle 1, 80 units, 594,233 draws in 12,000 ticks):
  exact match with the PC. **24.6 ms a tick on average**; worst tick reported 80 ms, with 3,552 ticks
  over 33 ms. The per-tick figures look quantised (80.00 ms): our `Instant` is probably 50 Hz
  (newlib gettimeofday); the average is sound. Next: a precise clock (the 68080's CCC counter or
  timer.device EClock) and a profile (pcsamp) of the sim. The sim alone uses most of a 33 ms tick
  in a battle, so it needs optimising as well as the renderer.
- **Landscape, f32 first version**: 2.6 s a 640x480 frame (painter's) / 2.7 s (z-buffer), loaded in
  3.6 s. About 550x the PC time: needs fixed-point spans and Maggie, roughly 100x faster.
- The V4's frame differs from the PC's in 160 of 307,200 pixels (the 68080's FPU rounds edge cases
  differently from the 68040 emulation, which matched exactly). Rendering only; the sim is integer.

### Profile and first speed-ups (2026-12-06)

pcsamp on the battle film (6,000 ticks): software 64-bit multiply (`__muldi3`) 9.8%, tag-id hashing
about 18% (each FourCC hashed as a length plus four bytes, every step a 64-bit multiply), memcpy 8.9%,
projectile flight 9.6%. Fixes: FourCC hashes as one u32, `TagIdHasher` mixes 32 bits on 32-bit
targets, and the runtime's `__muldi3` uses the 68080's `MULU.L Dh:Dl`. Films unchanged.

| Battle film, 12,000 ticks on the V4 | Before | After |
|---|---|---|
| Average tick | 24.8 ms | 18.4 ms |
| Worst tick (EClock) | 67.3 ms | 55.5 ms |
| Ticks over 33.3 ms | 2,174 | 304 |

Landscape, fast path (`m2frame --fast`): 389-580 ms a frame at 640x480 on the V4, from 2.6 s;
99.94-99.97% of pixels identical to the reference. Next: find where the frame time goes (pcsamp on
m2frame), cut the per-pixel float work left in setup, then try Maggie spans.

### Landscape fast path, second round (2026-12-06)

What the V4 profiles found, and what was done:
- `FastLandscape::new` (the padded texture) was inside m2frame's timed loop; moved out (1.3 s once
  per map).
- Core's sorts swap through `memmove` calls under the GCC backend, even for `u64` (16% of a
  frame): a radix sort instead, same order. The same lowering probably costs the sim (memcpy and
  memmove were 11% of a battle tick): look at `ptr::swap` in rustc_codegen_gcc.
- Float compare-and-branch costs ~15 cycles: vertices are projected once with clip codes built
  from sign bits; triangles are culled with integer ANDs; corner sort and edge set-up in 16.16.
- RGB565 output and texels (the V4 screen format); a pixel pair is one 32-bit store. Every pixel
  is within one 565 step of the reference.

| V4, 640x480 | Setup | Rows | Pixels | Frame |
|---|---|---|---|---|
| Wide | 24 ms | 12 ms | 86 ms | 122 ms |
| Mid | 39 ms | 31 ms | 122 ms | 192 ms |
| Close-up with horizon | 91 ms | 50 ms | 122 ms | 263 ms |

The pixel loop is now instruction-bound (~28 instructions and ~55 cycles a pair: a multiply by
the stride, three ALU-to-address bubbles, a multiply to build the pair), not memory-bound:
halving the texture changed nothing.

Assembly span loop (`m2soft_span565`, `global_asm!`; the GCC backend passes it to GCC as is):
the padded texture's row length is a power of two, so a row is a shift and a mask; all values
in registers. `spanbench` on the V4: 242 ns a pair (24 cycles) with the texture position standing
still, 303 ns stepping a quarter texel down the texture, 542 ns stepping two (the 4 KB row length
puts every row in the same cache sets). Frames: 103 / 170 / 233 ms. Spans are short (17-32
thousand a frame, 9-17 pixels on average), so per-span set-up (~200-300 cycles, then the call)
costs about as much as the pixels; moving whole rows or triangles into assembly is what is left.
V4 frames differ from the PC in ~90 pixels by a step: float rounding in set-up (the 68080 keeps
extended precision in registers), with or without the assembly.

### Maggie terrain prototype (2026-12-06)

`m2frame --maggie` (`m2soft::maggie`): the CPU culls, sorts and walks edges as in the fast path;
Maggie fills each span. An optional look, never the original: the landscape texture as 256x256
DXT1 tiles (240 texels of content, a whole number of cells, inside an 8-texel border because
bilinear wraps at a texture's edge), Maggie's bilinear filter instead of the two-texel one. Spans
go straight to the registers ($DFF250: pixDest, u, v, then startLength); one flush span into a
never-freed heap block at the end of each frame; guard words around the frame checked. On the PC
a stand-in (DXT1 decode, bilinear) draws the same spans. V4 vs stand-in: mean channel difference
4, at most 20 (Maggie's own bilinear arithmetic). DXT1 loses some of the texture's fine pattern
(soft, a few blocky patches in dark grass).

| V4, 640x480 | Set-up, cull | Edge walk | Maggie spans | Frame | Software frame |
|---|---|---|---|---|---|
| Wide | 21 ms | 18 ms | 9 ms | 49 ms | 103 ms |
| Mid | 39 ms | 38 ms | 16 ms | 94 ms | 170 ms |
| Close-up with horizon | 101 ms | 62 ms | 18 ms | 182 ms | 233 ms |

Open: the CPU side (shared by both paths) is now the frame. The shipping question: Apollo asks
that released code draw through maggie.library, whose ~26 us a polygon would cost more than this
whole frame at these triangle counts; the direct path needs their agreement or a library call
that takes ready spans. Building the tiles takes 8.6 s on the V4 (cache them per map).

### memmove calls from core (2026-12-06)

GCC on m68k expands a memmove inline only up to 4 bytes (MOVE_MAX), so through the GCC backend
every `ptr::swap` and every one-element `ptr::copy` of anything larger (the sorts' insertion and
partition steps, `Vec::insert`/`remove`) was a call to newlib's memmove. The std patch now gives
`core::ptr::swap` and `core::ptr::copy` (count 1, 5-32 bytes) an m68k path through scratch
space: only non-overlapping copies, which GCC expands into moves. Correct for overlap (everything is
read before anything is written). m2replay: 140 memmove call sites to 103 (the rest are bulk
moves: rotate, memmove of runs).

Note: cargo's build-std does not notice edits to the std sources; delete
`amiga/target/m68k-unknown-amigaos/release` after changing the patch.

| Battle film `v4-test-23b1` on the V4 (12,801 ticks) | Before | After |
|---|---|---|
| Average tick | 18.4 ms | 16.7 ms |
| Worst tick | 55.5 ms | 49.0 ms |
| Ticks over 33.3 ms | 304 | 183 |

Draw log identical to the PC (635,439 draws), same end state.

### Boxed movers (2026-12-06)

A memcpy profile (runtime built with `AMIGA_RT_CFLAGS=-DAMIGA_RT_PROFILE_MEMCPY`: its own memcpy
totals bytes per return address and prints the top callers at exit; map them through `rust.o`
kept with `AMIGA_LINK_KEEP=1`, as the final link drops local symbols) showed 90% of the copied
bytes were the 168-byte `EngineMover`, lent from each unit to the engine and back every tick,
about a dozen copies per monster through the GCC backend's temporaries. `UnitEntity::engine` and
`EngineWorld::movers` now hold `Box<EngineMover>`, so those moves copy a pointer. No change in
behaviour: PC draw logs identical for both films (battle to its end, cr01 to tick 18,000), V4 draw
log identical to the PC.

memcpy: 1.56 GB to 0.24 GB per 6,000 ticks; 10.5% of samples to 1.9%. Whole-film timing on the V4
varies by about 6% from run to run (16.54 and 15.60 ms a tick for the same build), as large as the
gain, so the profile is the measure here. Next in the profile: projectile flight 15%, mesh height
lookups 5.6%, animate_object 4%, update_monsters 4%.

### Hashing (2026-12-06)

`pcsamp.py --rust-o PATH` now names samples with the local symbols of the `rust.o` the linker
keeps (`AMIGA_LINK_KEEP=1`), which the final link drops. With it the profile showed about 7% in
hashing: hashbrown's 64-bit group bitmask calls `__ctzdi2` (compiler_builtins' generic loop) on
every probe; `hash_one` and `FourCC::hash` were two nested calls with a stack frame per key; the
unit table's hasher did a 64-bit multiply (`__muldi3`). Now the runtime has a BFFFO `__ctzdi2`
(overriding the weak Rust one), the FourCC hash path is `#[inline(always)]` (hash_one is five
instructions), and `UnitIdHasher` mixes 32 bits on 32-bit targets like `TagIdHasher`. Hash-table
order on the 68k (and wasm32) now differs from the PC; the V4 draw log is still identical to the PC.

Profile shares: FourCC hashing 3.4% to 0.7%, trailing_zeros 1.0% to 0, __muldi3 1.0% to 0.45%.
Battle film: 16.01 ms a tick, 155 ticks over 33.3 ms (within the run-to-run noise of ~6%).

### Maggie rows in assembly (2026-12-07)

pcsamp on `m2frame --maggie` (mid camera, frame loop only): fill_fixed 48%, draw_landscape_fast
24% (projection, culling, sorting), UvGrad::new 7%, Frame16::clear 5%, array `map` helpers not
inlined 5%. Little of fill_fixed was waiting on Maggie; its row loop spilled most of its state to
the stack. `mag_rows` (assembly on the 68k, Rust on the PC) walks a triangle half's rows with
everything in registers and writes the four span registers. PC stand-in pictures byte-identical
for all three cameras; the V4 frame differs from the earlier one in 12 pixels (float set-up at
extended precision, as before).

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 48.6 ms | 43.8 ms |
| Mid | 93.8 ms | 83.0 ms |
| Close-up with horizon | 181.5 ms | 181.6 ms |

Next: the per-triangle set-up (UvGrad, edge set-up, corner sort) and the vertex stage, which the
close-up is made of; the frame clear (Maggie could clear, or skip it where terrain covers).

### Set-up copies (2026-12-07)

The close-up's profile had 7.5% memcpy and 6% array-`map` helpers: `fill_fixed`/`fill` took the
triangle as a 60-byte value (a memcpy call on the 68k), `clip_near` allocated a Vec for every
triangle crossing the near plane, and `t.map(|k| k as usize)` became out-of-line `try_map`/`Drain`
calls. Now a reference, a fixed array and three casts. PC pictures identical (3 cameras x Maggie,
fast and reference paths).

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 43.8 ms | 38.9 ms |
| Mid | 83.0 ms | 71.7 ms |
| Close-up with horizon | 181.6 ms | 157.1 ms |

Close-up profile now: draw_landscape_fast 42% (projection, codes, culling, sort, triangle loop),
fill_fixed 26% (corner sort, edges, steps), mag_rows 12%, UvGrad 8%, frame clear 3%.

### Vertex records and the sort (2026-12-07)

The close-up's hottest pieces were the per-triangle corner loop (a bounds check and a separate
array for each of a vertex's code, key and stamp) and the radix sort (a variable shift of a u64 is
a generic 64-bit sequence on the 68k). Per-vertex data is now one `Vtx` record per vertex; the sort
works on two u32 arrays (keys, triangle indices). PC pictures identical.

**Miscompile found:** the first version kept u64 keys and took each digit as `(x >> 32) as u32 >>
shift` in an inlined closure. Correct on the PC, wrong on the 68k (a count ran past the array's
end, caught by a bounds check on the V4). Reproducer: `amiga/rust/bugs/radix_u64.rs` (runs under
volamos). Not yet narrowed to rustc_codegen_gcc or GCC's m68k backend. It is a reason to keep
bounds checks on in m68k builds and to test new code paths in volamos before the V4.

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 38.9 ms | 38.5 ms |
| Mid | 71.7 ms | 70.4 ms |
| Close-up with horizon | 157.1 ms | 146.8 ms |

### Vertex kernel in assembly (2026-12-07)

The float-heavy part of draw_landscape_fast (the per-vertex transform, clip codes, 1/w and
screen position) was about 18% of the close-up frame. Vertices are now gathered per tile and
transformed in one call: `m2soft_vertices` on the 68k (after the vampire-v4-dev skill's
`xfAsmFull`: all loads, then independent products, then sums; codes as sign bits with
`fmove.s fp,dN` + `add.l` + `addx.l`, from the stored single-precision values so they equal the
Rust bits), the unchanged Rust (`transform_vertices_ref`) elsewhere. The fast tables keep a packed
position array (GridPoint's layout is not fixed). `xftest` compares the two on 20,000 random
vertices: in volamos all clip codes equal, both within a millionth of the largest term of an f64
result (the kernel keeps extended precision through the sums). PC pictures identical; the V4 wide
frame differs from the earlier one in 189 pixels by at most 9 levels.

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 38.5 ms | 36.8 ms |
| Mid | 70.4 ms | 67.8 ms |
| Close-up with horizon | 146.8 ms | 139.5 ms |

Direction (user, 2026-12-07): Amiga-side code (renderer kernels, platform layer) in C or assembly;
Rust stays where it must match upstream (the sim). A Rust branch with 68080 patches is optional,
if useful (compiler issues collected in amiga/rust/bugs/).

### Triangle set-up in C: no gain (2026-12-07, commit 0b48b9e, reverted)

The Maggie path's per-triangle set-up (gradients, corner sort, edges, both halves' row state) as
one C function, built by a build.rs with the m68k GCC of the Rust toolchain (ELF, the same ABI as
the Rust objects; the link wrapper now also takes `-L DIR` / `-l NAME` as two arguments). PC
pictures identical, C and Rust within 0.01 texel. On the V4 it was slower: 11.7 us a triangle
against 10.6 for the Rust (close-up 149.0 ms against 139.5). Both are GCC's output: long chains
of dependent FPU operations (5-6 cycles each) with stack spills; there is no hotspot to fix.
About 1,000 cycles a triangle, 5,098 triangles in the close-up: ~50 ms of its 140. The way
forward is hand-scheduled assembly (the vertex kernel's approach), or fewer triangles.

**FPU facts measured on the V4 (core 12846)** with `amiga/tools/probes/fpucost.c` and
`fpround.c` (bebbo gcc, `-m68060 -mhard-float`):

- Cycles, dependent chain: fmul / fsmul / fsglmul 5, fadd / fsadd 6, fdiv / fsdiv 9, fintrz 3,
  fmove.l fp,dN 3 (a C cast is 6), fmove.l dN,fp 2, fmove.s / fsmove 1, a float spill and reload
  3. Nothing traps: GCC 17's `fs` forms cost the same as the plain ones.
- **The single-precision forms do not round to single.** fsmul, fsadd, fsdiv, fsmove and fsglmul
  leave the extended result (a real or emulated 68040 rounds it). So float results on the V4
  depend on where the compiler stores values to memory: two compilations of the same expression
  can differ (here 144 of 20,000 triangles' edges between the C and the Rust; none in volamos).
  This is also why V4 frames differ from PC frames by a few levels. It matters to anything that
  needs float results to be reproducible across builds or machines: the sim is integer-only, so
  films and network games are not affected.

### Triangle set-up in assembly (2026-12-07)

`m2soft_tri_setup` (68080 assembly in fast.rs) replaces the set-up for guarded triangles on the
Maggie path: texture gradients (one divide, then four products), corner sort in integer
registers during the divide, the three edges (three divides), texture steps and row starts, and
both halves' row state for `m2soft_mag_rows`. `tri_setup_ref` is the Rust version and the PC's;
`tritest` compares them. Differences by design: one edge formula, the row start as
au + gu (xa - ax) + gv (ys - ay) (no cancellation), extended precision throughout.

Checked: statuses and edges agree on 20,000 random triangles (in volamos and on the V4); against
an exact plane the kernel's texture error at a triangle's centre is at most 0.002 texel (the
single-precision Rust: 0.21 in volamos, 0.007 on the V4). PC pictures unchanged (the PC uses the
Rust); V4 frames differ from the previous V4 frames in under 500 pixels by at most 9 levels.

| V4 | Rust | Assembly |
|---|---|---|
| Set-up per triangle (tritest) | 10.6 us | 6.0 us |
| Wide frame | 36.8 ms | 32.6 ms |
| Mid frame | 67.8 ms | 56.4 ms |
| Close-up frame | 139.5 ms | 117.5 ms |

### The loop around the kernels (2026-12-07)

Three changes in draw_landscape_fast, picture unchanged (PC byte-identical, V4 close-up
byte-identical to the previous V4 frame):

- Each tile's vertex list is built when the map loads, instead of collecting and de-duplicating
  the vertices of its triangles every frame (a frame stamp per vertex, now gone: `Vtx` is 32
  bytes). Vertices on the border of two visible tiles are transformed twice, to the same values.
- The depth sort: three passes of 11, 11 and 10 bits instead of four of 8, with all three
  histograms counted in one pass over the keys (the same stable order).
- The set-up kernel's frame and output records are set up once a frame, not per triangle.

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 32.6 ms | 30.2 ms |
| Mid | 56.4 ms | 51.0 ms |
| Close-up with horizon | 117.5 ms | 102.3 ms |

### The drawing loop in assembly (2026-12-07)

`m2soft_draw_run` (fast.rs) runs through the sorted triangles on the Maggie path: guard-band and
near-plane test on the corners' clip codes, back-face test, the set-up kernel, Maggie's texture
and step registers, and `m2soft_mag_rows` for each half. It returns to the Rust at any triangle
that needs clipping or has a too-steep texture, and the Rust draws that one and calls it again,
so the drawing order is unchanged. Texture positions are packed per vertex
(`FastLandscape::uv`, also used by the Rust path); the corner indices are checked once when the
map loads (a check per frame over all 60,000 triangles cost 55 ms on the V4).

V4 frames byte-identical to the previous V4 frames; PC unchanged (the PC keeps the Rust loop).

| V4, 640x480, Maggie | Before | After |
|---|---|---|
| Wide | 30.2 ms | 28.9 ms |
| Mid | 51.0 ms | 47.8 ms |
| Close-up with horizon | 102.3 ms | 91.9 ms |

### On screen: m2view (2026-12-07)

`amiga/m2view` replays a film on a V4 screen: the sim at 30 ticks a second (at most 4 ticks per
drawn frame; past that the film slows down), the landscape through the Maggie path, the camera
easing towards the middle of team 0's units (the recording player's). The display is
`c/v4screen.c` (gcc16, built by build.rs and linked as a `.obj`): a 16-bit screen shown from three
buffers of our own through SAGA's pointer, Esc / F10 / `RAM:m2quit` to quit, `RAM:m2shot` for a
screenshot. Off the 68k it draws off screen and writes the last frame. `m2replay` is now a
library too (`load`, `step`), shared by both tools; the replay's draw log is unchanged.

First run on the V4 (cr01, 640x480, 30 s): **27.6 fps with the film in real time** (899 ticks,
never behind). Per frame: sim 5.1 ms, landscape 28.6 ms, copying the frame to the screen 2.1 ms.
Start-up: 5.8 s game set-up, 12.1 s landscape (mostly the Maggie tiles: cache them).
Landscape only so far: no units, objects or interface.

m2view now draws into three 64-byte-aligned `Frame16`s and shows them in place (no 600 KB copy
per frame): **29.7 fps** on the same run (from 27.6), same end frame.

Maggie tiles are cached on disk (`MaggieLandscape::with_cache`; `m2view --cache`, default
`DATA_DIR/m2cache`; `m2frame --cache`), one file per landscape named by an FNV-1a hash of its
texels and sizes (little-endian words, so the PC and the V4 name it the same). Pictures from
the cache are byte-identical to freshly encoded ones. V4 start-up on cr01: the tiles take 1.4 s
from the cache instead of 8.9 s; what is left is 5.2 s game set-up and 4.5 s landscape texels.

### Units on the V4 screen (2026-12-07)

m2view now draws the units: `m2replay::load` also gives the two installs, the connectors and the
scenery with its team colours (the replay's draw log is unchanged: 190,323 draws to tick 18,000
identical); m2view builds `mandrake_sprites::SpriteSet` without a GPU, drives a `UnitAnimator`
each tick (`observe`, `tick_units`) and each frame builds the client's sprite list
(`drawn_world`, `generate_unit_billboards_into`, `finish_sprites_into`). `m2soft::sprites` draws
it on the CPU: screen-aligned sprites placed as `billboard.wgsl` places them, nearest texel,
transparent texels skipped, the depth-sorted range then the overlays. Not yet: tints and
shading, translucency, media clipping, reflections, shadows, connectors, arrows.

First V4 run (cr01, 640x480, 30 s): the same 14 units as the PC frame, but **13.5 fps** (from
29.7). Per frame: sim 28.5 ms (2.2 ticks a frame, so about 13 ms a tick against 5.1 before: the
animator's `observe` and `tick_units` cost ~8 ms a tick), landscape 28.6 ms, sprites 16.4 ms for
14 sprites (so the list building, not the drawing). Start-up: the sprite set takes 18.5 s
(7,571 images, 26 MB in RGB565). All three are the next things to profile.

Profile (pcsamp, 5 kHz, the same run). Play, per ~80 ms frame: m2soft 39% (Maggie rows 14.5%,
`Frame16::clear` 5.9% = ~4.7 ms, triangle set-up 5.1%, `draw_sprites` 4.1% = ~3.3 ms for 14
sprites: its 16.16 steps are i64, which the 68k does slowly), mandrake_sim 17%, mandrake_sprites
19% (counting the B-tree code compiled for its types: most of it is `BTreeMap<u32, _>` lookups by
unit id in the animator, the idle model and the object history, several per unit per tick and
frame), allocator 2.4%, memcpy 3.1%, SipHash 2.2%. Start-up (the 17.5 s sprite-set build): 35% is
SipHash over `PaletteImageKey`, whose derived `Hash` feeds the default hasher a 256-colour palette
one `[u8; 4]` at a time on every image lookup; bitmap decoding 21%, paletted decode 6.4%, and
m2view's own RGBA-to-RGB565 conversion 8.5%. (pcsamp.py's `--last` counts back from the end of
the run whatever `--skip` says: cut a window out of the .pcs file for a middle stretch.)

First optimisations (2026-12-07), cr01 on the V4: **15.4 fps** (from 13.5).
- `Frame16::clear` in assembly (16 `move.l` a pass, cpu.md's 702 MB/s): the landscape column went
  from 28.6 to 24.7 ms.
- The sprite crate's hot maps (image dedup at start-up, the monster-id map and the `FourCC` core
  tables each frame) use `mandrake_sprites::fasthash` (32-bit FxHash mixing) instead of SipHash;
  `PaletteImageKey` hashes its palette as one run of bytes. Sprite decoding at start-up: ~17 s to
  10.4 s. PC client byte-identical (check: 2,741 tests, headless replay identical).
- Sprites through Maggie (`m2view --sprites maggie`, the default; `cpu` keeps the CPU copier):
  all 7,571 images packed in 16 DXT1 pages of 1024x1024 (8 MB against 26 MB of RGB565), each
  image on 4-texel block boundaries with a transparent texel after it, transparency in DXT1's
  three-colour mode, end points chosen among the block's own colours. One span a sprite row, point
  sampled, rows along u. The pages are cached (`m2sprites-<key>.bin` beside the tiles): the first
  V4 run spends 54 s encoding, later runs 2.8 s. The PC stand-in decodes the pages: against the CPU
  copier 2,717 pixels of the frame differ (DXT1 in shading), units otherwise the same.
- Sprites column 16.4 to 12.7 ms: what is left is building the list, not drawing it.

Unit animation (2026-12-07): m2view now times the parts. Before: per tick step 5.50 ms, animator
`observe` 7.03 ms, `tick_units` 1.50 ms; per frame `drawn_world` 5.71, billboards 3.99, sort
1.59, Maggie drawing 1.06. Two causes in `observe`:
- `read_shapes` asked `Simulation::unit_shape` for each unit, which scans every monster twice:
  units x monsters a tick. New `Simulation::unit_shapes` (read-only) does one pass.
- The animator's per-unit tables were `BTreeMap<u32, _>`, about 3 µs a lookup on the 68k.
  `mandrake_sprites::idmap::IdMap` keeps the values in a table indexed by id (ids are 16-bit
  monster identifiers) and a sorted id list, so iteration keeps the B-tree's order.
After: observe 2.37 ms, tick_units 1.02 ms; **20.5 fps** (from 15.2). PC client byte-identical
(2,745 tests, headless replay identical); the replay's draw log unchanged.

Landscape mip levels (2026-12-07): each tile now carries its 256/128/64/32 chain as
maggie.library lays it out (`GetTextureMipMapOffset`: largest first, 43,520 bytes a tile), the
smaller levels box-filtered from the RGB texels; `m2view --mip on|off`, `m2frame --mip`. On the V4
it changed nothing (m2frame, 20 frames each: 44.3/43.8 ms wide, 25.0/25.4 mid, 88.8/88.9
close-up; m2view the same to the frame), so Maggie's texture cache does not limit the landscape
here. Default off. What the landscape costs is Maggie's fill (~31 ns a pixel, ~9.4 ms a full
640x480 screen, the CPU waiting in `m2soft_mag_rows`) plus the CPU's set-up (~12 ms).

Where cr01 stands (20.3 fps, ~49 ms a frame): landscape 24.6, ticks 12.8 (step 5.2, animator
observe 2.3, tick_units 1.1 a tick), sprite list 9.3 (drawn_world 4.0, billboards 4.2, sort 1.7),
Maggie sprites 1.1. The sprite list's profile is flat: nothing above 0.6%.

memcpy and rounding (2026-12-07), cr01 20.3 to 21.0 fps (sprite list 11.3 to 9.8 ms a frame):
- The memcpy profiler (runtime built with `AMIGA_RT_CFLAGS=-DAMIGA_RT_PROFILE_MEMCPY`, now ranked
  by estimated cycles; mapped with rust.o) found no single culprit this time: ~1.5 ms a frame of
  small copies, 40-70 per sprite or unit (BillboardInstance, ViewUnit, MonsterTickSlot moved
  by value). newlib's memcpy is already a 4-long unrolled loop, so the gain is in fewer calls:
  `ViewUnit` and `DrawnObject` now derive `Copy`, so the drawn-world cache's per-frame clones are
  one bulk copy each (PC unchanged: headless replay byte-identical).
- f32/f64 floor, ceil, round and trunc reached compiler_builtins' integer versions (8 calls per
  sprite in `BillboardInstance::in_engine_view`). The runtime now has its own
  (`amiga/rust/rt/amiga_math.h`), with compiler_builtins' weakened at link time. They use fintrz
  only for normal 1 <= |x| < 2^31, because the 68080's FPU, measured with
  `amiga/tools/probes/roundtest.c` (2M values against libm, bit for bit):
  - treats denormals as zero (floor(-1e-308) gave -0);
  - is not exact for large doubles: fintrz, subtraction and compare past about 2^46 drop low
    bits (trunc(-962338977813632), already whole, gave ...634), and the toolchain's libm, which
    uses the FPU there, returns wrong floor/ceil/trunc for whole numbers past 2^52.
  Below 1 and from 2^31 up they work on the bits with integer operations. Result: identical to
  libm everywhere in the emulator (exact FPU) and everywhere below 2^31 on the V4; above it the
  V4's libm is the one that is wrong. The sim has no floats, so films are unaffected; the client's
  f64 maths near or past 2^46 would be inexact on the V4.

Far landscape option (2026-12-07): `m2view --lod CELLS`, `m2frame --lod CELLS`, default off.
`FastLandscape::with_lod` uses tiles of the largest even divisor of the Maggie texture tile up to
10 cells (10 on cr01, whose texture tiles are 30), and for each complete tile inside one texture
tile a fan: triangles from the tile's middle grid vertex to the edge vertices its own triangles
use. The map's mesh is 2x2-cell blocks with edges subdivided to match (MeshLod), so those edge
vertices are the neighbours' too: no cracks against a full tile. Tiles whose centre's clip w
passes the depth draw the fan. Off, the pictures are byte-identical to before.

| V4, m2frame (640x480, Maggie) | off | --lod 40 | --lod 25 |
|---|---|---|---|
| Wide | 43.5 ms, 2137 tris | 35.9 ms, 1574 | 27.8 ms, 890 |
| Mid | 24.8 ms, 892 | 24.5 ms, 892 | 21.8 ms, 695 |
| Close-up with horizon | 88.1 ms, 5098 | 41.9 ms, 1537 | 40.1 ms, 1419 |

m2view on cr01 (its camera is close): off 20.9 fps, 25: 23.5, 18: 25.2, 12: 26.5 (landscape 24.6
to 17.2 ms). What it costs: distant hills lose their tops (the close-up's horizon: ~200 pixels
differ by more than 24 levels); near the camera a fan would flatten the ground under the units,
whose heights come from the sim, so keep the depth well past the units in view (18 looks right
for m2view's camera).

Toward 30 fps (2026-12-07), m2view on cr01 at --lod 18: 25.2 to 26.2 fps (27.7 at --lod 12).
- FourCC ordered as one big-endian word (same order, no memcmp): sim step 5.3 to 4.9 ms a tick.
- `generate_unit_billboards_into` takes the shadow list as an Option; m2view, which draws no
  shadows yet, passes None and the monsters' shadows are not made (1.2 ms a frame). Objects'
  shadows are still computed, as they decide the objects' own lighten mode.
- Tried and dropped: passing the original's view region to cull off-screen monsters (building
  the region cost more than it saved: billboards 4.1 to 4.9 ms).
- Found: the drawn-world cache is rebuilt every frame on the V4, because at under 30 fps every
  frame has a new tick: ~3 ms a tick (unit views 1.1, monster slots 1.6).
- The landscape at lod 18 (m2frame, mid camera): ~10.5 ms of CPU work (cull, vertices, sort,
  set-up, rows) and ~10 ms of Maggie fill (265k pixels at ~38 ns). One span in flight and short
  spans (~15 pixels) leave the CPU only ~250 ns idle per span, so the two barely overlap: the
  fill is a floor at 640x480.

30 fps reached (2026-12-07): m2view on cr01 at --lod 18 runs at 30.9 fps on the V4 (26.0 without
the new culling). `drawn_world_kept` takes a filter of units; m2view keeps the units whose feet
project within twice the screen's extent, so the 54 of 68 units off screen get no drawn object and
no billboard work. Static monsters' drawn objects are now made lazily (the PC client, which passes
no filter, gets the same objects in the same order: headless output identical). Sprite list 9.9 to
5.3 ms a frame. `--cull off` keeps the old path.

Merged upstream v0.5.1 (2026-12-07). Five conflicts: the sim's mover boxing against upstream's
temporary mover for retargeting (taken from upstream, boxed); upstream's sprite-decoding changes
(palette-aware image dedup, parallel decode) applied to `mandrake-sprites/src/decode.rs`, where
that half of `sprite_manager.rs` now lives, with the threaded decode left out on m68k as in the
browser; and upstream's split of `tfl/scene.rs`. The new `rav1d` dependency needs nasm on the
PC (in the Nix shell; here unpacked from Arch's package into `~/dev/toolchains/nasm`). Checks:
both films' draw logs and end states identical to plain upstream on the PC, the battle film's
68k draw log identical to the PC's, headless pictures at ticks 300 and 3000 identical to
upstream's, 3072 tests, web build; m2view on the V4 26.5 fps at --lod 18.

## Units: moving the sprite pipeline into a shared crate (decided 2026-12-07)

The client's world-sprite list (animation, object history, world view, sprite list in the original
draw order, shadows, sprite decoding) moves out of `mandrake-client` into a new GPU-free crate,
`mandrake-sprites` (common, math, tag, sim, view; not into `mandrake-view`, which must not depend
on the sim), used by the PC client and m2view. The atlas is the only GPU tie on the path
(`atlas.frame(i)` -> `AtlasFrame`): a `SpriteFrames` trait in `mandrake_view::billboard` replaces
it; the V4 gives each frame its own id in `layer`. `image::RgbaImage` becomes a plain image type.

Stages, each leaving the PC client byte-identical:
0. `--sprite-log FILE` (headless): every world frame's billboards, order and shadows as bytes. Done.
1. `SpriteFrames` instead of `TextureAtlas` on the sprite path. Done.
2. Sprite decoding split from the GPU upload (`SpriteSet`). Done. The `image` crate stays: it
   builds and runs on the 68k.
3. New crate `mandrake-sprites` with the true leaves, media and team colours. Done. The other
   modules first listed here (shadowgen, object bounds/history, minimap visibility, interface
   state, fire classification, PassRule, finish_sprites) depend on unit animation, object sprites
   or the frame assembly, so they move with stage 4.
4. Move the rest. Done for everything the sprite set holds: drawn objects, object history and
   bounds, unit animation, shadows, visibility and blips, view choice, decoding, scenery visuals,
   particles, move markers, corpses, object sprites, local projectiles, lightning, mesh effects,
   fire classification and the drawing rules, then the set itself. `SpriteManager` holds its
   atlases as `dyn SpriteAtlas` (`SpriteFrames` + `Any`; the client's world passes downcast to
   `TextureAtlas`), and the client's `ClientSpriteManager` wraps it with the GPU builds and the
   world-view cache. About 17,000 lines moved, in eight commits, each byte-checked. Left for
   stage 5, since they make each frame's list: unit and scenery billboards, overlays, the effect
   frame builders, region view and world view (`DrawnWorldCache`).
5. `sprites_for_frame` and `after_tick` carved out of `Myth2World::prepare` and app/tick.rs.
Check per stage: `mandrake --archive ... --replay cr01 --headless --ticks 300 --screenshot X.png
--frame-fraction 0.5 --unit-draw-log U --sprite-log S`, all three byte-identical to before;
tests, clippy, the web build (nightly toolchain in ~/dev/toolchains/rust-m68k has wasm32).

## The interface: `mandrake-hud` (2026-12-08)

The in-game bars move out of the client into `mandrake-hud` (no GPU, window or thread code), in
two byte-checked stages: unit info, console, scores, game speed, the control bar's display half
and the monster evaluation; then `Hud` itself and the key-binding table's drawing. The client
keeps the GPU upload (`HudImages`) and the key names that read its controls, and calls
`mandrake_hud::hud::load_for_game` for the bar setup. Check per stage: the headless world
screenshot as before, plus `--hud --scores` (tick 900) and `--hud --key-bindings` (tick 2400)
screenshots, byte-identical.

`m2view` draws the status bar (and the control bar when shown) with that code: each bar is
converted to RGB565 when its revision changes and copied into every frame (`--hud on|off`). The
world is drawn only between the bars, as the client's view region (`Frame16::set_view`; the
screen, screenshots and the bar copy use the whole frame). On the V4, cr01 `--lod 18`: 31.5 fps
with the status bar, against 30.9 without bars and full-height drawing; the bars cost 0.45 ms a
frame.

Then the see-through parts, blended by the CPU in RGB565 with a 5-bit alpha (`overlay.rs`,
`map.rs`): the score table and the console lines (narrator subtitles from the sim's sound plays;
`--scores on` holds the table up), and the overhead map, moved whole into `mandrake-hud`
(`minimap`; the client keeps `MinimapImages`). The map reuses the tick's visibility view for its
frames and makes its blips once a tick. Fixed on the way: the screen took the view's height, so
SAGA's 640x400 mode (70 Hz, which some monitors cannot hold) instead of 640x480. V4, cr01
`--lod 18`, 60 s: 29.4 fps with console and scores (interface 1.7 ms); 25.8 fps with the map too
(interface 5.4 ms, the map 3.7 ms, plus its visibility each tick). With the bitmap scaled and
premultiplied once and drawn as runs of solid pixels: 27.5 fps (29 once the score table has
gone), the map 2.1 ms. What is left of it is mostly the bitmap rebuild every 15 ticks
(`rebuild_with` asks `is_explored` per pixel through a closure: a spike every half second; since
spread over updates, see "The map's hitch"). Narrator subtitles go by the team's visibility as in the client (with the
sound's listener; since 2026-12-19 also with `--no-sound`, without one).

### Small-block allocator (2026-12-08)

The runtime's allocations went straight to newlib's malloc, whose tree of free blocks
(`MemMap::put/alloc/free`, `Tree::fixRemove`) took about 2.5% of `m2view`'s samples. `amiga_rt.c`
now serves blocks of up to 256 bytes from free lists per 8-byte class, carved from 16 KB chunks
and kept; an 8-byte header holds the class. V4, cr01, 60 s: 27.5 to 28.1 fps (29.5 later in the
film), the sim step 4.83 to 4.47 ms a tick, setup 5.8 to 5.1 s. `m2replay` to tick 3000 on the V4
still matches the PC's (rng, checksum, 35680 draws).

Where a frame goes now (cr01, `--lod 18`): the landscape 17.8 ms, of which Maggie's fill about
10.6 (266,000 pixels, no overdraw, mipmaps make no difference) and the CPU's transform, setup
and sort the rest; the sim 8.3; sprites 5.3; the interface 3.7 (map 2.0).


### Many small things: 30 fps (2026-12-08)

Profile-led, each checked on the PC (screenshots identical) and timed on the V4 (cr01,
`--lod 18`, 60 s):

- The bars are pasted into each of the three frame buffers only when they change (80 KB a frame
  no longer copied).
- The map: its rebuild takes the explored test as a generic closure, so `is_explored` inlines
  (it was a `&dyn` call per bitmap pixel); it takes its visibility from the unit animator, which
  keeps an identical one up from the same monsters (checked equal every tick of cr01), and its
  blips from the frame's drawn world. Map 2.0 to 1.6 ms.
- The runtime's monotonic clock no longer divides 64-bit numbers (three software divides per
  `Instant::now`): it keeps the EClock value at the start of the current second and turns the
  remainder into nanoseconds with a 20.12 multiply.
- Sorting: core's sorts make every swap a memmove call through the GCC backend, so a sort of a few
  dozen ids cost thousands of cycles. `IdMap` refills from the sim's hash map unsorted and orders
  its keys with two 8-bit radix passes; `idmap::sort_by_id` (stable, same order as
  `sort_by_key`) sorts the animator's and the drawn world's unit lists.
- `Simulation::unit_shapes` sizes its per-tick map for the monster count (it grew from empty:
  about 145 element copies a tick in hashbrown resizes). Film check: cr01 and 23b1 to 18000 ticks,
  identical draw logs and `.end` files.

Result: 30.0 fps over the 60 s (31.8 later in the run). Per frame: the landscape 17.9 ms, the sim
7.2 (a tick: step 4.4, the animator's observe 1.8-2.1, tick_units 0.7), sprites 4.7, the
interface 3.0 (map 1.6).

Tried and dropped: telling Maggie the texture is 64x64 (cache-resident; wrong picture) took the
landscape from 17.9 to 17.6 ms only, so the 256 tiles' texture cache misses are not what limits
it. Remember when profiling: `pcsamp.py` reads the symbol layout from the binary it is given, so
keep a copy of the exact binary (and its `rust.o`) with each sample file; analysing an old sample
file against a rebuilt binary gives wrong names.

What is left is spread thin (no function outside the landscape kernels above 1.7%), except one
structural cost: the CPU and Maggie take turns. In `m2soft_mag_rows` about 8 ms a frame is the
CPU stalled on the span start while Maggie draws, and another 7-8 ms (vertex transform, cull and
sort, the triangle set-up at about 550 cycles a triangle, the clear) runs while Maggie is idle,
since she holds one span and the set-up of the next triangle takes far longer than the last span
of the one before. Overlapping them needs a queue of spans that the set-up code feeds Maggie from
as she finishes each one; the 68080's cycle counter (`movec $809`, readable in user mode) can tell
when she is done without stalling. That is the next big step: up to a few milliseconds a frame.

### CPU and Maggie overlap (2026-12-08)

First try, a queue of every span (16-byte entries; a pump called from the set-up and row code
starting the next one when the cycle counter said Maggie was done): the picture was identical,
but 24.2 fps against 30.0. The queue was almost always full, and its bookkeeping (emit, pump and
reserve, 22% of the samples) cost about as much per span as Maggie takes to draw one: spans
average about 15 pixels, under 50 cycles of her time. Reverted.

Kept: `m2soft_draw_run` leaves each triangle's last half pending, and the next triangle's set-up
sends one of its rows at each of ten points (`m2soft_pend_row`, a three-cycle test when nothing is
pending); the rest goes before that triangle's texture is set. Picture identical; the landscape
went from 17.9 to 17.6 ms, 30.5 fps over the 60 s (32.6 later in the run). The gain is small
because the set-up is only part of the idle time; the vertex stage, the sort and the clear still
run with Maggie idle.

### Copies and counters (2026-12-08)

`memcpy` (2.9% of a run) comes mostly from struct copies the GCC backend makes into calls:
112-byte `ViewUnit`s and `BillboardInstance`s, and the per-frame `WorldView` clone.
`drawn_world_kept_into` now refills a `WorldView` that `m2view` keeps, and the landscape sort
uses four 8-bit passes that skip a digit all keys share. 31.0 fps over the 60 s, same picture.

What is left on the sprite side is flat: the animator's per-tick observe (2.1 ms a tick) and the
drawn world's per-tick rebuild are each a dozen pieces of 0.15-0.6% (map refills, small sorts,
per-unit views for about 100 units). Per frame now: landscape 17.2 ms (Maggie busy about 10 of
it), sim 6.8, sprites 4.8, interface 3.0.

### The map's hitch (2026-12-08)

The explored overlay is rebuilt every 15 ticks, one cell lookup per pixel of the 128x128 window,
all in one frame: the slowest map update was 10.2 ms. `OverheadMap::rebuild_rows` (0 by default:
the whole rebuild at once, as before) lets `m2view` do 24 rows an update; the map changes when
the rebuild is complete. Slowest map update 3.3 ms, the average unchanged; a test checks that the
spread rebuild ends exactly as the whole one does. `m2view` now prints the slowest map update.

## Landscape budget (2026-12-08, V4, cr01 at 640x480, --lod 18)

Per frame: 266,000 pixels (one pass over the view), about 360 triangles, roughly 17,000 rows.
m2view prints the phases from the 68080's cycle counter:

| Phase | ms |
|---|---|
| frame clear | 0.75 |
| tiles (cull, vertex transforms, classify) | 2.37 |
| sort | 0.46 |
| triangles (set-up and Maggie rows) | 12.71 |

With every span forced to one pixel (a throwaway build) the triangle phase took 9.6 ms, so that
phase is close to Maggie's own drawing (about 31 ns a pixel plus a fixed cost per span) plus
the set-up that does not overlap it. A faster row loop barely moved it: the CPU waits at each
span start. What is left to gain: more of the set-up hidden behind Maggie, and the tile phase
before the first span.

The clear is skipped when `FastLandscape::covers_view` proves the landscape fills the view
(every frame of both test films). `m2view --cover-check` clears to magenta and counts what the
landscape leaves undrawn, after flushing Maggie's span tail: none on the PC; on the V4 one
3-pixel run at the top of the view in one frame of about 3,000, a crack in the 68k's
fixed-point edges in the far landscape, which now keeps the buffer's earlier pixels instead of
black. The maps' meshes have holes (blocks of cells no triangle covers, probably water), so the
test refuses any view over one. Maggie alone needs
about 9-10 ms a frame at this resolution, and the sim, sprites and interface (about 13 ms) do not
overlap it, so 60 fps would need that CPU work to run while Maggie draws.

## 3D models (2026-12-09)

The map's model markers (houses, walls, bridges) draw on the V4. `mandrake-view` now builds a
model's vertices, indices and surface groups (`build_model_geometry`, the body of the GPU
renderer's builder, which calls it); the model keys, archives and marker placement moved from the
client to `mandrake-sprites::models`. Models come from the same tag archives the client opens,
including "international small install" and "medium install" (without them 27 of Willow Creek's
28 markers were missing). Their bitmaps are packed into 1024 pages like the sprites' and cached.

`m2soft::models::ModelScene` draws them after the landscape and before the sprites:

- a sphere test against the frustum per instance, then each vertex transformed and projected once;
- the original's face rule (`EngineSurface::faces`: the surface plane against the eye in geometry
  space, two-sided surfaces always), not screen winding;
- triangles walked by the CPU, spans drawn by Maggie with depth test and write (mode 6); depth is
  `65535 * (1 - w_near / w)`, linear in screen space, from the nearest visible model;
- the sprites are tested against that depth inside the rows the models cover (mode `0x000E`, test
  without write), so a unit behind a house is hidden;
- the depth buffer is cleared only where last frame's spans wrote it.

Not drawn yet: translucent and category-2 surfaces, animated markers, models the sim moves, the
models' shadows and tints, the landscape hiding a model behind a hill, and scenery (fences,
stumps), which the client shows from the scenery tags.

Willow Creek on the V4, 343 triangles and about 3,400 spans a frame: models first cost 73 ms a
frame. Profiling showed the time in the CPU's set-up, not Maggie (the same with every span start
removed). What brought it to 18.5 ms:

| Change | models ms |
|---|---|
| first version (float edge walker, plane per span) | 73 |
| incremental edges, unchecked float-to-int on clamped values | 39 |
| rows in 16.16 integers (planes started at the top corner, so the values fit) | 26 |
| screen position per vertex instead of per corner; depth cleared only where written | 22 |
| vertex transform written out | 18.5 |

Of the 18.5 ms: transform 5.5, triangles 12 (set-up about 1,300 cycles a triangle, rows about
110 cycles each). Willow Creek runs at 12.6 fps, mostly the sim (31 ms a frame there); cr01 is
unchanged at 30.4 fps. First load of a map's models: 12-23 s, then 1.7 s from the cache.

## Menu music and narration (2026-12-09)

The client's `MenuSound` moved to `mandrake_hud::menu_sound`, over a small `MenuAudio` trait
(the shared mixer on the PC, unchanged; an Arne voice on the V4). `m2view --menu` plays the
menus' music, the briefings' narration and the post-game loops; `--no-sound` turns them off.
At the device's own rate a sound is no longer resampled (Arne plays 22,050 Hz as it is), which
halved the load: the main menu's music starts after 1.2 s and a briefing's narration after
1.8 s on the V4, the menu waiting meanwhile (mostly IMA4 decoding of the whole track; decoding
it in pieces would hide that).

Cutscenes: the Loki Linux CD's are MPEG-1 video with MP2 sound, which no Mandrake decoder reads.
The Windows CD (here from the Total Codex set) has the same films as Smacker (`cutscenes/*.smk`,
640x264 at 15 fps, 22 kHz stereo), which `mandrake-smacker` reads. Copy them to
`DATA_DIR/cutscenes/` (lower-case names). `m2view --cutscene NAME` plays one; the menus play them
when the session asks (`cutscene.rs`). On the V4: decode 34-37 ms, palette conversion 11 ms a frame
of a 66 ms budget; 252 of 273 frames of 01 shown, 329 of 332 of 04 (a frame already a frame late is
decoded but not shown). The film's sound plays on the last of the game's 8 sound channels.

## Campaign progress (2026-12-09)

`m2view --menu` reads the player's progress at start and writes it when the session asks
(`Request::SaveProgress`), in the client's text format, to `--progress FILE` or by default
`m2cache/progress.txt` beside the tile cache (never the game's own folders). With no file yet,
the original game's `preferences/game 2` is imported, read only. The save goes through a
temporary file and a rename. AmigaDOS `Rename()` refuses an existing target, so the runtime's
rename (`amiga_rt.c`) now deletes the target and retries, as `std::fs::rename` promises.

## Films and saved games in the menus (2026-12-09)

Entering the main menu lists `recordings/` and `saved games/` (`mandrake_session::films` and
`saves`, as the client) and tells the session whether the intro film is there, so Saved Films and
Replay Intro work. Choosing a film replays it in `m2view`; delete and rename work. Loading a saved
game is not supported yet: it needs the menus to stay alive through play (next step).
`--menu-click X,Y` makes the scripted demo's first click somewhere other than New Game.

## Campaigns across levels (2026-12-09)

The menus' session now lives across levels (`menu::Menus`). When the session loads a level,
`m2view` plays it with the campaign's start options, surviving veterans and permanent rankings
(`m2replay::Carried`, as the client's `solo_simulation`). When the level ends (the client's
`EndStage::Over`), it prints the carnage report and gives the session `MapOver` with the report
and the veterans, so the debriefing, the progress save, the next briefing and the next level
follow. The client's `carnage_report` moved to `mandrake-hud` for this; the client keeps its
stdout printing. `--win-after S` (testing) wins a level after S seconds as a map's victory action
does: on the PC, l1 was won, debriefed and followed by cr01 with 61 veterans.

**The stack (2026-12-09).** The first campaign runs on the V4 crashed or hung it while the first
mission loaded, after cutscene 01. The cutscene was a red herring: every m2view run had only the
shell's 128 KB stack. libnix, unlike newlib, ignores `__stack` unless its swapstack module is
linked, and the default archive has none. The sim's map load used all 128 KB and wrote below the
stack; what that hit depended on the heap's layout, so the crash came and went with what ran
before. `--log` now records free memory and how much of the stack was never touched (the runtime
fills it with a pattern at start): 0 KB once the game was loaded, before the fix.
The link step now renames Rust's `main` to `__amiga_rust_main`, and amiga_rt.c's `main` runs it on
a 2 MB stack of its own (`StackSwap`); `exit` and `abort` swap back and free it first. Every
program built with this toolchain gets this. Deepest use since: 137 KB. With it, the headless
campaign played l1, cr01, le3e, cutscene 04, thkm and ink3 on the V4 without a fault.

Two checks along the way, kept: `--cutscene NAME --menu-headless` prints a checksum of every
decoded frame (pixels, palette, sound). Films 01 and 04 decode identically on the 68k and the PC.
The emulator (volamos) cannot run a level's game loop at all (an unhandled Line-A call once
play starts), so it is no help past loading.

**Open: memory across levels.** Free memory at each level's start fell by 8-15 MB a level
(337, 321, 312, 306, 295, 286, 275 MB) and the largest free block from 321 to 93 MB. All of it
comes back at exit, so something is kept between levels inside the process. A long campaign
could run out; this is next.

**Memory across levels, fixed (2026-12-09).** The allocator now counts its live bytes, and `--log`
prints them with a "level freed" step after each level. Each level gave back everything it took;
the growth was in the menus: `mandrake-dialogs`' `Resources` keeps every decoded `.256` picture,
so each level's briefing and debriefing art (5-12 MB) stayed for good. `Resources::forget_art`
(`EngineDialogs::forget_art`) empties those caches, and m2view calls it when a level starts; the
menus decode their art again when next shown. Over seven levels on the V4, free memory at each
start now stays at 330-345 MB (it fell from 337 to 275 MB before) and the live heap at 3.5-14 MB.
Still open: the largest free block shrinks (327, 182, 144, 93 MB over seven levels), which is
fragmentation rather than loss, and far above any single allocation a level makes.

## The pause menu and dialogs over the game (2026-12-10)

A level started from the menus now keeps the menus' session (`run(o, Some(&mut menus))`), as the
client's `ClientApp::render_frame` does with its front end. Esc sends `Action::OpenPause`; while a
dialog is open (`Screen::Playing { overlay: Some(_) }`) the keys and the pointer go to it
(`Menus::overlay_frame`), and its layers (`InterfacePicture::Layers`) are drawn over the game frame
after the bars (`Menus::draw_overlay`). The layers are converted to RGB565 once per revision of the
dialogs, then copied each frame: 4.0 ms a frame on the V4 for the interface with the pause menu
open, against 23.8 ms converting every frame. A buffer the dialog drew over gets its bars again
(`Bars::forget`).

The session's requests during play: `SetPaused` stops the sim (no ticks; the clock restarts from
the moment of resuming); `DropGame` (Quit, Restart Level) ends the level, and the requests after it
(the restarted level's `LoadGame`) are kept for the menus (`Menus::pending`). `ListSaves` and
`ListFilms` are answered as in the menus. Not yet: Save Game and quicksave (the client writes the
film so far), loading a saved game, and the hints button on the bar.

This also brings the mission objectives dialog the original shows at a level's start (the
session's hints overlay), which m2view had skipped; the game waits under it until OK, as in the
original. `--menu-demo` presses Return on such a dialog every 2 s; `--pause-at S` opens the pause
menu S seconds into the first level and `--pause-click X,Y` clicks it 2 s later. Tested on the PC:
Restart Level (left at tick 88, l1 again) and Quit (back to the main menu). On the V4 the pause
menu's picture matches the PC's.

## Saving and restoring games (2026-12-10)

A saved game is the game's film so far, as in the original: m2view keeps one as the client's
`app/recording.rs` does (`save.rs` `LiveRec`): the solo game's start (`NewGameData::solo`, with the
sim's seed and option flags once the map is set up, and the veterans carried in) and the player's
commands, which the sim collects in `recorded_commands`. Save Game, Quicksave and the autosave at a
new level's start write it with a header (the observer, the console's lines) and a 160x120
snapshot of the world view into the game's `saved games` folder, through the session's
`write_save`. The header and the snapshot's scaling are the client's, moved to
`mandrake-hud::snapshot` and used by both.

Restoring (`--restore FILE`, Open Saved Game, Revert to Last Save) sets the save up as a film
(`m2replay::load_saved`), replays it to its end and hands the game to the player
(`m2replay::restore`, the client's `restore_step` and `finish_restore`), then puts the camera where
the save's observer was. Its film carries on from the save's commands, so saving again works.

Checked: a game saved on the V4 at tick 530 and restored on the V4 and on the PC reaches the same
random seed at tick 600 as the original game did (`--seed-at 600`: 0xc464c6df in all three); the
same on the PC alone at tick 400. Revert to Last Save goes through the menus and restores. The
snapshot in the save is the world view.

Restoring replays the whole film: 531 ticks took 4.8 s on the V4 (9 ms a tick, the sim without
drawing), so a save 20 minutes into a level would take about 5 minutes to restore. Not yet:
saving during a network game.

Since 2026-12-19:
- **Restore progress**: a restore from the menus (Open Saved Game, Revert to Last Save) replays in
  100 ms slices (`m2replay::Restore`, the client's `restore_step`) on a screen of its own, which
  shows the session's "Restoring "NAME"" dialog and its bar (`Menus::restoring_frame`, the
  session's `GameEvent::Restoring`) until the game is handed over (`Menus::restored`: `Loaded`).
  On the V4, a revert to tick 172 replayed in 2.5 s with the bar moving; play went on after it.
  `--restore FILE` from the command line still replays in one go.
- **Quicksave key**: the controls' Quicksave binding (F5; F12 does not exist on the Amiga), not
  with Shift or Ctrl, as the client. Quicksave and the autosave print "Quicksave created." /
  "Autosave created." on the console once written, as the client.
- Seen once (2026-12-19), not again on the next run: entering l1 from the menus on the V4
  panicked in `FastLandscape`'s check that every triangle's vertices exist. The same level
  played with `--play village` ran. Perhaps related to the intermittent start-up hang.

## Maggie's span tails across levels and programs (2026-12-20)

Likely cause of the intermittent start-up hang and of the landscape panic above (neither seen
since; the hang was too rare to prove it gone). Maggie keeps the last 8 bytes of a colour or depth
span until a later span starts, then writes them where that span was going. m2view's "leaked"
sinks for those tails came from newlib's malloc, which frees everything at exit, so the next Maggie
program's first span wrote a stale tail into memory that might hold its own code or data. And the
depth stream's tail was never flushed at all: freeing a level's depth buffer left it pointing
into freed memory, for the next level's first model span to deliver.

- The sink is now a 256-byte exec block that is never freed (`__amiga_rt_maggie_sink`, 256 bytes a
  run), in slots: the landscape, the sprites, and the flush each have their own.
- `m2soft::maggie::flush_tails` delivers both tails into the sink (a depth-writing span, then a
  colour span). m2view's `MaggieTails` guard runs it before a level's buffers are freed, and the
  sink's first use registers it with `atexit` for every program that draws with Maggie.
- **One sink shared by the landscape and the sprites hung the V4 in the first frame's sprites,
  every run** (three runs, two after a cold reboot; the same with the atexit part left out).
  Separate slots run whatever their alignment. Why is not known; a probe could find out.
- Checked: 20 varied start-ups (cr01 and 23b1 films, 22da and village played) after a cold reboot,
  all exited; the old build had run 30 identical start-ups too, so this shows nothing broken
  rather than the hang fixed.
- The step log (`--log`) now starts at the top of `main` and records the sink's address.

## Scenery (2026-12-10)

`m2view` draws the map's scenery as the PC client does: trees, stumps, posts and debris as sprites,
and the connector strips between them (fence rails, ropes). The client's scenery billboard code
moved into `mandrake-sprites::scenery_billboards`; the client re-exports it (frames identical).

- Static scenery is built once (1682 billboards on Willow Creek, 213 ms on the V4) and rebuilt when
  `SceneryObjects::follow` reports a change (scenery broken or deleted). Animated scenery is made
  each frame. `--scenery off` turns both off.
- Connector strips are vertical quads in the world, drawn by `m2soft::sprites::connector` as two
  affine triangles (one Maggie span a row, u and v stepping), depth-tested against the models.
- Only scenery near the screen is listed: every listed sprite is sorted and placed in the
  engine's view, drawn or not. A sprite stands up from its position, so the margin is wider
  below the screen than above. Against culling off, 101 pixels differed outside the minimap
  (a unit's animation frame).
- `SceneryObjects::objects` is now an array indexed by marker instead of a B-tree: `follow` looks
  up every scenery object each tick, and the B-tree search was 5.7% of the V4's time.
- Cost on the V4, Willow Creek, `--seed 7`: 13.2 fps without scenery, 10.1 with. Per frame
  billboards +2.8 ms, sort +1.3 ms, drawing +3.7 ms; per tick `follow` about 2 ms (it builds a
  view of every scenery object to compare). For the profiling pass: only compare objects the sim
  changed. cr01 is unchanged at 30.3 fps.
- `--seed N` fixes the `--play` game's seed, to compare runs.

## Model extras (2026-12-10)

Counted over the 26 campaign maps (placed triangles): see-through model surfaces total 44
triangles; category-2 surfaces (lying on the landscape) appear on six maps (150-207 each);
animated model markers on most maps (1-4 each: windmills, gates, the sim's moving models).

- **Animated models**: `m2view` loads every frame's model of each animated marker
  (`models::Animated`) and each tick shows the frame the sim's animation is on, or hides it when
  the sim deleted it or it shows no model (as the client's `follow_sim_model_animations`).
  `ModelScene::set_mesh` swaps or hides an instance. While the game is stopped the last frame
  stays (the client plays them on). `animation_marker` and `frame_permutation` moved from the
  client into `mandrake_sprites::models`.
- **Scenery shadows**: the static scenery's shadows (1233 on Willow Creek) are painted into the
  landscape texels at load, as the client does; the Maggie tile cache is keyed by the texels, so
  it picks them up. +1.4 s of load on the V4 (landscape 4.2 → 5.6 s).
- **Category-2 surfaces** are drawn before the landscape without writing depth, so in the client
  they only show where the water is translucent. `m2view` has no translucent water yet, so they
  wait for water.
- Not yet: animated models' own shadow maps on the ground, animated materials, see-through
  surfaces.
- **Found**: the PC client draws cr01 much darker, with fog and rain; `m2view` draws it as day.
  The darkness is Mandrake's optional `[lighting]` (the original look, `--lighting off`, has none);
  the fog and rain are the original's. Rain: see "Weather". Fog: still to do.
- `--look X,Y` starts the camera's observer over an engine point (the view looks about 25 cells
  ahead of it).

## Weather (2026-12-10)

- **Rain and snow**: the client's particle field (`load_particle_field`, `update_particle_field`,
  `particle_billboards`, moved into `mandrake_sprites::effects`), fed the observer's point each
  tick and listed from the engine's view region each frame. `--weather on|off` (default on).
  Of the campaign, cr01 has it.
- **World quads in `m2soft`**: the rain drops are velocity quads (streaks along their motion).
  The connector strip drawer became `world_quad`, which draws connector strips, velocity quads
  and world quads as two affine triangles through Maggie, depth-tested against the models.
  The triangle walk is now integer (16.16 edges, u and v per row), and on the 68k Maggie path a
  row is only its addresses, u, v and length.
- **`mandrake-view`**: `RegionView::view_coords` rebuilt the view's rotation from floats on every
  call (once per particle); the particle pass now takes `RegionView::integers()` once, and
  `ViewIntegers::view_coords` is written out without array `map`s (several times the arithmetic's
  cost on the 68k). Same numbers; the PC client's pictures are identical.
- **Cost on the V4, cr01 film**: 30.8 fps without rain, 12.5 with (it was 6.7 at first).
  Per frame: the engine's view region ~16 ms (`clip_word` for every vertex in view), the particle
  pass and billboards ~8 ms, drawing ~425 drop triangles 13 ms (about 30 µs each: float set-up
  in `world_quad` and `affine_triangle`; rows average 2 pixels). The particle field's update adds
  about 3.5 ms a tick. All for the profiling pass. A cheaper cell box around the view was tried:
  the engine's region is a trapezoid of ~865 cells and the box was 2-3 times that and missed a few.
- **Fog** (cr01 only in the campaign, density from `landscape_shading.fog`): done, see "Fog".

## The fade at a mission's end (2026-12-10)

- `m2view` drives the client's `MapEnd` (`mandrake-hud::carnage_report`): the picture fades to
  black over the engine's last 60 ticks after the game ends, black is held 2 s, then the report
  and the menus, as the client's `finish_map`. Before, the level ended the moment the engine said
  so. On Willow Creek won at tick 89 (`--win-after 3`), the fade ran over ticks 329-389.
- The darkening is a CPU pass over the frame (`fade_to_black`, RGB565 scaled per pixel), about
  7.5 ms a frame on the V4, only during the fade and the hold; the bars are repainted after it.
- **Fixed a slowdown from the weather commit**: m2view built the engine's view region every frame
  in `--play` games even without weather (an `if let (a, b)` evaluates both before matching), 22 ms
  a frame on Willow Creek (12.8 → 7.9 fps without scenery). The region is now built only when the
  particle field has particles.

## Profiling pass (2026-12-10)

Willow Creek, `--play village --seed 7`, 30 s on the V4 (CoffinOS, one boot): 8.8 → 11.0 fps.

- **Scenery changes**: `SceneryObjects::follow_world` compares the engine's scenery fields in place
  and builds a `SceneryObject` only for one that changed or is a flag (the client's four callers
  and m2view use it; same result as `follow` of `scenery_view`). tick_units 2.84 → 1.83 ms a tick.
- **Static scenery on screen**: `SceneryBlocks` in m2view groups the static sprites into 24-cell
  blocks with a box around their positions; each frame a block wholly inside or wholly outside one
  of the screen test's five half-spaces settles all its sprites, and only edge blocks test each
  sprite. Checked on the PC against the per-sprite test over 4,000 frames of a moving camera on two
  maps: no difference. ~700 tests a frame instead of 1,682 on Willow Creek.
- **Models**: the back-face test runs before the transform, and only the corners of triangles
  facing the eye are transformed (model corners are not shared). Transform 5.4 → 3.35 ms a frame;
  the same triangles are drawn in the same order.
- **Where Willow Creek's time is now**: a tick costs ~13.9 ms (the game's step 9.8, animation 2.2,
  unit updates 1.8), so 30 ticks a second use ~42% of the machine before any drawing. A frame:
  landscape 18.7 ms, models 15.8 (11.4 of it the triangles: ~3,260 spans, ~3.5 µs each, of which
  Maggie's z-tested fill is perhaps 1), billboards 5.9, interface 2.9.

- **Model rows in assembly** (`m2soft_z_rows`): the affine rows of a model triangle, with depth,
  the dirty-range marking and Maggie's register writes, as the landscape's `m2soft_mag_rows`;
  the deltas are set once per triangle. Triangles 11.4 → 10.5 ms a frame: the rest is Maggie's
  z-tested fill and the float set-up per triangle, not the row loop. Two V4 runs of the same
  build differ by as many house pixels (~700) as the old and new builds do.
- **The sim's crates as one code-generation unit each** (`env.sh`, `AMIGA_ONE_UNIT`): the game
  step 9.85 → 8.78 ms a tick on the V4, Willow Creek 11.2 → 11.6 fps; the test film's draws are
  identical for 2,000 ticks in volamos. Wider use miscompiled twice (`rust/bugs/codegen-units-1.md`).
- Tried (2026-12-11), reverted: rebuilding the flight terrains' corners only where they differ,
  one shared model grid and reusing the cell copy's vectors (take_cells_change). Correct (unit test),
  but a game tick on Willow Creek went from 8.8 to 9.4-9.6 ms on the V4, in two rewrites (A/B on the
  same boot, repeated). Cause not found; the patch is kept outside the tree. The rebuild averages
  about 1 ms a tick there (the windmill changes cells about every 5 ticks).
- **Scenery change counter** (`EngineWorld::scenery_changes`, bumped wherever the sim changes how
  a scenery object is drawn; read only by clients): `SceneryObjects::follow_world` compares all
  1,682 objects only when it moved, else just the flags. On the V4 (Willow Creek, same boot, two
  runs each): `tick_units` 1.83 → 0.67 ms a tick, 11.8 → 12.5 fps.
- **Model triangle set-up in assembly** (`m2soft_model_setup`, reference `model_setup_ref`, both
  feeding `Spans::int_rows`): 19.8 → 6.9 µs a triangle in `modtest` on the V4 (20,000 random
  triangles: same statuses and rows as the reference; edges within 0.003 px, texture within
  0.03 texel). Willow Creek: triangles 10.5 → 8.3 ms a frame, 12.5 → 13.1 fps. Only 5 of 342
  model triangles a frame still take the float walker. The rest of the 8.3 ms is mostly waiting
  for Maggie's z-tested spans.
- **Tried and dropped: overlapping model set-up with Maggie.** Holding back each triangle's last
  half and issuing its rows one at a time from inside `m2soft_model_setup` (as the landscape's
  `m2soft_pend_row` does) made Willow Creek slower on the same boot: triangles 8.34 → 9.28 ms,
  13.1 → 12.9 fps. Model spans are a few pixels, so Maggie is idle again long before the next
  set-up ends; there is nothing to hide, and the per-row call is pure cost. (Also seen: with
  spans back to back, 9 of 307,200 edge pixels in the test draw went to the later triangle where
  two depths were nearly equal.) The landscape gains from it because its spans are long.
- **Model corner transform in assembly** (`m2soft_model_xform`, reference `model_xform_ref`): the
  back-face test, the 4x4 multiply and the projection for each instance's triangles, with the
  four rows interleaved and the float tests done on the bits. `modtest` on the V4: identical
  output to the reference over 40,000 random triangles (with and without corners behind the
  eye), 4.50 → 2.30 µs a triangle. Willow Creek, same boot: transform 3.37 → 1.68 ms a frame,
  13.0 → 13.3 fps. (`Surface` is 18 bytes on the 68k: f32 is 2-byte aligned there.)
- **Model triangle rows in assembly** (`m2soft_model_rows`): the per-triangle Rust between the
  set-up and `m2soft_z_rows` (walker state, Maggie's deltas, the two halves) is one assembly
  call, and `Spans` keeps the set-up struct and the image's place between triangles instead of
  building them for each. Willow Creek, same boot, two runs each: models 11.11 → 10.75 ms a
  frame (triangles 8.41 → 7.93), but billboards 5.47 → 6.07 ms and the transform 1.68 → 1.79,
  so 13.3 → 13.2 fps: no net gain. Maggie has one span in flight, so it can't be the billboards
  waiting on it; most likely code placement (the cache). Kept, as it is less work. The test draw
  (`modtest`) differs from the old build in 5 of 307,200 pixels, all on texel edges; the old Rust
  loop with the new set-up caching differs from both (4 and 1 pixels) although its integer
  arithmetic is the same, so those pixels follow Maggie's timing, not the code.
- **Terrain rebuilds** (`Simulation::take_cells_change`): every cell change (Willow Creek's
  animated models, about one tick in five) re-copies every cell's height and flags into the
  flight terrains, ~1 ms a copy, ~1.7 ms a frame on average. The loop is already tight (memory
  bound); copying only the changed cells would need care, since other code edits those
  corners between rebuilds and the full copy resets them. Left for a sim change with a film
  check.

## Deep profile (2026-12-11, commit 96133a2)

Four scenes on the V4, 30 s each under `pcsamp` (2 kHz, last 20 s analysed), split by area with
`tools/pcsareas.py` (which also counts the CPU's waits for Maggie), plus a `memcpy` caller
profile and a code-placement check. Numbers are shares of CPU time; the simulation runs 30 ticks
a second whatever the frame rate, so it is a fixed cost per second.

| | Willow Creek (`--play village`) | cr01 film, rain | cr01, `--weather off` | 23b1 film |
|---|---|---|---|---|
| fps | 12.9 | 11.6 | 29.4 | 23.1 |
| simulation | 20% | 9% | 9% | 20% |
| animator and sprite list (client) | 14% | 22% | 14% | 18% |
| landscape, CPU side | 19% | 14% | 35% | 18% |
| Maggie waits | 5% | 7% | 17% | 11% |
| models | 12% | 0% | 0% | 0% |
| rain-only code (view-region clipping, quads, particles) | - | ~42% | - | - |
| memcpy / memset / memcmp | 7% | 7% | 5% | 9% |
| outside the program (timer.device, interrupts, idle) | 9% | 8% | 9% | 9% |

Findings:
- **The CPU is the limit almost everywhere.** Maggie waits are 5-17%; even with rain off in cr01
  (the heaviest landscape) the landscape's CPU side is twice its waits. The landscape triangle
  phase (13.3 ms for 275,000 pixels, 48 ns a pixel) keeps Maggie busy most of the time, though:
  at Maggie's 31 ns a pixel the floor is ~8.5 ms, so ~4.8 ms is texture-cache misses and span
  overhead. Measure with `--mip` and smaller tiles before changing it.
- **Rain costs 416 ms of CPU a second** (42%): `world_quad` 73 ms, the view-region test of
  each drop (`ViewIntegers::clip_word`, `build_view_region`, `engine_view_region` closures)
  ~120 ms, `ParticleField::surfaces` 37 ms, `[T; N]::map` closures ~60 ms, memcpy 20 ms.
- **Simulation**: ~240 ms a second in Willow Creek and 23b1, flat. Largest: projectile flight in
  23b1 (`update_projectile_flight` 38 ms/s, `move_object` 13, `FlightProjectile::update` 9),
  the terrain copies in Willow Creek (`FlightTerrain::with_heights` + `with_cell_flags` 23 ms/s),
  `update_monster` 13-18, `fill_objects_in_box` 15, `new_path` 14. Changes need a film check.
- **Small array helpers aren't inlined**: `[T; N]::map` and `try_map` closures appear as
  functions of their own (`core::array::drain::Drain ... call_mut`), most in mandrake-view and
  mandrake-sprites, which are built with several code-generation units (one unit misplaced
  scenery, `rust/bugs/codegen-units-1.md`).
- **The clock**: `Instant::now()` goes through timer.device's `ReadEClock` (interrupts off, CIA
  reads over the chip bus): ~3% of all time, from m2view's own timing. The CCC cycle counter
  (99.2 MHz, `cycle_count()`) would do.
- **Scenery block culling** (`SceneryBlocks::states`): 8 projected corners and 40 float
  compares a block every frame, 14.5 ms/s in Willow Creek and 29 ms/s in 23b1; a box-against-
  planes test needs one centre and extent per plane.
- **Hashing**: SipHash (`RandomState::hash_one`) for u32 and FourCC keys in the animator's maps,
  3.5-10 ms/s.
- **memcpy** is libc's unrolled long-word copy and its samples sit in the loop: the cost is the
  volume (per-tick 60-112-byte struct copies in the sprite code, 86 KB terrain copies, marker
  snapshots), not calls. A 68080 copy would save perhaps a third of it.
- **Code placement is not a source of noise**: Willow Creek with 48 bytes of padding moved every
  phase by 0.1 ms or less, and repeated runs agree within 0.1 fps. The billboards phase's
  5.47 → 6.07 ms after the model rows commit is therefore not code placement (maybe data
  placement); not explained.

## Clock and block culling (2026-12-12)

- **Clock**: `Instant::now()` cost about 1450 cycles (timer.device `ReadEClock`, measured with a
  probe). The runtime now extrapolates from the 68080's CCC cycle counter (2 cycles to read; it
  keeps counting while the CPU idles; 99.31 MHz on this V4SA) and reads EClock again every quarter
  second of cycles, recalibrating the rate from each interval. Other CPUs (the emulator's 68020)
  keep the EClock path (`AttnFlags` bit 10). CCC wraps after ~43 s: a clock not read for that long
  gives one short reading, corrected at the next resync; the time never goes backwards.
- **Scenery blocks**: each block's box is tested against the five clip half-spaces as planes
  (centre distance against the box's extent along the normal) instead of projecting 8 corners.
- Same boot, two runs each (identical both times):

| Scene | Before | After |
|---|---|---|
| Willow Creek (`--play village --seed 7`) | 13.3 fps | 14.0 fps |
| cr01, `--weather off` | 30.2 fps | 32.5 fps |
| 23b1 | 23.9 fps | 26.5 fps |

  Willow Creek per frame: billboards 5.97 -> 4.68 ms, sort 2.29 -> 1.80 ms, drawn_world 2.46 ->
  2.29 ms (the phase timers themselves read the clock).
- The usage line in m2view was missing `--weather`; the film is a positional argument.

## Rain (2026-12-12)

cr01 with rain, same boot: 12.6 fps before (after the clock change), 14.3 with the first three
changes below, 15.3 with the quad walker. Per frame: sprite list 25.2 -> 18.9 ms, sprite drawing
13.5 -> 8.9 ms.

- `mandrake_view::f32_to_i32`: `as i32` with the range check on the float's bits. The saturating
  cast compiles to float compares and branches (~15 cycles each on the 68080); `clip_word` made
  five a vertex. Exact for every input (test: 100,000 random bit patterns plus the edges). Used in
  `ViewIntegers::view_coords`, `screen_point_and_depth` and the particles' screen rectangle.
- Array `map` closures written out in `ParticleField::surfaces`, `ParticleSprites::instances`,
  `VelocityQuad::instance` and `world_quad` (not inlined on the 68k). `world_quad`'s velocity
  corners are added in clip space (the view axes' images precomputed once a frame).
- `world_quad` on Maggie draws a quad as one polygon (`QuadWalk`): one span a row, not the two
  triangles' two. Streaks are about two pixels wide, so the rows are the cost. Tested on the PC
  against a scanline reference (2000 random parallelograms).
- **Possible compiler bug**: the first version of the walker, with its edge chains stepped by
  closures (`let advance = |ch: &mut Chain, step, y| ...` capturing other closures), drew no rain
  at all on the V4, and the frame's sprite-list phase (unchanged code) went from 21 to 39 ms,
  reproducibly. The same logic as methods on a struct works. Not reduced to a test case.
- Left: the view region (`clip_word`, the mesh vertex and region closures) is still ~13% of the
  CPU with rain; the particles' list ~5%.

Second pass, same day: cr01 with rain 15.4 -> 16.9 fps (two runs each, same boot; sprite list
18.65 -> 13.85 ms a frame).

- **View region**: `engine_view_region` does `build_view_region`'s test for each vertex in one
  closure (no chain of `dyn` calls; integer world points through `ViewIntegers::clip_word_i`, no
  float round trip; `final_spans` generic so it can inline). 10.7% -> 5.8% of the CPU, 2.7 ms a
  frame. Checked on the V4 against the old function every frame of a 30 s run: 0 of 428 regions
  differed. Test: `clip_word_i` equals `clip_word` on 100,000 random points.
- **memcpy** (profiled with `AMIGA_RT_PROFILE_MEMCPY`): each raindrop's 112-byte
  `BillboardInstance` was copied about 16 times a frame. m2view now filters the scenery and
  particle lists with `retain` and `append`s them (an `extend` over a filter cost five copies a
  drop), and `QuadWalk` is filled in place (`start`) instead of returned as an `Option` (two
  132-byte copies a quad).
- Shared code, in place: `BillboardInstance::place_in_engine_view` and `apply_shade`,
  `VelocityQuad::apply`, `ParticleSprites::instances` finishing each instance in its list, and
  the sprite-pass sort copying each instance once (`extend_from_slice` of one). PC client
  byte-identical (cr01 screenshot, unit draw log and sprite log at ticks 300 and 900). V4: sort
  1.85 -> 1.46 ms a frame, 16.9 -> 17.0 fps (two runs each).
- Left: the region test itself (5.8%); `ParticleField::surfaces` (4.9%).

Tried (2026-12-12), reverted: rain streaks drawn by the CPU instead of Maggie (`--rain-draw cpu`):
decoded once from the pages, nearest texel, depth-tested, blended by the tint's alpha as the PC,
Maggie flushed before each streak that followed Maggie work. cr01 with rain, two runs each, same
boot: 17.1 fps with Maggie, 15.3 with the CPU (sprite drawing 8.5 -> 13.7 ms a frame). The
streaks' quads are mostly transparent texels, which Maggie skips for nothing and the CPU loop
visits one by one (10.6% of the CPU in that loop). The screenshots look the same: near drops are
almost opaque on the PC too (their alpha is the distance fade), so blending buys little for rain.

## Rain for the V4, not the PC's method (2026-12-13)

cr01 with rain, two runs each, same boot: 16.9 fps with the client's method (`--rain-draw
maggie`), **26.1** with the V4's (the default); dry 32.3. Sprite phase 26.2 -> 11.0 ms a frame.

The client lists drops through its view region, turns each into a 112-byte sprite record, sorts
them with the sprites and draws a textured quad through Maggie: hundreds of quads about two pixels
wide, so Maggie spent its time on one-pixel spans and the CPU on the region and the records. Now:

- **Finding the drops** (`ParticleField::screen_streaks`, shared, no region): the field's tile is
  repeated over the map within the fade distance, each repeat culled as a sphere, then each drop
  by the original's own test (its image's upright rectangle inside the view). What doesn't depend
  on the tile is done once per particle (the position between ticks, the image, the direction, the
  offset in view coordinates: the view transform is linear), so a drop costs three additions
  before its first test. The rectangle test is in integers (multiplied through by the depth):
  most drops end there, and float compares cost ~15 cycles each.
- **Which drops**: diffed against the client's list for whole frames on the PC. Matched only
  after three fixes: drops are positioned with the sprites' camera matrix (the region view's
  centre is the objects' one, ~20 px off); the original's rectangle test, much wider than the
  streak (its 32x8 image lies flat); and a drop below the ground is left out (the field falls to
  a fixed floor, so on high ground most drops are inside the hill, where the PC's depth test hides
  them). The result is the client's list less those, give or take a few at the edges. The ground
  under the drop must be on the screen (the region's rule, per drop).
- **Drawing** (`m2soft::rain`, after Maggie's sprites, as the PC's pre-render layer is drawn
  last): a short line from the image's left end to its right, the colour and coverage of each
  image column (averaged over the solid rows), as wide as the solid rows project, blended (the
  distance fade and the coverage). Unshaded like m2view's other sprites: the client's night
  shade (cr01: a quarter of the brightness) is lifted again by its fog, which m2view doesn't draw
  yet; shaded alone, the drops all but vanish. Snow-style upright drops are drawn as the image,
  nearest texel, blended.
- The pixel loop is `m2soft_rain_run` (68k assembly; `raintest`: 20,000 random runs equal to the
  Rust loop on the V4). The Rust loop had a divide per step (the image column) and spilled to the
  stack: 5.2% of the CPU for ~1000 pixels.
- Found on the way: the float version of the rectangle test listed 49 drops a frame on the V4
  against 84 on the PC (same film, same 30 s); the integer one gives 82 and 84.
- Drops are not hidden behind hills (there is no landscape depth buffer). Left: the search
  (~3.7 ms a frame more than dry, including the projections) and each streak's set-up (~1.8 ms).

## Fog (2026-12-13)

`m2soft::fog`, `--fog engine` (the default; `off` keeps the old picture). The original mixes each
pixel toward the fog colour F by depth: `c·f + F·(1 − f)`. Maggie can only darken, so:

- **A map of depths**, one entry a 4x4 pixels (160x104 at 640x416): after the landscape's
  triangles are sorted, the CPU rasterises their depth (the table place, a log scale of w, as a
  plane on screen) into it, farthest first, back faces skipped. Each cell holds a table entry:
  the light `f` (high half) and the colour to add `F(1 − f)` (low half, capped by the light so the
  two never carry into the next colour field).
- **Light**: each landscape span takes Maggie's light from the map at its middle
  (`m2soft_mag_rows`, and `m2soft_fog_light` for the pending rows); sprites and models from their
  own depth (one value each).
- **Colour**: after the landscape, models and sprites, one pass adds each cell's colour to its
  pixels (`m2soft_fog_add`: AMMX `load`/`paddw (a2)+`/`store`, 16 pixels a turn, from one map row
  expanded once per 4 pixel rows). Objects get the colour of the ground behind them, close for
  things standing on it. At a hill's edge up to 3 pixels take the other side's fog.
- **Measured on the V4** (cr01, 30 s, `--weather off`): 21.8 fps with fog against 31.6-32.0
  without. The fog costs the pass's 3.5 ms, the map's ~5 ms (346 front triangles, 3,861 rows,
  17,200 cells a frame; 6.8 ms in Rust) and +2 ms in the landscape's spans.
- **Tried and dropped**: per-span work. A plane per triangle plus marking a quarter-resolution
  buffer of colours per span cost +10 ms in the landscape; adding the colour in place after each
  span about +20 ms (its pixels came from memory again); a full-size buffer of colours to add made
  the pass 8.6 ms; compositing each sprite row through a scratch row +10 ms. VPERM to repeat the
  cells' colours made the pass ~6.5 ms; the expanded row with `paddw (a2)+` 3.4 ms.
- **The rasteriser** is `m2soft_fog_raster` (68k assembly, the Rust `raster_tri` on the PC):
  the corners as 16.16 integers, the area and the plane on the FPU in a fixed order, the walk in
  integers. Checked against the Rust on the V4 for whole frames: ~4% of cells differ (rounding to
  nearest against truncation), none by 1% of the light. In Rust it was 6.8 ms, GCC's float
  set-up waiting on each result (~1,300 cycles a triangle; writing the cells to a small cached
  buffer instead took as long, so the writes were not the cost); by hand ~5 ms. Most of cr01's
  triangles are large (261 of 346 span 15 cells or more), so rows and cells are much of what is
  left.
- **Slivers**: a triangle with its corners nearly in a line has a steep plane (clamped); at its
  edge a cell centre took a place past the table's far end, one fully fogged 4x4 cell on the near
  ground. Each cell is now clamped to its triangle's own range of corner places (a test keeps
  cr01's sliver). Triangles crossing the near plane or beyond the guard band are clipped and
  rasterised as drawn, in Rust (few, and near).
- **Rain** takes the fog of each drop's own depth (the ground behind a drop is farther, so the
  map's fog would be too much): each drop image keeps its colours in 32 bands from clear to all
  fog, made at load (`RainArt::set_fog`), and a drop picks its band from a depth table. The
  pixel loop is unchanged: no cost measured (cr01 with rain, 30 s: 18.5 fps with fog, 25.8
  without, 82 drops a frame either way).

## Night shading (2026-12-14)

The map's tint (the mesh's global tint; cr01's night) now darkens sprites and models, as the
client's tinting shader (`c*k + a*pqr + lum(c)*xyz`) does. On the V4 it is one multiply per
channel (`m2soft::shade`: `k + pqr + 1.2*xyz`, exact for grey texels), which Maggie applies for
nothing through `LIGHT_RGBA`; the CPU paths multiply per pixel. Sprites take their own
billboard's shade (`BILLBOARD_FLAG_SHADE`), models the map's (a model with a core tint of its own
is rare and takes the map's). m2view now always loads the map's media, which carries the tint.

- cr01: tint `b1b7b1`. Compared with the client at the same tick (`--fog engine --lighting off`):
  the units now sit in the night as there; before they were full brightness.
- The rain stays unshaded: the client's drops stay light on cr01, while the particles' own shade
  (a quarter of the brightness) made them all but vanish under the V4's fog.
- V4, cr01 with rain and fog, 30 s, two runs: 18.3 fps both (18.5 before): no cost measured.

## Smoke and other soft sprites (2026-12-14)

Maggie cannot blend, and the sprite pages keep one bit of alpha (half or more drawn), so smoke,
whose texels are mostly under half, all but vanished. A test (`m2view DATA --smoke-test BG.ppm
PREFIX`, `m2soft::blend`) draws the effects collection's smoke (sequences 11 and 12, made grey: the
collection's default palette is not the game's smoke colour) over a game frame four ways and times
them. 24 large puffs, 84,306 pixels, on the V4:

| Way | Look | V4 |
|---|---|---|
| Hard cut (the pages) | smoke vanishes, flecks left | 14.2 ms (Rust) |
| Blend, alpha in 32nds | as the PC | 31.2 ms (Rust), **22.8 ms (assembly)** |
| 4x4 ordered dither | reads as smoke, grainy | 30.0 ms (Rust) |
| 2x2 checkerboard (3 levels) | solid blobs | 23.8 ms (Rust) |

The assembly blend gives the PC's picture exactly (compared whole). It costs ~27 cycles a pixel,
spread evenly over its instructions (no memory stall): room left for pairing two pixels and a
full-opacity path if smoke turns out heavy.

In the game: images with at least half their visible texels partly see-through (`SoftSprites`;
cr01 141, 23b1 362 images, 0.9 and 4.6 MB) are drawn blended by the CPU after Maggie's last span
lands, their alpha times the billboard's opacity and their colour times the fog's light and the
tint (as one grey). In the rows the models cover they are blended only where they are in front
of the models (the same depth test as the Maggie sprites, split into runs for the CPU blend;
2026-12-19).
- 23b1 at 60-75 s: a trail of soft puffs (as the client draws it), ~23-31 blended a frame.
- V4 cr01, 60 s: 18.8 fps (no soft sprites on screen; no change).
- The blend loop (2026-12-19): each sprite's alpha times opacity from a 33-entry table, the
  texel index a word after a swap, and that index computed a pixel ahead (an index made by the
  ALU and used at once costs a 3-cycle bubble; the table lookup alone added one and gained
  nothing). Smoke test 22.85 -> 20.4-20.6 ms (271 -> 244 ns a pixel), output still the PC's
  exactly. Aligning the loop to 16 bytes changed nothing. Two pixels a pass is what is left.

## Glows on the ground (2026-12-14)

What looked like missing "additive flames" is the original's lighten overlays: the glow that
burning projectiles and fires cast on the ground. The client (with `--fire off`) draws the flames
themselves as ordinary alpha sprites, and paints the glows into the landscape's shading every
frame (`ShadeOverlay::rasterize`, which raises the shade level; the levels above sunlit ground
mix toward the map's light colour, at most 25/256 of it). Units' shadows are the same mechanism
(darken); the V4 still draws neither those nor the scenery's moving overlays.

The V4 draws the glows on the screen instead (`m2soft::glow`, `m2view --glow on|off`, default on):
- `generate_unit_billboards_into` takes a `ShadowList { list, monsters }`: m2view asks for the
  objects' overlays only, without the monsters' shadows (1.2 ms a frame on the V4), and keeps the
  lighten ones.
- Each glow's shade levels are added, saturating, into a half-resolution mask (one byte per 2x2
  pixels), after the landscape and before the models and sprites; one pass then adds the map's
  light colour to the frame (a ramp: 20% of the colour once the levels reach 16). On 23b1 the
  client's glow lifts the sand from (176,152,98) to (222,183,99); ours to (231,190,90).
- A sphere around each glow's middle against the view's four sides rejects the off-screen ones
  (7.5 us each). Small glows (two cells or less; the projectiles' are 4x4 overlay pixels, half a
  cell) are laid flat at their middle's height: three projected corners give the image's steps
  and the screen rectangle is filled with them. Larger ones are laid over the ground in triangles.
- Cost on the V4, 23b1: 70-80 glows a frame, of which 10-55 on screen; 72 us per glow on screen
  (187 us with triangles for all), so 1-4 ms a frame, plus 0.2-2 ms for the colour pass. Run-to-run
  differences are large there: the V4's sim runs behind, so the trail is at a different stage at
  the same second.
- pcsamp put the glow triangles under `m2soft_blend_row` and then `m2soft_rain_run`: a Rust
  function without a symbol after a `global_asm!` block takes the block's name. Check a hot
  `m2soft_*` kernel's size before believing it.
- `m2soft/src/bin/glowtest` lays 190 fixed glows and prints a checksum: PC, volamos and V4 must
  agree. It found a miscompile (`amiga/rust/bugs/f32-array-closure.md`): a closure over float arrays
  returning the projected corners gave wrong glows on the 68k (in volamos too).

## Shadows on the ground (2026-12-14)

The units' shadows are the same overlays as the glows, darkening: the original lowers the shade
level under them, and below sunlit ground each level moves the texel dark_weight/256 of the way
to the map's dark colour over the transition level's span. The V4 lays them into a second mask
and mixes the frame toward the dark colour by that much (`GlowLight::darken`, `m2view --shadows
on|off`, default on). On 23b1 they sit where the client's do (up and left of each unit).

Making them affordable (23b1, 60 s, about 8 shadows on screen):
- first version: 16.7 fps without, 13.3-13.7 with (laying 5.3 ms, colouring 3.6-4.7 ms);
- `blend565`/`spread565` were not inlined into the colouring loop (another code-generation
  unit): marked `#[inline]`, colouring 4.7 -> 2.5 ms;
- shadows (8-20 overlay pixels) were laid in triangles: `FLAT_MAX` 16 -> 24, so they are laid flat
  (the large fire glows, 26-28, still follow the ground);
- each row's span inside the image computed (`inside`) instead of tested per pixel; with 64-bit
  division (a library call on the 68k) this was slower than before, with 32-bit no change;
- the row of bilinear samples (`m2soft_glow_row`) and the darkening (`m2soft_glow_darken`) in
  assembly, bit-exact with the Rust; a sample whose four texels are zero (most of a shadow's box)
  costs a few instructions. Laying 5.3 -> 4.1 ms, colouring 2.5 -> 1.9 ms.
- Now 14.9-15.0 fps with shadows against 16.8 without: about 3.5 ms for 8 shadows. Of a shadow's
  cost, about 30 us is fixed (the bordered copy of its image, the four corners), the rest is its
  area: the colouring reads and writes every pixel it darkens.
- The row tracking is a bitmask of 32 blocks a mask row, so shadows at both ends of a row do not
  make the colouring visit the middle.
- `glowtest` has a second checksum for shadows (unit-sized images over a patterned frame): PC,
  volamos and V4 agree. The V4 counts 430442 touched mask pixels against 430912 elsewhere with
  the same picture: its FPU rounds a few sample positions differently, at near-empty edges.
- In big battles this grows with the number of units on screen. The original's own way (lowering
  the landscape's shade under each shadow) would make them free to draw: it would mean
  re-encoding the DXT1 landscape blocks under each shadow every frame, and restoring them.
- A stuck run under pcsamp: `System:C/Reboot` over rsh did nothing; a program calling exec's
  `ColdReboot()` did.

## Core 12900-beta (2026-12-19)

- Timing runs now pass `--edge-scroll off`: a pointer left in a screen corner (from another
  program, or the last session) scrolled the camera off the film, and cr01 read 12.6 fps with no
  units in view. m2view prints "camera moved by the player at T s" when input moves the camera.
- Same speed as 12846 for us: cr01 18.7 fps without shadows (18.8 before), 16.0 with; 23b1 15.5
  with shadows (15.0). `glowtest` gives the same checksums.
- Maggie still does not blend: `magprobe deep1`, all 118 mode combinations give the COPY pixel,
  16- and 32-bit.
- `magprobe deep5`: spans without z unchanged (~30 ns/px); spans with z ~225 ns/px against ~49
  on 12846 (128 px: 28.9 us against 6.3). m2view's sprite and model times did not move, so the
  case the probe draws (a cleared z-buffer, depth passing) may not be ours; worth a closer probe
  before telling the Apollo engineers.
- Closer probe (`magprobe zcost`): ~200 ns/px for every z span, passing or failing, with or
  without the write, scattered or consecutive rows. cr01 and 23b1 draw no model spans (the
  buildings are out of view), which is why their times did not move. Willow Creek's models: 10.8
  ms a frame on 12-12 (12846) -> 12.4 ms (12900), same 3,257 spans. In
  `docs/maggie-requests.md` for the Apollo engineers.

## Cheaper shadows (2026-12-19, core 12900)

Laying a unit's shadow cost ~200-280 us, mostly fixed per shadow, which grows with the number of
units on screen. Measured with cycle counters around each step (cr01, 14 shadows, ~300 samples
each): sampling loop ~140 us (about 45 cycles a bilinear sample), row bounds (`inside`) ~43 us,
the bordered copy ~14 us, projection ~21 us.
- Each glow's bordered image is kept between frames (`GlowMask::padded`, by address and size,
  checked with a checksum of its bytes: the sprite cache clears itself now and then and an
  address can come back with another image). Intensity is applied while sampling, so fading
  glows (burning projectiles) do not rebuild it every frame.
- Flat glows (shadows) are sampled from a 2x bilinear copy of the image, read nearest: one byte
  a sample instead of four texels and three multiplies, within a quarter texel's step of the
  bilinear value. The loop is branchless (zero and non-zero samples alternate).
- Tried and dropped: sampling magnified shadows once per 2x2 mask block (cr01's shadows are only
  ~1.4 mask pixels a texel, so it rarely applied); estimating the row bounds in floats with an
  exact fix-up (slower on the 68k than the four integer divides, 325 against 200 us a shadow).
- Result: laying cr01 4.0 -> 3.1 ms (16.0 -> 16.2 fps), 23b1 4.1 -> 3.9 ms (15.5 -> 15.7);
  `glowtest time` 1867 -> 1015 us for its large shadows. Still ~130-220 us a shadow: the
  original's way (lowering the landscape's shade under each shadow, here re-encoding DXT1
  blocks) would scale with texels instead, but costs more than this when zoomed out.
- `glowtest time` prints the laying and darkening costs (the cycle counter is 68080-only, so
  the emulator runs it without the argument).

## The game's pointer (2026-12-19)

- m2view shows Myth's own arrow (sequence 3 of the interface collection `stin`, 11x16, hot spot
  1,1; the sequence The Fallen Lords' shell uses) instead of the system's pointer, on every screen
  that shows a pointer. `pointer.rs` turns it into SAGA's 32x32 sprite (two bytes a pixel: colour
  index, $FF opaque or $00 half see-through) and a palette; `v4screen.c` gives Intuition a 16x16
  one-colour outline with the hot spot (it then places the sprite) and writes the colour image to
  `$DFD000` (as longs) and the palette to `$DFF3A8`/`$DFF3AA` over what Intuition uploaded.
  Closing a screen puts the Workbench pointer colours (its colour map 17-19) back in entries 1-3.
- Ran on the V4 (menus 15 s, cr01 10 s): no fault, clean exit. Not yet seen on the display (the
  capture card is on another machine).

## Water (2026-12-19)

The water surface was already there (the landscape's under-water vertices at the surface, as
the original). New, done the V4's way:
- A unit wading is cut at the surface (`BILLBOARD_FLAG_MEDIA_CLIP`); its faint see-through copy
  under the surface (12% opacity on the PC) is left out.
- Reflections (the sprite order's `reflections` range, which m2view never drew) are drawn first,
  under every other sprite, as the original's category 4: hanging upside down from the mirrored
  point, darkened by the map's reflection tint (cr01-style maps: a quarter brightness, opaque, as
  the PC), **every other screen row** (half the Maggie spans; the gaps read as water), each row
  shifted by a small ripple. A reflection stops where the water plane under its rows (the screen
  point's ray met with the surface, `MapMedia::submerged_surface`) is dry land, which in the
  original the dry landscape drawn after it hides. `--water off` leaves reflections out.
- V4, 10la (the landing, 20 reflections on screen): sprites 83.1 -> 88.7 ms a frame.
- **Found: 10la runs at 4.3 fps on the V4** with or without water: sim 124 ms a frame, sprites
  83 ms (about 370 billboards). See "The landing (10la)" below.
- **The surface's wobble** (2026-12-19, `m2view/src/wobble.rs`): the submerged water points
  (`is_media_vertex`, as the PC's `media_vertices`) move by `MediaWobble::offset` every local
  tick; the texture stays on them, so the water swims. The landscape's tile boxes are widened by
  the wobble's reach once. Cost on the V4: the direct form 17 ms a frame for 10la's 8,923 points;
  with the sine index split into a per-point and a per-tick term and the offsets in tables, 6 ms
  (unit test: identical to `offset`); moving only the points of tiles in view (each once a tick),
  1.8 ms (cr01, 2,142 points: 0.65 ms). Off with `--water off`.
- **Reflections of models** (2026-12-19): a model whose bounds cover a reflective water cell
  (the client's `claim_model_cells`) is drawn upside down about the highest such water under it
  (`ModelScene::draw_reflections`), times the water's reflection tint, depth tested among the
  reflections only. The PC draws them with no depth test and no mask, so they also cover dry land
  (10la's pier wall showed on the ground beside it); on the V4 the landscape is drawn in two parts
  instead (`fast::draw_landscape_split`): the triangles whose corners are all under water, then
  the reflections, then the dry land over them. A triangle with one corner on the bank counts as
  dry: with "any corner", 22da's house reflected onto the grass. Cost: 10la 29 triangles a frame,
  6.7 fps against 7.0 (within noise); 22da 52 triangles.
- Smoke and other soft images reflect too (blended by the CPU like the smoke, on the same rippled every-other-row pattern; unit test). Arrows and other velocity quads over water reflect too (2026-12-20): the shared code already mirrors them, so m2soft draws them as quads where the water test passes at their position, without the ripple (unit test; not yet seen in a game, as neither test film has arrows over water).

## 128-bit AMMX (core 12900)

Of AMMX on core 12900, only SPLAT*, PAND/POR/PEOR/PANDN, MULA, PACKPIX, C2P, BSEL and LSR.Q are
128-bit (knowledge base `core/cpu-68080/decoder/ammx.md`); LOAD, STORE, PADD*, PMUL88 are
"coming". Our pixel passes need 128-bit loads and stores to gain, so this waits. When they come,
in order of cost: the fog add (`m2soft_fog_add`, 64-bit AMMX now, 3.3 ms in cr01), the shadow and
glow colouring (2.3 ms), the smoke blend (244 ns/px, table-driven now).

## The landing (10la) and a call-stack profiler (2026-12-19)

10la keeps 190-420 projectiles in flight for its first 20 seconds (`wasm` splashes, about 240,
and `inst`, 30-170), then almost none. They are sim objects (random draws), so each must get
cheaper; none can be skipped.

- **pcstack** (`amiga/tools/probes/pcstack.c`): pcsamp that also follows the a6 frame chain
  (only upwards, within USP .. USP + 4 MB) and stores 31 return addresses a sample ("PCS2", 2 kHz
  default). `pcsamp.py --inclusive N` and `--under REGEX` (repeatable: one level of the call tree
  each) read it. A flat profile spread the flight loop over hundreds of 64-byte pieces; with
  stacks it showed where the time is.
- **Frame pointers are faster on the 68080.** `-fno-omit-frame-pointer` (cg_gcc ignores
  `-Cforce-frame-pointers`; `-Cllvm-args=` reaches GCC) is now in `env.sh`. A/B, two runs each,
  no profiler: 10la 5.9 -> 6.8 fps (game step 21.0 -> 18.6 ms a tick, sprite list 67 -> 57.5 ms),
  cr01 15.9 -> 16.3 fps (step 3.88 -> 3.65 ms). Both films replay on the V4 to the PC's end state.
  Not yet understood why; perhaps sp-relative addressing after pushes stalls.
  **Withdrawn (2026-12-19): that build drew no units on the V4** (a miscompile, see
  `rust/bugs/frame-pointer.md`), so its sprite list did less work, and every V4 figure for 10la
  from here to the status-bar entry below was measured without the units. The flag is now off by
  default (`AMIGA_FRAME_POINTER=1` for pcstack). Measured again without it, units drawn (40 s,
  with the wobble, model reflections and status bar since added): **10la 6.6 fps**, game step
  17.35 ms a tick (faster than the frame-pointer build's 18.6), sprite list 27.4 ms.
- **Objects far off screen make no sprites** (`drawn_world_kept_into`'s `keep` now filters objects
  as well as units; only m2view passes one). PC frames with the cull on and off are the same.
- The sprite crate's remaining default-hashed maps (local sequences, corpses, shadow caches,
  unit media) use `FastMap`: SipHash was 3% of 10la.
- Baseline (old build, same 40 s, no profiler) 5.3 fps -> 6.8 fps with all of the above.
- Where 10la's time is now (inclusive, pcstack): game step 35% (projectile flight 17%: the loop's
  own code 5.3% with several hash lookups per record, `FlightProjectile::update` 5.4%, collision
  refresh 2.2%, remove/insert of each record 1.5%; monster movement handlers 7%), sprite list 19%
  (`object_draw` about 7,000 cycles an object, spread: sprite choice 2.3%, the water tint shader
  built per object 1.2%, media instances 0.9%). The sim at 18.6 ms a tick still needs 56% of the
  CPU to keep up with 30 ticks a second.
- **The reflection tint was built for every object in the media path** (`MapMedia::instances`
  took it as a value; it is used only for shaded draws and reflections): now a closure, called
  when needed. 10la sprite list 57.9 -> 49.6 ms a frame, 6.7 -> 7.3 fps (two runs alike); the
  profile had shown only 1.2%.
- The flight loop looks up a record's definition once (it was up to five lookups in two hash
  maps). Films identical; the game step within noise (18.6 ms a tick).
- Collision-list rebuilds in 10la: about 1.5 a tick (at most 6), ~0.35 ms each: left alone.
- Tried, no gain: searching the flight loop's window upwards instead of down; keeping the last
  own-tint in a `thread_local!` (25.3 ms against 24.2 for the sprite list: TLS may be dear here).
- memcpy callers in 10la (`AMIGA_RT_PROFILE_MEMCPY`): 112-140-byte sprite records moved one at a
  time; `MarkerCreation::capture` copies 248 KB each time (133 times in 25 s).

## The selection on the status bar (2026-12-19)

When playing, `m2view` tells the HUD the selection (`Hud::set_selection`, as the client's
render.rs) whenever it changes, and after each tick takes the selected units' status flags
(`take_selection_flags`, the client's `take_status_bar_flags`), which asks for it again. The
status bar then shows the portrait, the counts by type and the units' names, as the original;
the names come from the sim's random state before the map load, which `m2replay::Game` now keeps
(`rng_at_start`) and m2view passes to `load_for_game`. The PC picture of the bar is the client's.

- The first selection of a type took 1.37 s on the V4: the portrait sits in the unit's whole
  sprite collection (0.6-1.3 MB), which `InterfaceArt` decoded entirely. `InterfaceArt` now
  decodes each bitmap on first use (`stored(i)`, a `OnceLock` per bitmap; shared code, the
  client's bars are pixel-identical).
- The status art of each of the player's unit types is loaded at the level's start
  (`band_eligible` units, one per type): 1.5 s on 10la's five types, mostly reading the
  collections. Afterwards a selection costs under 1 ms and no frame's interface exceeded 6 ms.
- Found on the way: the frame-pointer build had stopped drawing units (see "Frame pointers").


## Order keys and presets (2026-12-19)

The keyboard orders now work in `m2view`, through the client's own code:

- `run_bar_action` (stop, scatter, retreat, taunt, the special ability, formations, chat,
  alliances) moved from the client into `mandrake-hud::bar_action`; the client re-exports it,
  and its 11 tests moved with it.
- `Play::tick` takes the HUD: the selection machine sees the HUD's selection mode (formation
  mode, special-ability targeting) as in the client, attack clicks get it too, and an order
  clears the console's prompts.
- Number keys and the preset key go through the shared `PresetKeys` each tick: a number gives a
  formation, Alt and a held number makes a preset group, Alt and a tap recalls it.
- The console's prompts ("Formation Mode / Short Line") are drawn as the client's band.
- `--key-at SECONDS:RAWKEY[:HOLD]` presses keys in a scripted run (with `--play-demo` to select).

Checked on the PC and the V4 (22da: select, move, Space, B, 1, Alt+2 held). Not yet: centring
the camera on the selection (the preset's double tap), Select All (needs the drawn units in the
view), detach, inventory, the ally menu.

Since added (318ef42): Select All (Return: the own units drawn on the screen, or none when all
were already selected, through a new shared `Myth2World::drawn_units_on_screen`), Clear
Selection, and centring the camera on the selection (H held or tapped, and a preset's double
tap, with its in-view test), as the client's `select_all` and `center_selection`. Checked on
the PC and the V4 (22da: 21 units selected, camera centred). Still not done: detach, inventory,
the ally menu.

### Bar clicks, the map, detach, inventory and alliances (2026-12-19)

- m2view had ignored clicks on the bars. Left clicks now go first to the status and command
  bars (a button is tracked from press to release, as the client's `Hud::press`/`release`) and
  to the overhead map (click or drag to move the view; Shift resizes it, Shift+Control resets
  its zoom), before the selection machine (`clicks.rs`). Pause opens the pause menu (as Esc),
  the map button hides and shows the map, command buttons run their bar actions, inventory
  buttons pick the item. The map is drawn from the view frame's corner, so its hit test is too.
- The console's menus moved from the client into `mandrake-hud::console_menu` (their timing,
  rows and pictures; the client keeps its GPU images). m2view now has Detach Units (\; the
  teammates' menu, picked by number), the Inventory key (I; the menu of items, picked by number,
  Shift drops; or the inventory bar with `use_control_bar_inventory`) and the alliance menu
  (from its bar action, picked by number), with a click ending the teammates' and alliances'
  menus, as the client's. The menus are drawn by the overlay (`set_menu`).
- `--click-at SECONDS:X:Y` clicks in a scripted run.
- Checked on the PC and the V4 (22da: map button off and on, a map click moving the view).
  Single-player 22da has no teammates and no items, so Detach and the inventory were only seen
  to do nothing; their menus are untested on a real selection.
- Since added: the Help button opens the hints dialog (Mission Objectives and hints), its state
  following the dialog as the client's `set_hints_open`; Backquote picks "no item" in the
  inventory menu; the mouse wheel, read from SAGA's wheel counter (`$DFF212`, bits 0-7, the
  change between polls, only while our screen is in front), does what the `mouse_wheel` option
  says (zoom by default, Shift for the zoom presets, or the preset groups or the inventory),
  through the client's `WheelState`, now in `mandrake-hud::observer_input`. `--wheel-at S:N`
  turns it in a scripted run. The real wheel is untested: which way the counter counts for
  "away from the user" is a guess (up = positive).
- The menu demo now gives a dialog that has just opened its two seconds before pressing Return.

### The interface's keys (2026-12-19)

- m2view now has the client's other keys: the overhead map (Tab, as its button), pause (Esc,
  the pause menu from the menus; without them it toggles a pause), the score table (held F7,
  Shift+F7 to keep it), the control bar (Shift+F6; the world's window grows and shrinks with
  it), the game speed (F1/F2, Shift for the extremes; the sim's clock runs at speed/256 of the
  real one, so on the V4 a speed above what it can draw just runs as fast as it can), the
  screenshot key (as RAM:m2shot), Shift with the zoom keys (the zoom presets), and the
  alliance and chat keys (their bar actions). The game speed and preset groups' popup is drawn.
- A played game shows the control bar by default, as the client's; only films keep it hidden
  and locked. (The film flag had been passed for games too, so Shift+F6 could not work.)
- Presses now wait for the next tick instead of being dropped at the next frame (on the PC
  most frames run no tick), and the scripted events are fed in with the screen's, before the
  keys are read.
- `--play-demo`'s drag now starts a third of the way down: with the control bar, 22da's view
  started it over the water, where a press picks nothing (as in the client).
- Not yet: the key bindings overlay (held key), the FPS display, chat typing.

### Animated models' shadows (2026-12-19)

- The animated models' shadows on the ground (gates, windmills: 8 maps have them, 1-3 each) are
  laid by the units' shadow mask each frame, at the frame the sim's animation is on. The client
  repaints the landscape texels when the frame changes; re-encoding Maggie's tiles would cost far
  more on the V4.
- The tag's maps are shade levels that the client keeps where darker than the ground's own
  (`OverlayMode::Min`). At load each map becomes the levels it takes off the ground
  (`Landscape::from_tags_with_shade` hands over the ground's levels), so a map over ground that is
  already in shadow adds nothing, as in the client. Unit test.
- V4, 22da at the wall (2 animated shadows): 7.1 fps, no change measurable.

### Upstream merge (2026-12-20)

- Merged 172 upstream commits (from e00a301), among them its frame-assembly and sim speed-ups:
  FxHashMap lookups, dirty scenery markers with a per-marker static scenery cache, projectile
  collision lists, merged render passes.
- Where upstream changed modules this branch had moved out of the client (into
  mandrake-sprites and mandrake-hud), its changes were ported into the moved files:
  scenery's dirty markers, the shadow scale helpers, the fire classification (now in
  `fire_kind`, with a `ProjectileGlow` trait for the client's lighting config), the sun shadow
  caster test (now in mandrake-view), corpse and local projectile sprites, the HUD's title
  override and status bar flag, and the reverb sync.
- Kept from this branch rather than upstream: the drawn-world cache and the unit animator (its
  own per-tick sharing and IdMaps, against upstream's pre-resolved unit shapes), the 32-bit
  `fast_hash` (upstream's `FxHashMap` names alias it), the menu sound (upstream's async loader
  not ported) and the sprite set's decode. Upstream's deferred HD sprite streaming is not
  ported: the client loads HD sprites up front, as before.
- The sim's movers stay boxed (`Option<Box<EngineMover>>`) on top of upstream's new
  `ensure_mover`. Upstream's new group actions now clear the identifier cache when they add or
  delete an action (three of its tests caught that).
- Film check (cr01 to tick 18,000, 23b1 to 13,200): same ticks and seeds, same end states, no
  sync errors; only the draw-site numbers moved. All 3988 tests pass.
- V4, two runs each, 30 s: cr01 film 15.6 → 15.8 fps (game step 5.11 → 4.16 ms a tick), 22da
  7.9 → 8.2 fps (10.59 → 9.35 ms). Before re-boxing the movers the merge was slower (5.67 and
  12.17 ms).

## Network play: sockets (2026-12-20)

Wanted by the user. mandrake-net (lobby, game transport, metaserver) uses only std's
`TcpStream`, `TcpListener` and `UdpSocket`, so the V4 gets them in std rather than in the game:

- `sys/net/connection/amigaos.rs` in the std patch: TCP and UDP over IPv4, with timeouts, non-blocking
  mode, peek, `try_clone`, shutdown, `TCP_NODELAY`, broadcast and name lookup. IPv6, multicast and
  linger answer Unsupported.
- `rt/amiga_net.c`: bsdsocket.library (opened on first use, closed at exit), returning negated BSD
  errno values, which std's existing Amiga error mapping turns into error kinds. Linked from an
  archive, so programs without sockets (m2view so far) don't carry it.
- `amiga/rust/nettest` against `nettest-peer.py` on the PC (Roadshow on CoffinOS): TCP echo with
  peek, a 300 ms read timeout (WouldBlock after 304 ms), non-blocking WouldBlock, UDP echo with
  broadcast, a listener on the V4 accepting its own connection, a refused connection, and
  lookups of a name and of an unknown name: all as on Linux.

### mandrake-net without threads (2026-12-20)

mandrake-net gives each TCP connection a reader and a writer thread. The V4's std has no threads,
and a bsdsocket socket belongs to the task that opened it, so on `target_os = "amigaos"` a
connection is a non-blocking socket pumped by its own reads, queues and flushes
(`transport::Polled`); `Endpoint::poll` reads and flushes every connection, so nothing else
changes. Pings are answered when read, the inbox limit and the close drain (250 ms) are kept.
Tests run the polled stream on the PC too (`poll_connections_on_this_thread`).

First game on the V4: `join_peer` (mandrake-net's headless joiner, no sim) on the V4 joined
`mandrake --net-host 3453 --net-map 85gi --net-players 2 --headless` on the PC: lobby, ready,
start, barrier 1, SYNC_FORMATION, then 11,800 ticks (394 s) of stamped commands with no drop
until its own timeout; round trips 8-65 ms, median 18. (With the dedicated server instead, the
PC's join_peer became the owner and never sends Start, so that lobby never starts.)

- **The 68k target dir does not notice changes to the std patch**: cargo treats build-std's std as
  unchanged, so a build in `amiga/target` kept linking the old std (sockets "not supported").
  After changing `src-amiga`, delete `amiga/target/m68k-unknown-amigaos/release/build/std`.

### m2view joins a network game (2026-12-20)

`m2view DATA --net-join HOST:PORT [--net-name NAME]` (`m2view/src/net.rs`): joins, says Ready 2 s
after the description (as the client), waits for the host's Start, then sets the game up from the
host's new-game data (`m2replay::load_network`, the sim in network mode as a joiner). The lockstep
is the shared `mandrake_session::net_game::NetLoop` with the session's sim adapters, as in the PC
client's headless join: each frame the network is polled, the game speed's network pace says how
many ticks may run, m2view runs them through its usual per-tick work, and the player's orders go
out after the batch. The camera follows the local player's team.

On the V4 against `mandrake --net-host 3453 --net-map 85gi --net-players 2 --headless` on the PC:
the V4 is game player 1 (team 3), `--play-demo` selected 27 units and moved them (stamped by the
host and back), 2,688 ticks in 90 s (the host's pace, no tick behind), 0 out of sync, and the host
saw the V4 leave cleanly. 12.7 fps on Gimble (85gi): sprites 36.5 ms and sim 23.4 ms a frame,
on a first run whose Maggie tiles were being built (11.6 s): the performance pass.

- An `rcp` to RAM: once stalled (killed on the PC side after 200 s) and its stuck copy on the V4
  blocked RAM: (every List or Type of it hung) until a cold reboot.

Not done yet: the lobby screen (the menus' network dialogs), chat, joining a game in progress,
network saves, game speed and pause in a network game, the end of the game (postgame), and
hosting on the V4.

### The lobby from the menus (2026-12-20)

Multiplayer in m2view's menus now works as in the PC client: the session's own screens (player,
TCP/IP, Join by Address, the lobby with its players, ping, map preview and chat box), drawn by the
dialogs. `menu.rs` holds the lobby's connection (a shared `NetLoop`, opened by
`Endpoint::join`), feeds its events to the session (`NetEvent::from_endpoint`) and carries out the
lobby's requests with the dispatcher the PC client used (moved to
`mandrake_session::net_game::dispatch_menu_request`, with `send_owner_joiner_request`,
`dispatch_owner_request` and `dispatch_endpoint_request`; the client's TFL and Myth III menus call
the same). Also moved for both clients: `mandrake_session::net::plugin_infos` (the plugins a
client announces) and `normalize_join_address`. When the host starts, the connection goes to the
level (`Exit::Net`), which plays it as `--net-join` does; at its end the level runs the end
barrier, leaves, and the menus go on to the postgame without the connection.

`--menu-net-join HOST:PORT` walks the screens by itself (Multiplayer, TCP/IP, Join by Address,
Ready after 3 s, saving the lobby's picture to `SHOT.lobby.ppm` first). On the V4 against the PC
client hosting 85gi: menus up in 1.9 s (with the plugin list and foundation checksum), connected
in 2 ms, the lobby showed both players and the map, and 150 s of play at 15.1 fps with 0 out of
sync. The pause menu opens over a network game but does not stop it.

A full Body Count game on the PC (the host's `--net-game-type 0`; Last Man on the Hill never ends
while nobody holds the flag) ran to its end at tick 18300: the end barrier on both sides, the
carnage report, then the session's postgame with both players' standings (`--menu-net-join` saves
its picture to `SHOT.postgame.ppm` and quits). The standings' Name column is blank: to look at.

- The PC client's `--net-time-limit` does not shorten its game: the description the joiner got
  said 18000 ticks, and the host itself played past tick 17000.

Not done yet: saved player settings, chat during play, joining a game in progress, network saves,
pause and game speed in a network game.

### The V4 hosts (2026-12-20)

Host Game in m2view's menus opens a listener (`Endpoint::host`, LAN mode, the polled transport:
the listener was already non-blocking and accepted game connections take the polled path) and the
lobby runs as for a joiner; Start goes through the shared dispatcher, and the level plays the game
as host (`NetRole::Host`). `mandrake_session::net::host_options` (moved from the client) builds what
the host offers. Peers can't fetch plugins from a V4 host: the plugin server's worker thread
doesn't start there, so that stream is dropped.

`--menu-net-host PORT` hosts by itself and presses Start once another player is in and ready. On
the V4 with the PC client joining over the LAN (`mandrake --net-join V4:3453 --headless`): 2594
ticks at 14.9 fps, never behind, 0 out of sync on both; when the PC left, the V4 ran the end
barrier and finished the level. The carnage report and postgame now get the players' and teams'
names from the game's header (they were blank).

### Back to the lobby after a game (2026-12-20)

A finished network game hands its connection back to the menus (`Menus::net_resume`) instead of
leaving, unless the host was lost; the level has already run the end barrier, so the session's
MapOver is answered at once and the postgame polls the connection as the lobby does. The host's
Restart (`NetRequest::Restart`, configuration code 100) takes everyone back to the lobby, where the
next Start begins another game over the same connection (`NetLoop::begin_map`). The postgame keeps
no simulation (the PC client keeps one for the co-op epilogue's forced end; not needed here).

`--menu-net-minutes N` makes the hosting demo set Body Count for N minutes in the Options screen
before the first game; the demos now play two games, the host pressing Restart in the first
postgame (`SHOT.postgame.ppm`, `SHOT.postgame2.ppm`). Two m2views on the PC (1-minute games):
four games back to back before the counter fix, each ending at tick 2100, 0 out of sync.
On the V4 joining an m2view host on the PC (after the barrier fix below): two 1-minute games over
one connection, both to tick 2100, 0 out of sync, 14.2 fps in the first (Gimble, about 130
sprites drawn). The V4's test then kept joining again after the PC's test had quit (12 refused
joins); the demos now end on the join-failed screen.


The level now says "loaded" (answers the pre-game barrier) just before its main loop, not straight
after the game data. On the V4 the menus could read the host's barrier message before handing over,
so the level answered it about 15 s in, before its sprite pages (2.5 minutes uncached); the host
started, its server expects pong answers, nothing answered them during the set-up, and it dropped
the V4 within seconds (the V4 then saw "the host is gone" at tick 0). Whether this hit game 1 or
game 2 was down to timing. A host waiting at the barrier needs no pongs: a PC joiner held back
180 s there, polled transport and all, played both games.

- A network game's sprite pages are never found in the cache: their pictures differ from game to
  game (unit colour variants follow the game's seed, so the key is new each time), and the V4
  rebuilds all 29 pages (15 MB, 2.5 minutes) for every game. Speed up the DXT1 encoding of the
  pages, or cache per image, in the performance pass.
  (Done 2026-12-29: a file a set of sprites, see "Loading time".)
- The level rebuilds sprite pages mid-game when team colours change (`team_store`), without
  polling the network: on the V4 that could take long enough for the host to drop it.

### Sprite textures of their own (2026-12-20)

An Apollo engineer pointed out that a sprite in a texture of its own (a knight's frame in 64x64)
stays in Maggie's texture cache, where in a 1024 page each row of DXT blocks is 2 KB from the
next. `--sprite-layout own` gives every image the smallest square texture holding it (32..1024),
`mixed` only those up to 64x64 (the rest stay packed in pages); `pages` stays the default. Each
place now carries its texture's size, and the 16.16 texel coordinates are scaled to Maggie's
8:24 fraction of that size (`sprites::mag`).

Memory, Gimble (12,677 images): pages 12.8 MB, own 47.7 MB, mixed 20.8 MB. On the V4 (core 12900)
with cr01: no measurable difference (draw 6.45 ms pages, 6.64 own; 14.9 against 14.0 fps): cr01
draws 21 sprites, Maggie's share of the sprite time is about a millisecond, and the rest is CPU
work (billboards 5.7 ms, the models step 5.6 ms with no triangles, glows and shadows 5.4 ms). One
run of `own` hung before its first frame, right after building and writing its 34 MB cache; the
next run from the cache was fine. To retest on a scene with many sprites.

Core 12900: Maggie still does not blend through the mode bits (`magprobe deep1`), but flat 16-bit
spans fill at 14-15 ns a pixel (43 on 12846).

## The animator's tick (2026-12-22)
- Its cost grows with every unit in the sim (several hundred in cr01), not with the units drawn: about
  1 µs a unit per step. pcstack under `observe`: strides 2.0% of the run (the `IdMap` insert alone
  1.1%), the sim's `unit_shapes` 0.8% (a hash map over all monsters each tick), motions 1.0%.
- Strides are updated in place, and only for units that moved (`Stride::next` returns an unmoved
  unit's stride unchanged). `unit_shapes` finds each id's monsters with a table indexed by id
  (a hash map only for a spread of ids).
- V4, cr01, two runs: observe 2.67 -> 1.61/1.66 ms a tick, 16.9 -> 17.6/17.4 fps. Film check (cr01
  to 18,000 ticks, 23b1 to 13,200): same draws, same per-unit draw logs, same end states.
- Short spans and CPU overlap (`magprobe ovl2`): CPU work between spans is free only up to about
  31 ns x length - 450 ns; the landscape's spans average about 15 px, so there's little to gain
  past what `m2soft_pend_row` already overlaps.
- Sound (1.2 ms a tick in cr01): the sound manager's update is 0.84 of it, the sim's
  `drain_sequence_sounds` 0.2. Nothing large: `device_gain`'s two software `powf`s per volume
  change are now a 257-entry table (bit-identical, tested for every i16): 1.2 -> 1.1 ms a tick.
  Holding the clock across one update (one timer.device read a tick instead of one per channel
  query) changed nothing, so it was not kept. Sounds decode the first time they play (cached).
- Effects' costs in cr01 (each turned off alone, 30 s): fog 8.6 ms a frame, rain 5.4, glows and
  shadows 5.8; all four off 30.1 fps against 17.1. Maggie on core 12900 still has no blending
  (`magprobe deep1`: every blend mode gives the copy pixel), and cr01's fog adds colour to every
  cell, so the add pass cannot skip any.
- `--rain near` (m2view): a look for the V4. About as many drops as the field shows (twice its
  live particles) kept falling in view, each with a live particle's image, speed and the wind;
  one that leaves the view or falls into the ground is placed again: a row band picked in
  proportion to the rain in front of it (rays meet the ground taken as flat where the view's
  centre meets it), a distance with density growing as its square. Placing at random points
  first threw away ~190 drops a frame (4-8 ms). V4, cr01: streaks 2.8 -> 1.8 ms, 17.5 -> 17.9
  fps; screenshots side by side look alike. Default stays `field`.
- Both rains: the streak ends go through `view_coords`' cheap float conversion (a plain `as` is
  float compares on the 68080): `field` 2.9 -> 2.8 ms.
- Rain lines (`m2soft::rain::line_with`): set up in whole numbers (16.16 ends, clipped on the
  very steps the kernel takes, with integer floor/ceil divides), and not clipped at all when both
  ends are on the screen (most lines); ends past 8,192 pixels keep the float set-up. V4, cr01
  with `--rain near`: rain drawing 1.95 -> 1.44 ms a frame (m2view now prints it). The pixel
  kernel is about 63 cycles a step at 2.25 pixels a step: instruction-bound, not cache misses.
  `touch` 0, 3 or 6 rows ahead changed nothing on core 12900 (1.62-1.64 ms each), consistent
  with the knowledge base listing it as not implemented on 12889.
- Fog from the spans (tried 2026-12-22, not kept): each landscape triangle's fog light as a plane
  through its corners (Maggie's light and light step per span), and the spans writing the map's
  cells on each cell's middle row, in place of the depth raster and the per-span map lookup. It
  looked the same, but cost more. V4, cr01, triangle phase: fog off 11.9 ms; raster and lookup
  (`--fog-from raster`, kept) 14.4; spans 22.4, of which the map writes about 4 ms (no light
  step: no change). The landscape's span loop is partly CPU-bound (11.9 ms for 275,000 pixels,
  where Maggie alone would take about 8.5), so per-span work is not hidden behind Maggie, and the
  raster, writing each cell once in a tight loop, is the cheaper way to fill the map. The per-span
  lookup costs about 2.6 ms; the raster 1.7 on average (kept while the camera holds still).
- The landscape's span loop is CPU-bound (its profile is flat over its instructions; no stall at
  the start write). Trimmed (2026-12-22): fog on or off is decided once on entry (two copies of
  the loop), the fog's map row is kept in a6 and stepped every fourth row (it was a multiply and
  three memory stores a row), and `m2soft_pend_row` keeps its half's map row from when the half
  is set aside (it divided once a span in `m2soft_fog_light`, now gone). V4, cr01: triangle phase
  14.4 -> 12.65 ms, 17.3 -> 18.0 fps; with weather off 18.1 -> 18.8 fps. Same picture (a far
  band of the screen changes from run to run with either build).

## The sim's step (2026-12-23)

- Profiled with call stacks on the V4 (cr01, `--rain near`): the step is about 4.7 ms a tick,
  spread thinly over per-monster work. `update_monster` 1.3 ms (mostly the two `collections`
  hash lookups), the monster index rebuild 0.7 (its loop reads positions in cell order, so cache
  misses), the command stage 0.4, `tick_artifact_timer` 0.4 (the call alone: nearly every
  monster leaves at the first test), map actions 0.4 on average.
- Every 32nd tick (65, 97, ...) the step takes 14-15 ms: the map's trigger scripts run then
  (`MapActions::update` -> `trigger`). About 10 ms of script work: `test_units` 4.7 ms (its
  parameter lookups through `MapActions::find`, about 750 a spike over 8,500 parameters, 1.8
  ms; `subjects` 1.6), `platoon` 1.7, spatial groups 1.2, `own_lists` 0.7.
- Unit lookups by identifier scanned the 164-byte monster records one id at a time (about 290
  a spike, ~46 records each, nearly all cache misses). `EngineWorld::monster_index_finder`
  copies the identifiers out once and searches the packed list; the 22 places that look up a
  list of ids use it (same results, same order). V4, cr01, frame-pointer builds: step 4.66 ->
  3.98 ms a tick, 18.6 -> 19.0 fps (plain build: 3.82 ms, 19.5-19.6 fps). Most of the gain is in
  ordinary ticks; the 32-tick spike drops only about 1 ms. Film check (cr01 to 18,000, 23b1 to
  13,200): identical draw logs and end states, no sync errors.
- `EngineWorld::combat(i)` returned a copy of the monster's whole combat record (about 100
  bytes) for every field read, 178 places in the sim plus the interface and sprites. It returns a
  reference now (a const default record for monsters without one); three places that keep the
  record while changing the world copy it explicitly. V4, cr01, two runs each: step 3.81 -> 3.59
  ms a tick, the animator's observe 1.73 -> 1.62, 19.5 -> 20.0 fps. Film check: identical.
- The monster index rebuild (tried 2026-12-23, not kept): an insertion sort from the last
  tick's link order (only monsters that changed cell move, to the end) and one pass over the
  records instead of three. The rebuild's own samples halved (704 -> 389 in 30 s, frame-pointer
  build), but the plain build's step went 3.59 -> 3.67 ms a tick, in both orders of an A/B, and
  the untouched animator slowed by 0.03 ms too: code placement cost more than the rebuild saved.
- A cache of `find`'s answers was looked at and not done: its loop is already one name compare
  per parameter (~11 a call), so a cache would save about 1.5 ms of the spike, against changing
  about 35 write sites in shared code.
- Left: the spike's remaining 10 ms needs a cache of `find`'s answers, which every parameter
  write (about 20 places, some of them upstream's) would have to clear, as `forget_links` does
  for the link order.
- Seen once: the first run of a fresh build stopped at `m2soft::fast`'s vertex-index assertion
  (landscape set-up, before the first frame); the next two runs of the same binary were fine.

## Where cr01's frame goes, and fog bands (2026-12-23, not kept)

- cr01 on the V4, 19.9 fps (50 ms a frame): game ticks 10.7 ms a frame (about 1.5 ticks: step
  3.6, animator 1.6, units 0.7, sound 1.1 a tick), landscape 19.0 (triangles 12.6, tiles 2.7,
  sort and fog depths 1.9, clear 0.9), sprites 17.2 (the fog add pass 3.5 of its "draw" 6.3; its
  "models" 4.5 is the glows and shadows, cr01 draws no model), interface 2.1.
- `--fog off` against `engine`, same build: 24.1 against 19.9 fps. The fog's own work is 6.2 ms a
  frame: depth raster 1.13, the spans' light lookup 1.47, the add pass 3.48 (a plain read and
  write of the frame is 2.9).
- The sim's `update_monster` is flat (no 64-byte piece above 35 samples in 30 s); its hash
  lookups are not a cost. The monster loop's one hot spot is the miss on each 164-byte record.
- Tried: pre-fogged copies of the landscape tiles (`--fog bands`, 16 copies, each made in a few
  ms by mixing every DXT1 block's two end colours toward the fog's: a texel is a fixed mix of
  them, and the landscape's light is full, its shading in the texels). With a band per triangle
  the large far triangles show sawtooth seams, and units, trees and rain lose the fog the add
  pass gave them. A clean version (band per span from the depth map, in the three span kernels,
  plus a fog pass over sprite pixels) would remove only the add pass, about 2.5-3 ms: dropped.
- Coarser far landscape (V4, cr01, same build): `--lod 12` (the default) 351 triangles, triangle
  phase 12.63 ms, 20.0 fps; `--lod 8` 279 triangles, 12.11 ms, 20.6 fps; `--lod 6` the same as 8.
  The phase follows the pixels (275,000, about 44 ns each), not the triangles: a coarser far
  level would not pay.

## 23b1's frame (2026-12-23)

- 23b1 on the V4 with the current build: 19.8 fps (cr01 19.4). Per frame: sim 20.4 ms (1.43 ticks:
  step 9.7 ms a tick, observe 2.1, tick_units 0.7, sound 1.4), landscape 12.9 (triangles 9.9),
  sprites 13.3 (drawn_world 3.2, billboards 4.1, glows and shadows 4.1, sort 0.7, draw 1.0),
  interface 2.9. Even at one tick a frame that adds up to about 43 ms (23 fps), so 30 fps here
  needs about 10 ms off.
- Unlike cr01, 23b1 is limited by the sim. Stack profile (pcstack, 30 s): the sim step is 29% of
  the run, and `update_projectile_flight` alone is 17.4%: `FlightProjectile::update` 7.8%
  (`move_object` 3.7, `trail` 2.0), `refresh_collision_objects_with` 4.3%, and the loop itself 3.6%.
- The collision list is rebuilt 2,980 times in 1,199 ticks (PC count), and 2,978 of the rebuilds
  find nothing changed: the whole cost is building the list to compare it. Living units' hash-map
  walk is a third of it.
- Billboards: 65 a frame, about 60 us each (`object_draw` and its inlined parts, `object_shadow`,
  and copying the 136-byte `BillboardInstance` about: memcpy under the billboards is 1.7% of the run).
- Shadows: the stamp costs 1.2 ms a frame for 2,600 mask pixels; the row kernel is 0.67 ms of
  it, so about half is per-row setup (`inside`'s four divides, `mark`) for 110 rows.
- `pcsamp.py --callers REGEX` (new) lists the nearest callers of the matching sampled functions.
- Kept: the unit sprites are built in place (`object_draw_into`, `MapMedia::instances_in_place`,
  `push_kept`) and the flight views are ordered through 8-byte keys instead of sorting the views.
  23b1: billboards 4.10 -> 3.73 ms a frame, drawn_world 3.17 -> 2.93, sprites 13.3 -> 12.7; fps
  unchanged (19.9, the sim limits it). Frames identical on the PC; film check clean.
- Kept: the projectiles' ground height is read straight from `FlightTerrain`'s corners (three
  corners, no closures): 23b1's step 10.03 -> 9.45 ms a tick, sim 20.9 -> 19.75 ms a frame,
  19.8 -> 20.3 fps (A/B, two pairs). Film check clean.
- Measured and not kept: counting the used record slots in 32-bit halves and splitting the count
  from the lowest free index, and growing the flight loop's index table in steps. Each saves
  samples in its own function, but builds with them ran 23b1's step 0.2-0.3 ms slower in three
  A/B pairs (unchanged functions such as `animate_object` took 2-3 times the samples: layout or
  cache effects on the 68080). Small sim changes need an A/B on the V4, not just a profile.
- Kept: the shadow stamp's row spans are stepped (`RowInside`: a quotient and remainder per bound,
  one divide per box instead of four a row). 23b1: stamp 1.24 -> 1.11 ms a frame.
- Looked at and left: the collision refresh (already tuned; what remains is walking the units, and
  rebuilding less needs a units-changed signal from the sim) and the sound manager's update (no
  part above about 0.1 ms a tick).
- Not done: skipping the unchanged collision-list rebuilds. 23b1's are unchanged only because its
  units stand still; in a moving battle the list changes every tick, and dirty tracking would
  reach all through the sim.
- Kept: the overhead map no longer compares the whole explored grid with the animator's each tick
  (`Map::after_tick`, ~0.5 ms a tick in 23b1, memcmp 1.4% of the run): `Visibility` counts the
  commits that add explored cells (`explored_rev`), and the map copies only when it moves. 23b1,
  two A/B pairs: observe (which times the map's update too) 2.17 -> 1.64 ms a tick, sim 19.5 ->
  18.4 ms a frame, 20.3 -> 20.8 fps.
- The "models" figure in m2view's report covers the glows' and shadows' laying and colouring
  too (23b1: 2.86 + 1.01 ms of its 4 ms; the models themselves draw nothing there).
- Glows and shadows cost about 150 us each laid (17 a frame in 23b1), spread thinly over the
  setup (cull, image cache, checksum, corners, row bookkeeping). The per-row timer and `mark`'s
  two divides (now a column table) were not it: stamp 1.11 -> 1.06 ms, laying unchanged.
- Measured and not kept: ordering the flight views through a table by record instead of sorting
  keys (sort 0.8% of the run in the profile). drawn_world did not get faster (2.90 -> 2.95 ms);
  the step and the shadows moved by 0.3-0.4 ms each in opposite directions (layout).

### 23b1's every-other-tick cost (2026-12-24)

- Odd steps in 23b1's battle took 6-15 ms more than even ones, the same in every run. Not the
  monsters (flat): about 14 trailing projectiles in flight each drop a trail piece every other
  tick, and each piece marked the collision list stale, so the next one rebuilt it: 14 rebuilds
  on those ticks, 1-2 on the others.
- A trail piece now marks the list stale only if it can be in it (it is solid) or its creation
  touches more than its own record (`CREATION_TOUCHES_WORLD`). Film check: same draws and end
  states for cr01 and 23b1.
- V4, two alternating pairs: step 9.4 -> 8.15 ms, sim per frame 18.6 -> 16.6, 20.7 -> 21.35 fps;
  battle steps (ticks 760-865) mean 19.0 -> 15.0 ms, worst 37 -> 28. Sprites read 0.7 ms higher
  in the new build, half of it in glow laying, which did not change (code layout, or other frames
  drawn).
- Still there: every 32nd step costs 6-10 ms more in 23b1's battle; not investigated.

### Function order, and 23b1's every-32nd-tick cost (2026-12-24)

- **Where functions sit in memory matters as much as their code.** Identical source ran 23b1's game
  step in 8.15 to 9.97 ms depending only on the link layout (likely the 32 KB instruction cache: the
  busy functions are several times that). Measured on the V4, 23b1, two pairs each:

  | layout | step | sprites | glow laying | fps |
  |---|---|---|---|---|
  | link order (0f3bb1f) | 8.15 | 13.4 | 3.2 | 21.4 |
  | every function on a 64-byte line (`-falign-functions=64`) | 9.97 | 12.2 | 2.6 | 20.6 |
  | hot functions by phase and density | 8.85 | 13.0 | 2.5 | 21.0 |
  | hot functions next to their callers | 9.05 | 12.3 | 2.4 | 21.45 |
  | the same, but the sim left in its own order (kept) | 8.33 | 12.5 | 2.4 | 21.85 |

- The kept order is `amiga/rust/hot-order.txt`, written by `amiga/tools/textorder.py` from a pcstack
  profile and applied by `m68k-amigaos-link` (`AMIGA_TEXT_ORDER=/dev/null` turns it off). Names that
  no longer exist are ignored, so it goes stale slowly; redo it after large changes.
- With all hot functions ordered, builds with and without a small sim change differed by 0.02-0.1 ms
  a step, against 0.2 unordered. The sim is not in the kept list, so sim A/Bs can still move.
- **Every 32nd tick** runs the map scripts, about 7 ms in 23b1: scripts 3.4, spatial groups 2, the
  rest the monster index and bookkeeping. `own_lists` and `combined` no longer build a list to filter,
  the second-level group search reads a compact table, and a run of appended parameters no longer
  copies the list or sums the parameter pool each time. Those ticks: 17.4 to 16.9 ms. The rest is
  spread thin.
- Tried and dropped: a buffer-reusing `monsters_in_cell_box`. Combat uses it too, and the build with
  it ran ordinary battle steps 0.6 ms slower.
- Retried the slot count and the stepped index table (dropped on 2026-12-24 as possible layout
  noise) under two layouts, two pairs each, 23b1: the step was slower in both (8.42 -> 8.50 ms with
  the kept order, 9.09 -> 9.29 with the sim ordered too), ordinary battle steps 14.6 -> 15.6 and
  17.9 -> 18.5 ms. Dropped for good.
- To judge a small change apart from layout, time old against new under two orders
  (`AMIGA_TEXT_ORDER=FILE`) and keep it only if it wins in both.

### Shadows and glows: one kernel for all rows (2026-12-25)

- `m2soft_glow_stamp` walks a flat overlay's rows itself (spans, samples, touched blocks); Rust only
  sets it up. Before, each row went through a Rust span and a call that saved ten registers. Four
  image offsets are made before four loads (an index fresh from the ALU stalls the load using it),
  the doubled image has 64-byte rows (no multiply), and four levels are added by one `paddusb`: 7
  cycles a pixel in `~/dev/vampire-probes/glowprobe.c`, against about 25 for the plain loop.
- A view square to the map gives a zero step along the rows, which always fell back to the plain
  walk: the rows outside are now trimmed first, and the kernel takes the rest.
- The four corners come from one projection and the overlay's two sides in clip space.
- `glowtest check` on the V4 lays 3,012 random overlays through the kernel and the plain walk: no
  byte differs. Two A/B pairs each: 23b1 21.7 -> 22.15 fps (laying 2.42 -> 2.05 ms), cr01 20.0 ->
  20.4 fps (2.44 -> 2.03 ms). `glowtest time-full`: 785 -> 324 us for its large shadows.
- A game-sized overlay (13 rows, 214 pixels) now costs ~9,150 cycles: kernel 3,900, image cache
  1,600, row-bound setup 1,250, corners 870. Tried without gain: fewer divides in the setup.

## The landscape's fog lookup (2026-12-25)

- The span loop with fog (`m2soft_mag_rows`, `m2soft_pend_row`) loaded each span's light through
  an index made by the instruction just before, which stalls the 68080. The index is now made
  first, the texture multiplies fill the gap, and the light goes from the map to Maggie in one
  `move.w`. V4, cr01, two pairs: triangle phase 12.8 -> 12.3 ms, 20.35 -> 20.7 fps. Same picture
  (but for the far band that changes from run to run with either build).
- Tried, not kept: the frame clear is skipped in every frame of 23b1 but none of cr01, whose view's
  far corner lands on the map's edge, so `covers_view` cannot prove it (`--cover-check`: no pixel is
  undrawn). Proving the view in 4x4 patches and clearing only the others left 2 of 16 to clear, but
  16 proofs cost 1.6 ms, twice the whole clear. With 6 proofs, kept while the camera holds still,
  the phase went 0.88 -> 0.37 ms, and the frame rate only 20.7 -> 20.8.
- The far band that changes from run to run is water: its wobble, and the fog map kept from the
  frame the camera stopped on, are at another step each run (one colour step in 4x4 cells). With
  `--fog-keep off` and the same last tick, frames are byte-identical, from either build.
- The fog raster's cell loop had the same stall, once a cell; each cell's table place is now made
  one cell before its load. V4, cr01: 5.15 -> 4.7 ms for a frame that rasters (`--fog-keep off`; a
  moving camera), 1.10 -> 1.01 on average with the camera mostly still (no change in fps there).
- The other kernels, by a script over the disassembly: no such stall in the sprite, shadow, fog add
  and model loops; one in the radix sort's histogram, for ~400 keys a frame (not worth it).

### Finding the rain drops (2026-12-25)

- Asked first: would keeping the static scenery's sprites between frames pay? No: listing them is
  0.24 ms a frame in cr01. The unexplained 2.7 ms of the "billboards" timer was `screen_streaks`,
  the search for the rain drops in view (the drawing is another 1.4 ms).
- On cr01 (counted on the PC) a frame looked at 100 repeats of the field, 361 grid parts and 979
  drops, of which 798 reached the screen-rectangle test (six multiplies), 132 passed it and 81 were
  drawn.
- The depth and rectangle tests are linear in the view coordinates, so each is now a number of the
  drop's own against a limit of its repeat's: six compares a drop. The largest numbers of a grid
  part, or of the whole field, reject it whole, in place of the float bounding spheres. Same drops
  in the same order (compared with the old function over 3,000 random cameras; the test that stays
  compares with the plain rule).
- The first version saved only 0.15 ms: `iter().zip().all()` became calls on the 68k. Written out:
  2.70 -> 1.48 ms, cr01 20.8 -> 21.4 fps (two pairs). Look for `jsr` in a hot loop's disassembly.

### Units and effects kept near the screen (2026-12-26)

- `on_screen`, the filter for units and effects, kept everything out to twice the view's half-size
  on every side. Now 1.4 at the sides and 1.8 below; still 2.0 above, for the ground glow of
  something flying out of view. 23b1: 57 effects a frame -> 35 (32 with the scenery's margin).
- Nothing in view is lost: over 19,500 frames on the PC, none of the 453,447 effects now left out
  had a sprite (its box doubled) or a ground overlay touching the screen. cr01 leaves out nothing.
- V4, 23b1, two pairs: sprites 11.85 -> 10.2 ms a frame, 22.05 -> 23.4 fps.
- Tried and dropped: one lookup of a unit's visual in place of four (sequence, flags, scale).
  cr01's units went 1.35 -> 1.41 ms, same fps. About 7,000 cycles a unit remain, spread thin over
  many small functions.

### Upstream merge, v0.8.2 (2026-12-26)

- 95 upstream commits. For the V4: the sim's explosion-scan and mesh-effect height fixes, team
  colours on corpses and body parts, sprites of units spawned during a mission, the owner's name in
  the status bar, orders on the overhead map. Film check (cr01, 23b1): same draws and end states.
  The two films do not show the sim fixes doing anything; a network game against an unmerged build
  could go out of sync where they do.
- Orders on the overhead map: a right click, an Option click, or a left click while a target is
  asked for gives the order at the map's point (`OverheadMapClick`, shared with the client).
  `--click-at S:X:Y:R` right-clicks. A right click on a bar no longer reaches the ground behind it.
- The merge first cost 23b1 1.3 fps (step 8.34 -> 10.02 ms a tick), for two reasons:
  - The per-tick object history looked up each unit's team colour (a BTreeMap and the combat
    record) though only projectiles and corpses read it: 10.02 -> 9.10.
  - `move_object`, `FlightProjectile::update` and `height_with` had landed on the instruction-cache
    lines of their caller, `update_projectile_flight`: the same code and the same number of calls,
    twice the time. The five functions (32.6 KB) are now pinned side by side at the end of
    `hot-order.txt`, and the rest of the list is redone from a new profile (its `m2view` closures
    are numbered, so they go stale): 9.12 -> 8.55 -> 8.07.
- V4, two pairs each, before and after the merge: 23b1 23.45 -> 23.6 fps; cr01 21.35 -> 20.9
  (drawn_world 1.53 -> 1.99 ms, sprites 15.0 -> 15.8; the order list comes from 23b1's profile).
- `mandrake-server`'s `bot_client` test fails now and then: 5 runs of 10 on plain upstream, 3 of 10
  here.

### After the merge: function order and network games (2026-12-26)

- `textorder.py` takes several profiles (`A.pcs,B.pcs`) and always adds the pinned projectile
  functions. An order made from cr01 and 23b1 together was timed and not kept: cr01 20.9 -> 21.0
  fps, 23b1 23.6 -> 23.15 (step 8.07 -> 8.46). The rest of cr01's 0.4 fps since the merge is about
  5% on nearly every sprite timer (sort, rain, shadows, unit billboards), with no one cause.
- V4 against the PC (`mandrake --net-host 3453 --net-map M --net-players 2 --headless`), both from
  this merge, 0 out of sync in each: 23b1 co-op 3,801 ticks (23 SYNC checks sent by the host), 23b1
  free for all 5,674 (34), 85gi 8,162 (48) with 27 units sent about by five overhead-map orders.
  No battle in any of them, so explosions in a network game are still untested.
- `--net-orders` needs a film of a network game: our two test films have one player's orders.

### Attack ground, and a fight over the network (2026-12-26)

- Holding Control (the attack-ground modifier) did nothing on the V4: the client's three
  `attack_ground_*` steps were never called. Now they are, in its order, so a Control-click (or a
  right click with `right_click = "attack_ground"`) attacks the ground, on the overhead map too.
- Dead units leave the selection after each tick: the status bar went on counting them, and orders
  still named them. The PC client looks to have the same fault (nothing drops them there either;
  not checked by playing it). Units that change id are followed, as in the client.
- V4 against the PC on 82ps, 26 attack-ground orders, dwarves throwing at the ground among their own
  thrall until only the dwarves were left: 3,290 ticks, 0 out of sync, team colours on the pieces.
  Scripted with `--key-at T:63:0.6 --click-at T+0.25:X:Y` (Control is needed again for each throw).

### Every control the client handles, checked on m2view (2026-12-25)

Went through all of `ControlAction` in the client against m2view. Missing, now there:

- **The tutorial (00tm) could not be played**: its map actions wait for the player to use each
  control (`sniff_polled_action`), and nothing told them. It stopped for good at its first lesson
  (tick 385, move forward or back). `Play::tick` now passes the held and pressed actions, input the
  tutorial refuses is dropped (the camera too), and `overhead_map_state` is set each tick.
- **Chat**: Y opened the chat line but typing went to the game's keys, and received chat was not
  shown. `Play::chat_event` types it; `console_lines` prints chat, players who left and alliances.
- The chat backlog (Up Arrow), the key table (F8, held), the frame rate (Forward Delete), the
  status bar (F6), Quit (Ctrl+Q), and a tap on Center Selection shorter than a tick.

Shared with the client in mandrake-hud: `net_lines`, `key_bindings::rows`, `Hud::chat_key` and
`finish_chat`, `MapState::engine_state`.

Guard, Rename and Rotate Units do nothing in the client's Myth II either. Not done: night lighting
keys, the replay HUD and the volume keys.

A network game's messages: the host's speed changes show the popup, a pause shows "SERVER PAUSED"
for as long as it lasts, and a lost host shows the game's own line for 4 seconds before the level
closes. The speed keys do nothing for a joiner. Checked against a PC host patched to send the
commands: 0 out of sync. The PC host lets only 30 ticks a second through at any speed, so a faster
game does not run faster on either side.

On the V4 (2026-12-26): the tutorial runs for a minute with scripted keys, and the key table shows.
Making the table took 3.4 s at the first F8; its drawing is now whole-number and done while the
level loads (1.1 s there, no stop in play; the same pixels). While it is held it costs 25 ms a frame.
Hiding a bar left the shadow and glow mask at the old view's height, so shadows sat at the units'
heads: the mask is made again when the view's size changes.

A co-op 23b1 joined from the V4 to the patched PC host: speed change, pause, resume, chat and a lost
host all shown, 0 out of sync over 1,198 ticks, 23.1 fps.

Open: one run (22da, 14 s, F8, F6 and the frame rate on) wrote its report and picture and then never
ended, with its memory still held. It was the build before the mask fix, started just after another
program had used Maggie. After a reboot the fixed build ended normally 6 times of 6 with the same
keys, singly and together (and once in the network game). Cause not known.

### The Wall (22da): gate shadows, a GCC bug, and the tile cache (2026-12-26)

- The "models" time in the report covers the shadows too: of its 18.7 ms the models are 5.2. The
  two animated models' shadows (the gate's) took about 6.5 ms: maps of 107 x 30 texels, of which 369
  and 93 are dark, all filtered. Each frame's map is now cut to its dark part, and the pieces of a
  large overlay that hold nothing are skipped. Laying 10.6 -> 6.5 ms, 9.6 -> 10.2 fps.
- Reeds on dry land had black dashes under them on the V4 only (every picture): GCC read a saved
  float back from the wrong bytes (`rust/bugs/caller-saves.md`). The link script now scans for it.
- The Maggie tiles were never found in the cache in solo games: the scenery, and so its painted
  shadows, comes from the game's seed. Every start encoded the map again (17.5 s) and left another
  2.4 MB file. The file now holds the map without those shadows, and only the blocks they touch are
  encoded again: 2.6 s (20.7 s the first time). Byte-identical to a full encode on 22da. The
  `m2tiles-*` files written before today are not read any more.
- 23b1 and cr01 lose a little (23.3 -> 22.9 and 21.1 -> 20.8 fps, two runs each). 23b1's is in the
  game step, whose source did not change, so probably code placement; `hot-order.txt` was not
  made again.

Open: one V4 picture of 22da had three dark strips on the grass, the water's colour, four texels
high. The tile file of that run was right (48 single blocks rounded differently from the PC's), and
the PC does not show them with the same seed. Six more runs with that seed: no strips, and no byte
of the tiles changed in memory during play. Perhaps Maggie's texture cache; not known.

Next on this map: game step 9.6 ms a tick (39 ms a frame at this rate), landscape 22 ms, the rest of
the shadows (the two animated ones still about 2.5 ms, colouring 2.6).

### The game step's bookkeeping (2026-12-26)

The Wall's 128 mostly idle units spend the game step in per-unit passes, not in any one rule (stack
profile, seed 2971822132). Changed, with identical results:

- `Fixed16` multiplies on the 68k by 16-bit halves in 32-bit steps; the 64-bit product was a call to
  `__muldi3`. Checked against the 64-bit form by a test.
- `Simulation::keep_checksum` (on by default): the per-tick state checksum, which walks every unit
  with 64-bit multiplies, is only for reports and tests. m2view turns it off.
- `record_object_history` finds an identifier's first monster in a table, not a hash map.
- The idle handler looks up its sequence headers only when a step or the sequence has ended, and the
  publish pass looks up morphed units only when there are any.
- The animator drops gone units by walking the two id lists together, not by a search a unit.

V4, two alternating pairs each: 22da 10.2 -> 11.0 fps (step 9.4 -> 8.45 ms a tick), 23b1 22.9 ->
24.3 (8.74 -> 7.52), cr01 20.8 -> 21.4 (4.05 -> 3.50). Film check: cr01 and 23b1 identical on the PC,
draw for draw; `m2replay` on the V4 reaches the PC's end states.

Left alone: `update_engine_monsters` builds and drops a default `EngineWorld` each tick (about
0.2 ms); a kept spare could carry state from tick to tick. Each unit is still found by hash three
or four times a tick (lend, history, publish, vitality).

### Unit shadows on the fast path; the fog row's alignment (2026-12-26)

- A shadow under a standing unit has intensity 0xfeff; the stamp kernel's four-at-a-time path
  started at 0xff00, so every one took the slow loop (20 cycles a pixel). From 0xfe00 up the image is
  now laid as it is, and below that the kernel scales two levels in one multiply, still four pixels
  a turn. `glowtest check` on the V4: 3,012 overlays, no differences from the plain code.
- Large overlays (gate shadows): rows step in integers, not two float conversions each, and a
  texel whose four neighbours are empty costs one look-up.
- The colouring pass takes neighbouring blocks in one call.
- **Fog pass 3.5 or 4.5 ms a frame by luck:** the add row was a `Vec<u16>` that the allocator placed 4
  past a multiple of 8, or not, from build to build; 64-bit AMMX loads from there are slower. It now
  starts at a multiple of 16. (Pinning the loop's own alignment made no difference.)
- V4, two pairs each, old and new: 22da 11.0 -> 11.35 fps (models step with shadows 14.05 -> 12.3
  ms), cr01 21.3 -> 21.8, 23b1 24.35 -> 24.2 (no step or drawing timer moved with it:
  noise).
- One run (23b1) taken for a start-up hang was neither: see below.

### 128-bit AMMX: which cores (2026-12-26)

This V4 is a Standalone (board 5); the newest core for it is STANDALONE_12900. The 128-bit cores
(12934 to 12981) are out only for the UniCorn (board 8). They drop 64-bit AMMX: `glow.rs`, `blend.rs`
and `fog.rs` use LOAD, STORE, UNPACK1632, PACK3216 and 64-bit PMULA/PADD on D registers and must be
rewritten for V registers first. `maggie.library`'s FPU code with BANK also gives wrong results there.

### A hang that probably was not one, and `taskpeek` (2026-12-26)

- A 23b1 run was reported as hung at start-up because its log on the PC was empty. `rsh` had only not
  written it yet: ended with TERM, it wrote 3 KB, up to tick 289. By the clock the V4 was reset by
  hand within about 30 s of that line, so the reset most likely ended a run that was fine. The
  same binary (rebuilt, byte for byte) then played 23b1 for 40 s 21 times over without a fault.
- Earlier "start-up hangs, nothing printed" may be misread the same way: the output says where a
  run got to only after the PC's `rsh` has ended, and not by KILL.
- `amiga/tools/probes/taskpeek.c` (run on the V4 while a program is stuck): its task's state,
  signals, code segments and stack; `amiga/tools/taskpeek.py` names the addresses. Tried on a running
  m2view. Next real hang: end the `rsh`, run `taskpeek m2view 4096`, then reboot.

### Ticks no frame shows (2026-12-26)

At The Wall's 11 fps a frame runs 2.7 ticks, and a frame is drawn from the last two. The profile of
the game step itself is now flat (hundreds of instructions, no stall to fix), so:

- `UnitAnimator::pass_over` stands in for `observe` and `tick_units` on ticks with two or more still to
  come in the frame: only renames and the team's sight are followed.
- `Simulation::keep_object_history` (on by default): m2view records the history only before a
  frame's last tick. Only drawing reads it.
- Sight: each monster looks once in 64 ticks, so only those due next are copied
  (`visibility_monsters_due`), not all of them every tick. Every client gains.
- `UnitAnimator::never_glide`: m2view never glides, so it keeps no strides.
- A network game prepares every tick (its pace is not known ahead).

Checked on the PC against an animator that observes every tick, three ticks a frame: 23b1, cr01
and 22da to tick 1800, 496,000 drawn units at three fractions and the sight buffers, no difference.
Film check identical. V4, two pairs each: 22da 11.2 -> 12.0 fps (sim 31.7 -> 26.3 ms a frame), 23b1
24.3 -> 24.5, cr01 21.75 -> 21.8.

### Float to integer casts, in the compiler (2026-12-26)

Looking at the 2.2 ms "sort" of The Wall's 99 sprites: two thirds of it was placing them, with library
calls for `floor` and `round` and, as everywhere in the drawing code, casts to i32 that each cost
three float compares (about 15 cycles apiece).

- The 68080's `fmove.l` saturates by itself (`tools/probes/fpsat.c`): 8 cycles a cast against 52.
  A patch to the GCC backend uses that: `rust/cg-gcc/README.md` (what, why, how to build).
  `env.sh` picks the patched backend when it is built. `rust/casttest`: 401,344 casts, none wrong on
  the V4; the stock backend had the infinities wrong.
- **The 68080 says an infinity is not equal to itself** (`fcmp` gives unordered), so `is_nan` is
  true for infinities on the V4. Not reported upstream yet.
- V4, two pairs each: 22da 11.9 -> 12.4 fps, 23b1 24.2 -> 25.1, cr01 21.8 -> 22.35. Pictures alike, both
  films reach the PC's end states.
- `EngineView::view_coords` and the sprites' quad bounds round without library calls: the sort step
  2.07 -> 1.78 ms, but 23b1 lost 0.5 fps to code placement.
- So `hot-order.txt` is made again, from profiles of all three maps together: 22da 12.4 -> 12.65, cr01
  22.25 -> 22.5, 23b1 24.8 -> 25.3. An order from 23b1 alone was worse on all three, 23b1 included.

### The landscape is near Maggie's limit; two attempts at the reflections (2026-12-26)

- 23b1 paints 271,000 landscape pixels: 8.4 ms at Maggie's 31 ns each, and its triangles take 9.9 ms in
  all. The Wall's 15.5 ms hold the models' reflections too (`between`), 82% of whose pixels the dry
  land then covers.
- Skipping reflected triangles that are seen over dry ground (a table of the wet cells, tested where
  the lines of sight cross the water): exact pictures, but the triangles it skips there drew no spans,
  and building the table took seconds. Dropped.
- Drawing the reflections farthest first without depth: 0.4 ms off the phase, nothing on the fps.
  Dropped.

### A bot that plays the maps (2026-12-26)

`amiga/m2bot` plays solo games without a screen, with the commands a player's clicks give: all it
commands go for the nearest enemy, again every 3 s; when nothing dies for a minute, another target
or a walk. Each game runs in its own process (a crash or a hang costs only that game), and its film
is replayed and must reach the same state. `m2bot DATA --seeds 3 --out DIR`; `results.tsv` has a row
a game, and the films are there for the V4 to replay (`m2replay`, `m2view`).

First round, all 47 maps, three seeds, the easiest difficulty, at most 20 minutes of play each: 141
games in 190 s, no crash, hang or engine stop, every film the same. Won (end code 1): 01, 02 and 11
every time, 24 twice in three. The multiplayer maps do not end when played solo; in 00 the bot gets no
units to command. `m2bot DATA --actions MESH` lists a map's script: town gates (`le3e`) goes on with no
enemy left because its endings wait for the kidnapped villagers to be brought back through the gates
(actions 35601, 35607, 36924), so the bot needs a plan for it.

### Model surfaces that lie in the ground (2026-12-26)

Landing (10la) had a black strip beside each ship. The landscape has holes there, filled by the ship
models' own surfaces of the original's category 2, which `build_mesh` skipped. They are now kept apart
(`Mesh::ground`) and drawn between the landscape's water and its dry land, before the reflections
(`ModelScene::draw_ground`). Same picture as the PC client; seen on the V4. 22da 12.6 -> 12.5 fps, cr01
the same, 23b1 25.4 -> 24.9 (no such surfaces there: code placement).

The first build with it did not link: `xfspill.py` caught a float (`eg` in `draw_items`) read back wrong
after a call, now kept as bits. Still different from the PC: a model's reflection is cut off near the
shore (22da's house), where a triangle has a dry corner.

### Long ticks in the bot's games (2026-12-27)

The V4 replayed the bot's 47 films of seed 1 (`m2replay`): 46 the same as the PC. 86mf ended out of
sync once and was the same in the next 5 runs, so something on the V4 goes wrong now and then; not
found yet. Averages 4-17 ms a tick, but 10la 24.5, 24b2 27.6 and 22da 31.1, and single ticks of up to
0.9 s in the middle of a game (83kg and 83ta: 1.3 s, tick 0). `m2replay --slow US` lists the long
ticks and `--mark T,..` runs chosen ticks through one function, for callgrind's `--toggle-collect`.

Causes, and the instructions of the ticks concerned on the PC:

- Mass orders: the path searches of all the units fall in one tick (86mf 3511). The open list is now
  a stack per total with a bitmap (the same order as the heap: lowest total, newest first), the eight
  neighbours are tested against the visited map at once, and a search that has reached its 1,023 nodes
  stops when the rest cannot change its end. 60.6 -> 35.4 M. A test compares it with the plain `search`.
- Hundreds of flying pieces (24b2 1711-1718: 103 -> 48 M; 22da 5426-5428: 49 -> 17 M). A splash
  rebuilt the collision list just before marking it stale; the walk to the next record listed all
  records again whenever one had been replaced; "is any of them solid" looked at every record after each
  burst, and now only at the new ones (`RecordList::pushed_since`).
- Each explosion looked up each victim again among all the records, also when nothing had changed since
  it listed them (24b2 2033: 15.8 -> 7.8 M).
- A unit shown by a script copied its whole `.256` tag to read headers the world already has (24b2 3936:
  38.6 -> 3.0 M; 22da 5472: 9.3 -> 2.0 M). The same at map load.

All 141 bot films and both reference films (draws and end) are the same as before; 94 of the bot's also
in a build with `identity-checks`, which compares each shortcut with the long way.

On the V4 (`m2replay`, nothing drawn, all seven end in the PC's state), before -> after:

| Map | ms a tick | Longest tick, ms |
|---|---|---|
| 24b2 | 27.6 -> 24.5 | 725 -> 368 |
| 22da | 31.1 -> 28.7 | 554 -> 264 |
| 10la | 24.5 -> 21.9 | 496 -> 224 |
| 80tr | 11.6 -> 10.4 | 507 -> 447 |
| 84tf | 8.1 -> 7.6 | 531 -> 475 |
| 83ta | 21.5 -> 19.5 | 1300 -> 1164 (tick 0) |
| 86mf | (17.2 after; the run before went out of sync) | 929 -> 808 |

The explosions gained most. Mass orders (86mf 3511) gained far less than the PC's instruction count
says, so something other than instructions costs the time there: to be profiled on the V4.

**Tables copied to the stack.** A profile of 86mf 3511 on the V4 alone (`pcstack`, the 0.8 s around it)
had 25% in `memcpy`: rustc's GCC backend copies a `const` array to the stack at each look-up with a
variable index, 512 bytes (`AROUND`) for each cell of a path search and 64 (`DIRECTIONS`) for each
neighbour. LLVM does not, so callgrind on the PC cannot show it. The sine, cosine and tangent tables
(2-4 KB) had it too, in the sound and the map view. They are `static` now; `amiga/tools/constcopy.py`
lists such copies in a binary. After it, on the V4: 86mf 17.2 -> 16.3 ms a tick, longest 808 -> 536;
24b2 24.5 -> 23.9, 368 -> 347; 22da 28.7 -> 27.5, 264 the same; 84tf 7.6 -> 7.5, 475 -> 472.
The 141 bot films and both reference films are the same.

### The exit crash, and Maggie's sink (2026-12-27)

A run of 22da that never exited turned out to have crashed on its way out: a "Software Failure"
window (8000000B) was open on the Workbench, waiting for a click. `main` had swapped back to the
shell's stack with a saved pointer whose upper half had become 0, so its last `movem`/`rts` read
garbage. Checks at every step placed the write in the last `flush_tails`, and its address was the
*previous* run's sink + $A4.

- **Cause:** `__amiga_rt_maggie_sink` was declared in Rust as returning `*mut u32`. gcc returns
  pointers in d0, Rust reads them from a0 (the rule at the top of `amiga_rt.c`), so since
  2026-12-20 the "sink" was whatever a0 held: a place in the program's own variables. Every frame's
  tails went there, and the last one was delivered by the next Maggie program into its memory.
  It returns `usize` now. The earlier note that a sink shared by the landscape and the sprites hangs
  Maggie came from the same mistake and says nothing about Maggie.
- `amiga/tools/ptrreturn.py` finds such calls in a binary, and the link stops on one.
- The runtime keeps a second copy of the saved stack pointers, uses it on a difference, and prints
  "STRAY WRITE" with the memory around it.
- The sequence that hit 7 of 8 times (the old build on 22da, then a 23b1 film) is clean 3 of 3 with
  the fixed build, and its sink is a block of its own.
- An empty output or a program that stays in `Status` may be a crash: look at the Workbench first.

### Path search, code placement and the wheel tool's deadlock (2026-12-27)

- The plain part of a search step is a function of its own (`expand`), so a 68k keeps it in registers;
  fire, the window's border, the goal and the last nodes stay in `search_scratch`. 86mf's ticks with
  mass orders are 6% shorter on the V4 (3511: 536 -> 500 ms). Films, draws and the plain search agree.
- **22da lost 0.4 fps (12.6 -> 12.2) from code that had not changed.** The samples sat on the first
  instruction after calls and returns: instruction cache misses. `tick_artifact_timer` had landed on
  the lines of its caller `update_monster` (0.08 -> 0.33 ms a tick). `hot-order.txt` left the sim out,
  so its layout was chance. `amiga/tools/simblock.py` now picks the sim's hottest functions that fit
  30 KB, for the top of that file. Step, ms: 22da 8.17 -> 7.77, 23b1 6.39 -> 6.18, cr01 3.51 -> 3.28;
  fps 12.15 the same (its landscape drawing took 0.5 ms more), 28.1 -> 28.35, 21.55 -> 21.8.
  A block with `update_monster` (9 KB) in it gained less.
- **A start that hangs for good can be a deadlock with ApolloWheelUSB 0.1i** (CoffinOS starts
  `C:ApolloWheel.driver`). `taskpeek` had m2view waiting in OpenScreen for rtg.library's lock with
  Forbid nested, and the lock's one shared holder was the wheel tool, asleep. Intuition stays locked,
  so nothing that lists windows works either. `C:ApolloWheel.driver STOP` ends it until a reboot;
  m2view reads the wheel itself.

### Pictures against the PC client's (2026-12-27)

`m2view --shots T,T,..` runs a film on a clock of its own and saves a picture and its `camera:` line at
each tick; the client draws the same with `--headless --ticks T --view-camera ... --fog engine
--lighting off --water off --sampling software --screenshot`. On the PC (the port with its stand-in for
Maggie), 47 bot films, ticks 60/900/1800/3600, about 5 minutes. Units, camera and scenery agree. Found:

- **No ground marks at all**: blood, scorch marks, footprints in snow (`apply_stain` in the client).
- The landscape's coarser levels of detail show near the camera: flattened hills and islands (87lb,
  21md, i_do), and a torn edge in 13td's crevasse at tick 60.
- To look at: fogged trees lighter than the client's (cr01), the foreground greener (cr01).

### Ground marks, and the battle events' sounds (2026-12-27)

- Blood, scorch marks and footprints (`--marks on`, the default). The sim's events go through the
  client's `landscape_edit`, now in mandrake-sprites, into the landscape's texels (kept: 2 bytes a texel);
  `m2soft::marks` gathers what changed by 32x32 squares and `MaggieLandscape::patch` encodes those
  blocks again, at most about 2,048 texels a frame. The colour blend table takes the V4 5.7 s to make
  and is kept in the cache folder, one a palette. Pictures match the client's (87lb, 89sn, 23b1).
- V4: 23b1 27.5 fps with and without. 87lb with the bot's battle, 16 marks a tick: 3.4 ms a frame to paint
  and 5.9 to encode (8.9 before the shadows were looked up by square), 5.5 fps against 5.8; the game
  step is what holds that film up (111 ms a frame).
- With `--mip on` the smaller levels keep the unmarked ground. A restored game replays its marks (not
  tried yet). The client's local projectiles, which leave stains too, are not in m2view.
- **The events' own sounds never played on the V4**: `m2replay::step` threw the tick's events away and
  `Sound::after_tick` then asked the sim for them. `step` returns them now.

### Big battles: the game step (2026-12-27)

87lb runs at 5-6 fps in the bot's battle because the step takes 25 ms a tick. Two shortcuts that hardly
ever applied (counted on the PC over 2,300 ticks):

- 66% (87lb) to 99% (24b2, 303 records a tick) of the flying records took the slow path, taken out of
  the list and put back, because their cell had media or they lay in it. A move needs the world only
  when it goes into or out of media: `FlightTerrain::move_crosses_media` tells, as `move_object`'s first
  part (checked against it on every move in `identity-checks` builds and by a test).
- `EngineSpawn::projectile_mut` set `flights_has_solid`, so after any new projectile each unit's box search
  walked all records for solid ones for the rest of the tick. Nothing that asks makes a record solid.

V4, first 2,300 ticks, nothing drawn: 24b2 59.2 -> 49.7 -> 44.8 ms a tick, 87lb 24.4 -> 22.3 -> 21.9. 141 bot films,
94 of them self-checking, and both reference films the same.
Next: of the collision list's rebuilds, about 80% find nothing changed (87lb 3,271 of 4,131).

**In the game** (m2view, V4, before -> after both): 24b2 3.5 -> 4.3 fps (step 51.6 -> 37.8 ms a tick), 87lb
6.0 -> 6.6 (21.5 -> 18.0). The ground marks had cost 22da 4.5 ms a frame, footprints all over the map that
nobody sees: a square out of view now waits until it is in view (`GroundMarks::encode`'s `view`), 11.2 ->
12.5 fps. Pictures identical on 87lb and 89sn. In a battle in view they still take 5-6 ms.

### Big battles, second round: definitions, reach and phases (2026-12-27)

- The flight loop looked a record's definition up in a hash table four times a tick.
  `FlightDefinitions` keeps the few kinds a tick meets.
- `object_hits` copied a monster's and its definition's views before it looked how far away it was.
  `monster_out_of_reach` passes over those that neither radius nor the overlap rule could reach
  (`identity-checks` builds and tests look at them all the same and assert it).
- **Those two made the step 5% slower on the V4**, all of it in functions that had not changed
  (`animate_object`, `FlightProjectile::update`, `height_with` up to twice their time): instruction cache
  misses again. `amiga/tools/phaseorder.py` replaces `simblock.py`: it takes stack profiles of replays
  (24b2, 87lb, 22da) and puts the functions of each phase of a tick (units, flight, the rest) together,
  most samples per byte first. Run it after `textorder.py`.
- Replays on the V4, 1,500 ticks, ms a tick (before / the two changes / with the phases): 24b2 40.2 / 42.9 / 37.0,
  87lb 18.4 / 19.4 / 17.1, 22da 16.7 / 17.7 / 15.1. In the game: 24b2's step 37.9 -> 35.95, 23b1's 6.15 -> 5.8.
- Before believing a timing of a changed sim, compare the builds by function: a change elsewhere is placement.

**Third round.** 10% of 24b2's step makes the splashes of units that fight in shallow water. The record lists
now keep how many indexes are in use (`UsedIndexes::distinct`; each particle counted 3 x 1,024 bits twice), and
a splash asks its source for its monster instead of searching the list twice. The functions concerned
take 0.9 ms a tick less in 24b2, but the whole only 0.1 (36.9; 87lb 17.3, 22da 14.9): the rest went to
instruction cache misses elsewhere. In the game: 24b2 4.5 fps (step 35.4 ms), 87lb 6.6, 22da 12.6, 23b1 28.6.
- Dropped: ordering the sim by simulated annealing so that sampled 64-byte lines overlap less. Its own
  measure halved (11.4% -> 6.0%), the V4 ran 10-20% slower. Perhaps because PC samples show the lines that stall,
  not all that run.
- What is left in a battle is many functions of 1-3% each, and 150 KB of code for a 32 KB cache.

### The ground's shape (2026-12-27)

- The far landscape's fans (`--lod 12`: 10-cell tiles drawn as one fan past 12 cells) covered nearly
  the whole view, as the camera sits about 24 cells back: flattened hills, 13td's torn crevasse.
- Now one mesh, simplified when the map loads (`m2soft::simplify`, `FastLandscape::simplified`),
  whatever the distance: each tile keeps the points that hold its ground within `--lod` cells of
  height (default 0.25) of the map's. Points along a shared edge are chosen the same way from both
  sides (no cracks), and the shore's points all stay. No side is longer than 4 cells where the
  mesh allows: without that limit flat ground near the camera smeared (Maggie's textures have no
  perspective within a triangle).
- Kept in the cache folder (`m2ground-*.bin`): making it takes 4 to 13 s on the V4, once a map.
  Raise `VERSION` in `simplify_cached` when the simplifier changes.
- Against the client's pictures (47 bot films, 186 pictures, pixels far off): 2.86% before, 1.72%
  now; 98 pictures better by over 0.5 points, 3 worse (`code` and `80tr` at tick 60, `ink3` 900).

| V4, m2view | fps before | now | triangles sorted a frame |
|---|---|---|---|
| cr01 | 21.7 | 20.4 | 391 to 589 |
| 23b1 | 28.6 | 29.5 | 304 to 279 |
| 22da | 12.5 | 12.4 | 558 to 594 |

  A height of 0.1 looks no better by eye and costs cr01 4.6 fps; 0.35 bends footprints in snow.

### The ground's colours (2026-12-27)

- First comparison of the V4's own frames with the client's and the PC stand-in's (m2view `--shots`
  over rsh, the same films and ticks): 0.0% of pixels far off the stand-in's.
- cr01's green tint was the stand-in's only: it rounded down to RGB565 twice more than Maggie does.
  It now filters and lights at 8 bits and rounds once (`maggie::sample`, fitted to V4 frames).
- Maps without fog were 3 to 6 levels too dark on the V4 (rounding down in the DXT1 colours and
  again in the frame; with fog the fog's added colour makes up for it). Their ground tiles are now
  encoded a little brighter (`maggie::LIFT`): within 1.4 levels a channel on 23b1, 84tf and 22da
  (one, 22da at tick 900, 1.9 in red), at no cost a frame. New `m2tiles-*.bin` files, once a map.
- **Sprites' own fog**: the fog's colour is added from a map with one entry a 4x4 pixels, the
  ground's, so a tree's crown took the fog of the hill far behind it and went pale. A sprite now
  writes its own entry into the cells whose middle pixel it covers (`fog::cover`, reading the
  page's DXT1 bits), where it is enough nearer than the ground to see; `apply` puts the ground's
  back. V4, cr01: 20.4 -> 20.2 fps (copying the whole map instead: 19.8). Smoke and arrows
  still take the ground's.
- All 186 pictures against the client's, mean difference in levels: 9.7 (with the old ground), 8.8
  (the simplified mesh), 7.6 now.

### Plans for the campaign (2026-12-28)

- `m2bot` follows a plan a map (`amiga/m2bot/plans/MESH.txt`: go, march, clear, guard, hunt, kill,
  hold; `--plan FILE` tries one). With a plan each unit fights the enemy nearest to it, and leaves one
  it has not finished in 40 s (behind a wall). `--actions MESH` lists the units too: the script's
  unit numbers are the game's.
- le3e (Town Gates): `guard 10190`, Rurick, who leads the way home: 9 of 10 won. ink3: `kill 10102`,
  the Baron, ignoring his guards: 10 of 10.
- thkm: the pathfinder dwarf joins across the river and alone slips past the patrols to the
  drawbridge's winch (`only`, `kill 10259`); then all through the castle by waypoints. 5 of 10; lost
  when a patrol gets him.
- neme: a run past some 180 enemies, round the rivers and over the bridge; the dwarves waiting there
  blow it up (`blast`: a satchel, then throws) with Garrick across. 5 of 10.
- `route.py` finds a plan's waypoints: `m2bot --actions` prints the ground by cell, `#` where a
  unit of the player's cannot walk (its own terrain table; trees, fences and in neme also
  rocky ground), as the game's own path search does not find a way round a river.
- Easiest difficulty, won at least once, of 26 maps: l1, cr01, le3e, thkm, ink3, neme, 10la, 11an,
  14tr, 17dm, 24b2. 03hp (deer in four waves): the bot gets out of the gates and kills half.

### The campaign by mouse and keys (2026-12-28)

- `m2view --menu --bot [--bot-wins N] [--fast]`: the bot starts a new game on the easiest difficulty
  and plays on from level to level, again after a loss (it stops at the eighth in a row). `m2bot`'s
  player decides (`m2bot` is a library too now; `Order`); `hands.rs` does it as raw screen events: the
  view through the overhead map, or the camera's keys where the map is unexplored; units by click,
  Shift+click, a box round those behind something, or Return; then a click on the enemy or the
  ground, Control held or T first for explosives. `--play MAP --bot` plays one map.
- An enemy the player cannot see is walked toward, not attacked.
- PC, twice from New Game: l1, cr01 and le3e won without a loss, with briefings, cutscenes, reports,
  progress and veterans. ink3 3 of 3. thkm (winch destroyed by mouse, then lost; 0 of 7) and neme (1 of
  6, five of them before the last fixes) are harder this way: selecting takes time.
- V4, real time, no sound: l1, cr01 and le3e won in one run from New Game, no loss, no fault, clean
  exit. Frame rates over whole missions: l1 6.5 (a frame: rules 54.6 ms at 14.3 a tick, sprites 63.9,
  landscape 21.0; 260 sprites and 88 shadows drawn), cr01 6.5, le3e 12.5. cr01's parts add up to
  78 ms of its 154: the rest is mostly the bot finding where to click (`Hands::act` picks as the
  mouse does), so time maps with a film, not with `--bot`. In l1 that is about 11 ms a frame.
- After a loss the menus load the level's autosave (Last Saved Game is the default button); the bot
  plays restored games too, from a slightly different moment each time. thkm by mouse: 0 of 11 so far.

### l1's battle (2026-12-28)

- Test scene: a saved game at tick 10084 of l1 in the village's fight (`--restore`), 182 sprites, 82
  shadows, a house filling a third of the view: 6.3 fps. A frame: rules 58 ms (4 ticks), sprites 74,
  landscape 20. The opening and empty views of l1 run at 10-14 fps; `--play l1` finds the map now.
- Model triangles with a large depth range (near walls and roofs) have their own kernel,
  `m2soft_p_rows` (`PRows`: q, u/w, v/w by planes, two divisions for u and v, one for both steps);
  the Rust loop took about 870 cycles a span. Village view: 28.2 -> 25.2 ms of triangles. Same
  picture but for a few pixels.
- Models' textures: one an image (`Layout::Exact`), not a shared 1024 page: 25.1 -> 24.5 ms. The page
  was not the cost I took it for. What is left is some 5,400 spans a frame at about 1 us each, and
  Maggie's fill. Joining a wall's two triangles into one quad would save a span on many rows.
- `UnitShadowCache` (the client's) was never passed by m2view: resting debris had its shadow made
  again every frame. With it, and `permuted_cores` in a `FastMap` (SipHash took 2 ms a frame): the
  battle's unit billboards 16.8 -> 13.0 ms.
- `take_cells_change` runs nearly every tick on a map with an animated model: one shared `ModelGrid`,
  the cells in one pass, no new vectors: about 0.3 ms a tick. Reference films and 141 bot films the
  same.
- Together, the battle 6.3 -> 6.7 fps, 22da 12.4 -> 12.6, 23b1 and cr01 unchanged.
- Seen once: 22da failed at start on the V4 with the old build ("tris.iter()... < land.points.len()",
  fast.rs), on numbers that had passed a bounds check just before; the next six starts were fine.
  Memory overwritten by something, as perhaps in the 86mf mismatch and the dark strips.

### The still camera (2026-12-28)

- While the camera stands, the landscape and the models look the same from frame to frame, but were
  drawn again each time (47 of 143 ms in l1's battle). `m2soft::still` keeps their picture: a frame
  is a copy of it (2.9 ms), the shadows and glows over that, the models' pixels put back where the
  shadows ran over them (by the models' depths, which stay), then the sprites.
- Plans: `Draw` (the camera moved, or a model changes every frame), `Keep` (draw and save),
  `Ground` (only the ground changed: draw it, paste the kept models over it), `Restore`.
- What changes the ground under a still camera: marks (nearly every tick of a fight), drawn every
  0.5 s then (they are still encoded into the tiles every frame); the water, moved every twentieth
  of its shortest wave (6 ticks on most maps). With `--shots` neither waits.
- Reflections and the models' ground surfaces have their own depth buffer (600 KB, made when first
  needed), so that the models' own depths last.
- Fog needs nothing: its map was kept already for a view that stands.
- Pictures with `--still on` and `off`: the same to the pixel, 138 of them on 34 maps (22 used
  the kept picture): water, fog, reflections, l1's saved battle.
- V4, the camera standing, off -> on: l1's battle 6.9 -> 11.6 fps, 22da 12.9 -> 19.2, 87lb 17.4 ->
  22.9, cr01 19.4 -> 28.5, 23b1's film 27.9 -> 47.9. Nothing changes while the camera moves, or in
  l1's opening, where it follows the action until the player takes it.
- Ideas left: the overhead map every other frame, resting debris's sprites kept, water only where
  it is seen.

### Looking for the memory overwrite (2026-12-28)

- The start-up failure ("a corner past the points", `fast.rs`): 3 times in some 1,344 logged starts on
  the V4 (l1 and 22da among them), always the same check, before anything is drawn.
- `m2soft`'s `soak` program repeats the start-up work without screen or Maggie and compares. On the V4,
  core 12900:

  | Part | Rounds | Wrong |
  |---|---|---|
  | memory (m), compare per corner (c) | 567, 866 | 0 |
  | load the map (d) | 283 + 642 | 1: one texel word |
  | its two halves alone: read the tags (f), colour the map (s) | 2747, 1021 | 0 |
  | build the landscape (b) | 231 | 5, all with the same other result |
  | CPU registers held over task switches (r) | 838 | 0 |
  | FPU registers, 53-bit doubles, the same way | 838 | 18,026 of 419,000 holds |

- **FPU registers lose the low bits of a double at a task switch or interrupt** (`fmovem.x` keeps about
  48 bits; the knowledge base has it for cores 12830-12841, it is still so on 12900). `f32` values
  are safe. Most likely the reason for the 5 landscape builds: a near-tie in the simplifier. Both results are
  valid ground.
- So the sim must not decide anything by a double. `knockback_impulse`, the run bonus and
  `velocity_angles` now use integers that give the doubles' results (`f64_ratio_scaled`, tested
  against `f64`), and the trigonometry tables are `mandrake-math`'s baked ones. Not the cause of the
  86mf mismatch as far as known: the first two never run in that film (the other two not checked).
  Left: the weather's `cosine_step`/`transition_cos` in `particles.rs`.
- **Not explained:** the one wrong texel word, and the start-up failure. Too rare to catch by repeating
  (a word in 925 loads). `FastLandscape::build` now says what it found (on stderr, with a second look) and
  builds again, up to three times, instead of ending the game.
- 2026-12-29, caught once in 47 loads (08li), and the second build was good: the game went on. The
  report: a corner `73d4` where its neighbours (`63d3`, `63d4`) call for `63d4`, still so after the
  data cache was flushed. **One bit flipped** (`$1000`), in a word copied like the others: more like
  a memory or bus error than a stray write of the program, which would hardly change one bit. Not
  proved. The same day's texture files show no damage: 441 files, 63 MB, made on the V4 are the PC's bit
  for bit.

### Debris at rest (2026-12-29)

- l1's battle, a fresh profile with the camera still: units and objects' sprites 11.1 ms a frame, the
  list of what to draw 5.9, shadows about 5.
- `UnitShadowCache::keep_resting_sprites` (m2view only): an object at rest keeps its sprite, by object
  number, while the object and the camera stay the same, unless it bobs, is velocity aligned or
  lies in a cell with water or a mirror. Checked by making every reused sprite again (over 90,000, none
  different). 11.1 -> 6.4 ms. Nothing is kept while the camera moves.
- `each_projectile_view` and `push_kept_objects`: a map's objects are no longer all copied three times to
  drop those off screen. A first version with chained iterators was 3 ms *slower*: each `next()` moves
  the 130-byte object by memcpy. 5.9 -> 5.1.
- The new code moved the rest, and The Wall lost 0.8 fps in functions that had not changed. The order
  list is now the old sim block, then `textorder.py` on this battle, then the old list's rest; the
  shadow kernels have a section of their own (`.text.m2soft_glow`), placed after `GlowMask::add`.
- V4, before -> after: l1's battle 11.7 -> 13.0 fps, 22da 18.9 -> 18.8, 23b1 46.0 -> 46.1, cr01 34.0 ->
  33.0 (every layout with the new code tried: 33.0-33.5).

### The game step in l1's battle (2026-12-29)

- The step is 30% of the profile and flat; what could go was fixed work each tick.
- The map's cells (l1 has an animated model, so nearly every tick): `SharedMeshCells` and `SharedVec` keep
  the span of cells written (`CellSpan`), and `take_cells_change` copies only that. Any write but through
  `quiet_mut` counts as all. Tests and `identity-checks` builds compare every copy with the whole.
- `MonsterIndex::build` keeps the last tick's order and sorts only the monsters whose link changed.
- V4, two runs each: l1's battle 13.85 -> 14.35 fps (sim 31.5 -> 27.9 ms a frame), 22da 18.95 -> 19.35,
  cr01 33.85 -> 34.1.
  141 bot films, self-checking, and both reference films the same.
- Not done: a new code order from fresh profiles. During the 23b1 profile the V4's screen flickered with
  "ghosts" and it was unplugged; cause unknown (this build and the V4 itself both possible).
  Later that day the same film and some 40 other runs without the profiler were clean, and 56 minutes
  of `amiga/tools/probes/memtest.c` found no error. The profiler has not been run since.
- Loading a save replays the game: `Restore::step` no longer records the drawing's object history
  but for the last ticks. With the above, l1's save (10,085 ticks) 119 -> 96 s.
- Tried and dropped: a box search (`fill_objects_in_box`) that walks the cells by rows and leaves out
  what is not solid. The save loaded in 90 s, but play was slower in every version (22da 19.4 ->
  19.1 fps, cr01 34.1 -> 33.4), also with its name in the code order and its rare cases moved out
  (7 -> 3.8 KB). The reason is not known; code placement is a guess. A profile of cr01 would tell.

### Specks of shadow (2026-12-30)

- In l1's battle 82 shadows a frame are on screen; most are scraps and arrows of 4 x 4 texels or so
  that cover under 9 mask pixels. `GlowMask::speck` lays those as an even box with the image's whole
  strength: no kept image, no corners, no sampling. About 47 of the 82 go that way.
- The kept images' checksum reads words in the CPU's own order (it swapped each one's bytes).
- V4, two runs each, before -> after: laying the shadows in the battle 4.94 -> 4.11 ms a frame (before
  the checksum change). Frame rates with both: battle 14.5, 14.5 -> 15.0, 14.6; 22da 19.9, 19.8 ->
  19.6, 19.6 (it has no specks: drawn_world, not touched, went from about 3.7 to 4.0 ms); cr01 34.0,
  33.9 -> 34.1, 34.3. Placement again moves other steps by as much as the change gains.
- Pictures: 23b1 and cr01 identical; the battle's differ in about 790 pixels, by 33 of 255 at most.

### Objects off screen, and hot functions that wander off (2026-12-30)

- `drawn_world_kept_into` made a view and a `DrawnObject` for every loose object on the map each tick
  and then dropped those off screen. It now asks first (`Cull`: the filter and the view it stands for,
  which is part of the cache's key); `each_projectile_view` takes the filter.
- Placing sprites in the engine's view uses axes scaled once a frame; the water heights are a function
  apart (in line, GCC lost a float there; the link check caught it).
- V4, two runs each: l1's battle 14.3 -> 14.4 fps (drawn_world 6.6 -> 5.85 ms a frame, but the
  billboards step 6.5 -> 7.3 with the same source), 22da 19.4 -> 19.75, cr01 34.1 -> 33.9 (as good as
  the same). 17 PC pictures identical, both reference films the same.
- **Why unrelated code got slower**: `hot-order.txt` names some of `run`'s closures by number. A
  closure added in `run` renumbers those after it, and hot ones are linked among the cold code. The
  first version did that: laying the shadows, not touched, went from 0.70 to 0.94 ms for its first
  step alone, and 22da from 19.4 to 19.05 fps. `amiga/tools/hotclosures.py` now stops such a link.
  It does not explain the dropped box search: that build had the closures in place.
- Tried and dropped: comparing a shadow's kept image once a frame, not once a shadow. The images are
  too small for it to save anything.

### Loading time (2026-12-29)

Seconds from the start to the last loading step on the V4, `--log` (its lines now carry the time):

| Map | Before | Now | Now, first time |
|---|---|---|---|
| l1 | 45.0 | 29.0 | 90 |
| 22da | 63.0 | 34.8 | 126 |
| cr01 | - | 24.5 | 50 (after the other two) |

- Sprites were 20 of l1's 45 s and 39 of 22da's 63 with the finished textures in the cache: every
  image was decoded to RGBA (9 s on 22da), hashed for the cache file's name (7.8 s) and searched
  for soft alpha (7.7 s). `SpriteAtlasBuilder::deferred` keeps the bitmaps and palettes instead;
  the texels are made only for images to encode, soft ones and the rain's.
- The cache holds a file (`m2images-*`) a set of sprites, one collection in one palette, instead
  of one a game. Missions share them, and a network game's unit colours no longer make everything
  new. All 35 maps' cache with these took 192 MB on the PC, 775 MB before. Old `m2sprites-*` files
  are not read any more. The team colours first drawn in mid-game use the cache too.
- The names are the same on the PC and the V4, but some recoloured palettes are not: `rgb_to_hsv`
  rounds a channel one step differently on the 68k (29 of 99 sets on three maps). So a cache for
  the V4 has to be made on a V4.
- Encoding: 3.8 s a 1024 page before, 1.8 now, the blocks identical (plain loops for the GCC
  backend; `[T; N]::map` alone cost a fifth of it).
- Run-length and plain bitmaps are copied by runs and rows; `cache_key` multiplies in 32-bit
  halves (same values); the landscape's border is filled by rows.
- Checked: 141 pictures from the bot films identical to the version before, both reference films.
- What is left on 22da: the sprite set 10 s (mostly unpacking bitmaps and matching palettes), the
  game 7.5, the landscape 6.6, textures 4, tiles 2.2.

### The 128-bit AMMX cores (2027-01-01)

The V4 now runs development core 13067 and ApolloOS R9.9.21-beta. The new cores dropped the 64-bit
AMMX that three kernels used: the fog's add, laying the shadows, and darkening under them.

- Each has a 128-bit version, picked at start from the core number (`$DFF3EA`): 64-bit below 12934,
  plain code for 12934-13011 (not tested: no such core here), 128-bit from 13012. `--ammx off`
  forces plain code. Builds before this one must not be used on the new cores.
- `glowtest check` compares them with plain code on the machine: no differences on 13067. Fog add
  3.1 ms for 640x480 (plain 18.6), darkening 9.5 ms for 640x420 (plain 50.0).
- The game quit after a second: `DeleteFile` on this ApolloOS sets only the low word of its answer,
  so a missing RAM:m2quit looked deleted. `v4screen.c` and `amiga_rt.c` now test the low word.
  `Rename`, `Examine`, `ExNext`, `SetProtection` and libnix's `stat` and `mkdir` answered right.
- Frame rates, one run each, and the same build with `--ammx off`. The old core's are from
  CoffinOS, so the system changed as well:

| Map | Core 12900 | Core 13067 | 13067, plain code |
|---|---|---|---|
| l1's battle | 14.6 | 11.3 | - |
| 22da | 19.6 | 15.9 | 14.1 |
| cr01 | 34.3 | 27.7 | 16.7 |
| 23b1 | 45.7 | 36.6 | 33.7 |

- So about a fifth slower, and not in the kernels alone: 22da's game step, plain integer code, went
  from 7.3 to 8.4 ms. The clock is the same (99.3 MHz), and the system takes about 4% of the CPU
  from a busy program. See the next part for the rest.

**Why the new core is slower on our code** (the same probe binaries as on 12846, and
`tools/probes/pairs.c`; cycles at 99.3 MHz). Single instructions cost the same. Pairs the old core
ran as one do not any more:

| Code | 12846 | 13067 |
|---|---|---|
| `move.l (An)+,Dn`, a long | 0.5 | 1.0 |
| `move.l Dn,(An)+`, unrolled fill, 600 KB | 702 MB/s | 373 MB/s |
| `move.l (An)+,(Am)+`, unrolled copy, 600 KB | 337 MB/s | 164 MB/s |
| `move16 (An)+,(Am)+`, 600 KB | 337 MB/s | 417 MB/s |
| `movem.l` of 9 registers, push and pop | 14 | 20 |
| `fmove` + `fmul`, then again into the same register | 0.9 | 6 |
| `fmove` + `fadd`, the same | 0.9 | 7 |

- Ways round it, measured on 13067: `move16` copies at 0.56 cycles a long (`move.l` 2.1). The new
  three-operand `fmul fp1,fp2,fp5` takes 1 cycle where `fmove` + `fmul` takes 2 to 6. Single pushes
  cost 8.2 cycles for four registers and back, `movem` 10.5.
- GCC's code is full of `movem` and `fmove` + `fmul`, so this fits a slowdown everywhere. How much of
  the fifth it makes up is not measured. VCMI's notes had ApolloOS R9.5 18% slower than CoffinOS on
  one core, so the system may have a share too.

**memcpy with `move16`** (`rt/amiga_memcpy.h`). The game's large copies, and every structure GCC
copies with a call, went through libnix's `move.l` loop. The new one uses `move16` at any address:
64 bytes in 52 cycles (90 before), 1 KB in 188 (632), a 640x480 picture in 1.7 ms (3.7).
`tools/probes/memcpytest.c` checks it at all 16 x 16 alignments: 57,728 copies, none wrong. V4, two
runs each, fps before -> after: l1's battle 11.3 -> 12.3, 22da 15.9 -> 17.8, cr01 27.6 -> 31.2,
23b1 36.8 -> 43.9.
- In a later session, after a power cycle, the same build ran faster still: 13.6 / 18.1 / 32.2 / 44.7.
  Compare only builds timed in one session.

**A filter on GCC's assembly** (`tools/asfilter.py`, installed as `rust/cg-gcc/README.md` says). GCC
leaves `addq.l #4,a0` directly followed by `subq.l #4,a0` between the moves of structure copies; the
filter takes both out. Two runs each, fps without -> with, in one session: l1's battle 13.6 -> 13.8,
22da 18.1 -> 18.4, cr01 32.2 -> 32.6, 23b1 44.6 -> 45.5. Small, but better in every run.
- Tried and dropped: turning GCC's inline runs of `move.l (An)+,(Am)+` into `move16`. No map gained
  (l1's battle 12.35 -> 12.4 and 11.3, 22da 17.7 -> 17.4, cr01 31.3 -> 31.15, 23b1 43.75 -> 43.3).
  They probably read data written a moment before, where `move16` loses its advantage.
- Seven films replayed on the V4 with both the new `memcpy` and the filter (up to 20,000 ticks each)
  end in the same state as on the PC.

**Faster clears: not worth it now.** Profiles of l1's battle and 22da (core 12900): `memset` 0.2% of the
time, the frame clear 0.1-0.3%. On 13067 the frame clear averages 0.03-0.42 ms a frame, as most frames
skip it. `clr16 (a0)+` (`$0E58,$081E`) should more than halve that, so 0.3 ms at best: 1% in cr01, less
elsewhere. Not tried.
