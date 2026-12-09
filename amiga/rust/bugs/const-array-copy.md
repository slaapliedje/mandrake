# A `const` array indexed at run time is copied on every use

Toolchain: rustc nightly with rustc_codegen_gcc, m68k-unknown-amigaos (this directory's target).

A lookup table declared `const` and indexed with a value known only at run time is materialised
as a stack temporary, filled with `memcpy`, at each use. In a loop that is a full copy of the table
per iteration.

Found in `mandrake_tag::sound::decode_ima4_packet` (2026-12-09):

- `const IMA_STEP_TABLE: [i32; 89]` (356 bytes), read once per sample: about 95 CPU cycles per
  decoded sample on a 68080.
- A `const [[i32; 16]; 89]` difference table (5.7 KB) made the same decoder about 30 times slower
  again: 89% of all samples were in `memcpy`.

Declaring the tables `static` removed the copies: decoding a map's first sounds went from 0.85 s
hitches to under 50 ms, with bit-identical output.

Rule for this port: lookup tables are `static`. When `memcpy` leads a pcsamp profile, look for
`const` tables in the hot code. Not yet narrowed to rustc_codegen_gcc versus rustc's MIR (the
PC build, through LLVM, does not copy).
