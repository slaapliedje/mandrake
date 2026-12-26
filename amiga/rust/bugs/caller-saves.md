# A float saved around a call is read back from the wrong half of its slot

Toolchain: rustc nightly with rustc_codegen_gcc, m68k-unknown-amigaos (this directory's target).

Found 2026-12-26 in `m2soft::sprites::draw_sprites`: on the V4, reeds on dry land beside water had
reflections, which the PC build does not draw. `plane_point`'s `ny` (an `f32`) is needed after a
call:

    fmovex %fp1,a6@(-858)       | saved: 12 bytes, extended
    jsr    transform_point3
    movel  a6@(-850),a6@(-268)  | read back as an f32: the low half of the mantissa

The low 32 bits of the mantissa of a value that came from an `f32` are 0, so `ny` became 0.0. The
register is saved in its full mode and the use is replaced by the slot's last four bytes, as if the
value were an integer in a wider register.

`amiga/tools/xfspill.py` looks for the pattern in a disassembly. m2view had it in two functions,
`draw_sprites` and the sound device's `set_channel_volume` (only its 3D sound branch, which m2view
does not use). Both are reworded so that the float is not kept in a register over the call, and
the link script runs the scanner and fails if it finds any (`AMIGA_XFSPILL=off` skips it).

`-Cllvm-args=-fno-caller-saves` avoids it everywhere, but slows the V4 down by 3-5% (23b1 23.3 to
22.2 fps, cr01 21.1 to 20.4): it stops the saves of the integer registers too. No help:
`-fno-gcse-after-reload`, `-fno-cprop-registers`, `-fno-tree-ter`.

The scanner only checks slots addressed from the frame pointer. The few `fmovex` saves at offsets
from sp were read by hand that day and are right.

It may also be what `frame-pointer.md` saw (units not drawn); that build was not kept to check.
Any code change can move the fault: adding a print to `draw_sprites` made it go away.

Not reduced to a small example yet, and not reported.
