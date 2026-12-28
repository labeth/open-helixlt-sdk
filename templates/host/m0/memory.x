/* Cortex-M0APP: runs from AHB SRAM. CREG M0APPMEMMAP keeps its reset value 0x2000_0000, so the
   M0's address 0 is 0x2000_0000 and it fetches SP and reset vector from there (spec 02 §5).
   The top 4 KiB (0x2000_F000) is the SDK mailbox (ADR-SDK-MAILBOX). */
MEMORY
{
  FLASH : ORIGIN = 0x20000000, LENGTH = 32K
  RAM   : ORIGIN = 0x20008000, LENGTH = 28K
}
