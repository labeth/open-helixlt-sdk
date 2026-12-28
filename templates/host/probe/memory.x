/* Bring-up probe, Cortex-M4 only: like templates/host/m4/memory.x without the M0 image. The
   resident loader copies each load segment to its address and jumps to the entry (spec 02
   §4.2); everything is in local SRAM, so SDRAM is free for the size probe. */
MEMORY
{
  FLASH : ORIGIN = 0x10000000, LENGTH = 128K
  RAM   : ORIGIN = 0x10080280, LENGTH = 72K - 0x280
}
