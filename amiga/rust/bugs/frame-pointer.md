# `-fno-omit-frame-pointer` made the units' sprites disappear

Toolchain: rustc nightly with rustc_codegen_gcc, m68k-unknown-amigaos (this directory's target),
GCC given `-fno-omit-frame-pointer` through `-Cllvm-args` (a6 as the frame pointer).

Found 2026-12-19. From commit 5648669, which turned the flag on, `m2view` on the V4 drew no units
on 10la: their selection boxes, health bars, ground shadows and reflections were there, the units
themselves were not. The same with `--sprites cpu`, `--cull off` and `--water off`, so they never
reached the frame. The PC build of the same commit draws them, and both test films still replayed
to the PC's end (the sim was right). The same source built without the flag draws them on the V4.

Not reduced yet: the fault is somewhere between the sprite list (`mandrake-sprites`) and
`m2soft::sprites`. The flag is now off by default; `AMIGA_FRAME_POINTER=1` turns it on for
`pcstack` profiles, whose picture is then not to be trusted.
