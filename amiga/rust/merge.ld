SECTIONS {
  .text : { *(.text .text.*) *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss  : { *(.bss .bss.* COMMON) }
  /DISCARD/ : { *(.comment) *(.note.*) *(.llvm_addrsig) *(.debug*) *(.eh_frame) }
}
