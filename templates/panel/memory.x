/* Panel MCU memory (spec 06 §1): flash at 0, programmed through sectors 0-17 (128 KiB) by the
 * host's ROM-loader procedure (spec 06 §2.4); local SRAM 32 KiB at 0x1000_0000, of which the ROM
 * bootloader and its flash calls use the top 32 bytes, so the stack starts at 0x1000_7FE0. */
MEMORY
{
  FLASH : ORIGIN = 0x00000000, LENGTH = 128K
  RAM   : ORIGIN = 0x10000000, LENGTH = 32K - 32
}
