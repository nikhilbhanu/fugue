MEMORY { FLASH (rx) : ORIGIN = 0x08000000, LENGTH = 8M  RAM (rwx) : ORIGIN = 0x20000000, LENGTH = 1M }
ENTRY(_start)
EXTERN(fw_heap fw_module fw_build fw_arity fw_block fw_swap trap STATS)
SECTIONS {
  .text : { KEEP(*(.text._start)) *(.text .text.*) } > FLASH
  .rodata : { *(.rodata .rodata.*) } > FLASH
  .ARM.exidx : { *(.ARM.exidx* .ARM.extab*) } > FLASH
  .data : { *(.data .data.*) } > RAM
  .bss : { *(.bss .bss.* COMMON) } > RAM
}
