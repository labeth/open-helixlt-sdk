/* Cortex-M4: the resident loader copies each load segment to its address and jumps to the entry
   (spec 02 §4.2), so "FLASH" is local SRAM bank 1. Bank 2 skips the first 0x280 bytes the loader
   may leave state in (spec 02 §2). The M0 image is a separate region at 0x2000_0000; the
   mailbox is the top 4 KiB of AHB SRAM and is not linked. */
MEMORY
{
  FLASH : ORIGIN = 0x10000000, LENGTH = 128K
  RAM   : ORIGIN = 0x10080280, LENGTH = 72K - 0x280
  M0    : ORIGIN = 0x20000000, LENGTH = 60K
}

SECTIONS
{
  .m0_image ORIGIN(M0) :
  {
    KEEP(*(.m0_image));
  } > M0
} INSERT AFTER .rodata;
