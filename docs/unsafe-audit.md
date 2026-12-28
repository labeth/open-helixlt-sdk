# Unsafe code audit (HALs, BSP, templates)

Audit date 2026-11-28, after the mailbox SAFETY claim `off < SIZE` turned out false: ring 1 of
mailbox layout 1 ended 16 bytes past the block. Every `unsafe` block or function in
`lpc43xx-hal`, `lpc40xx-hal`, `helixlt-bsp` and the templates was reviewed. For each one, the
table below says what backs its `SAFETY:` claim. The generated PACs (`lpc43xx-pac`,
`lpc40xx-pac`, svd2rust output) are outside this audit; their register layout is checked by
`lpc43xx-pac/tests/layout.rs` against UM10503.

Backing, strongest first: **const** (a compile-time assertion), **Kani** (a proof,
`scripts/kani.sh`, run weekly in CI), **test** (a host test), **construction** (true by the
types or code shape, with a compile-time check where marked), **manual** (a register value
or address from the cited manual table; checked by review only), **convention** (a usage rule
the code cannot enforce).

`clippy::undocumented_unsafe_blocks` and `clippy::multiple_unsafe_ops_per_block` now report
nothing in these crates. Blocks that hold several operations under one claim carry an
`#[expect(..., reason)]`.

## lpc43xx-hal

| site | claim | backing |
|---|---|---|
| `mailbox`: `byte_put` / `byte_get` | byte offset `RING_OFF[r] + 8 + i mod RING_DATA` < SIZE | **const** (rings inside the block), **Kani** `proof_data_off_in_bounds`, **test** `every_offset_in_bounds` (every residue, both rings), **test** `random_traffic_stays_inside_the_block` (guard areas) |
| `mailbox`: `word` / `get` / `put` | fixed header offsets, 4-aligned, `+ 4 <= SIZE` | **const** asserts + `debug_assert` |
| `mailbox`: ring indices read from the other core | out-of-range indices never reach an access | **test** `corrupt_indices_are_refused` (`Error::Corrupt`) |
| `mailbox`: `at` / `at_base` (`unsafe fn`) | caller provides SIZE bytes, 4-aligned, reserved in both linker scripts | **convention** (`# Safety` docs; the templates' memory.x leave the top 4 KiB of AHB SRAM out) |
| `mailbox`: `unsafe impl Send` | shared memory, volatile accesses ordered by DMB | **construction** |
| `reg::rd` / `wr` | the PAC register's MMIO address | **construction** (PAC `Reg`); layout **test** in the PAC |
| `reg::rd_abs` / `wr_abs` | now `unsafe fn` with a `# Safety` contract (they were safe functions taking any address: unsound as a public API) | callers below |
| `uart`, `adc`, `wwdt`: module wrappers `ureg_*`, `adc_*`, `w_*` | base address of the block (UM10503 tables cited) plus a register offset constant | **manual** + `debug_assert` on the offset range |
| `clocks::set_spec_base_clocks`, `sdmmc` DATA FIFO | PAC register addresses, values per cited tables | **manual** |
| `&*pac::X::ptr()` (gpio, ssp, i2s, lcd, sdmmc, gpdma, timer, usb, BSP `host::mod`) | the PAC's fixed MMIO block, volatile access | **construction**; exclusive use: **checked** through the owning constructors (`Gpdma::own`, `Ssp::own`, `Uart::own`, … take a `periph` token that `take()` hands out once); the older unchecked constructors remain a **convention** but mark the block taken |
| `usb`: volatile reads of dQH/dTD fields | `&raw const` into our own `&'static mut UsbMem` | **construction** |

## lpc40xx-hal (panel MCU)

| site | claim | backing |
|---|---|---|
| svd2rust `w.bits(..)` writes (clocks, gpio, i2c, pwm, uart, iocon) | the value is legal for the register | **manual** (UM10562 tables cited at each block) |
| `iocon::set` / `get` | the IOCON register of an existing pin | **manual** (UM10562 Tables 76–81) |

## helixlt-bsp

| site | claim | backing |
|---|---|---|
| `txring::SpscRing` push / pop slot access | index below N; slot outside the other side's range | **Kani** `proof_spsc_indices` (any push/pop sequence: indices, order, len ≤ N − 1); **test** `spsc_ring_across_threads` |
| `unsafe impl Sync for SpscRing` | one producer and one consumer context | **convention**; `host::uart_irq` masks interrupts for main-context passes |
| `host::dsp::Link::start_in`: raw-place field writes, then `assume_init_mut` | every field written once | **construction**, compile-time check `_link_fields_all_written` (a destructuring without `..`: a new field breaks the build until `start_in` writes it) |
| `host::uart_irq`: `NVIC::unmask` | the BSP's handlers touch only the SPSC queues | **construction** |

## Templates (host M4/M0, probe, panel)

| site | claim | backing |
|---|---|---|
| `static mut` buffers reached through `&raw mut` (link buffers, links, USB memory, report) | used by one function once / one context | **convention** |
| `Mailbox::at_base()` | linker scripts reserve the block | **convention** (memory.x of m4/m0) |
| probe `rd()` over `rd_abs` | documented SCU/GPIO/UART/CGU/EMC registers; UART reads only with their clock on | **manual**, the clock check is code |
| semihosting `bkpt` (simulator builds only) | feature `semihosting-exit` | **convention** |

## Claims that cannot be backed by a test or proof

1. **Exclusive peripheral ownership across cores and through the unchecked constructors.**
   Within one core, `lpc43xx_hal::periph` hands out each block's token once (atomic flag; a
   critical section on the M0) and the owning constructors require it (test
   `periph::tests::take_once_per_block`). The older constructors (`Gpdma::new`, `Ssp::ssp0`,
   `Uart::new`, …) stay for compatibility: they mark the block taken but do not fail, so two of
   them can still own one block. The split of blocks between the M4 and the M0 images is not
   checked (each core has its own flags).
2. **Register values and addresses from the manuals** (`manual` above). A test can only repeat
   the constant. The PAC layout test checks the base addresses.
3. **Cross-core and cross-context protocols** (the mailbox's DMB ordering, the SPSC
   Release/Acquire pairs). Kani and the tests check one context; the memory-ordering argument is
   by review. The threaded host test exercises the SPSC ring.
4. **Linker-script reservations** (the mailbox's 4 KiB, the M0 image region).
