SECTIONS {
  /* hot.ld: the functions of hot-order.txt, side by side (written by m68k-amigaos-link). */
  .text : { INCLUDE hot.ld *(.text .text.*) *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss  : { *(.bss .bss.* COMMON) }
  /DISCARD/ : { *(.comment) *(.note.*) *(.llvm_addrsig) *(.debug*) *(.eh_frame) }
}
