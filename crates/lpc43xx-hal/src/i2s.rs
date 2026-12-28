// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! I2S0/1 (UM10503 ch. 43): register set-up and polled FIFO access.
//!
//! DAO/DAI bits (Table 996 ff.): WORDWIDTH 1..0 (3 = 32 bit), MONO 2, STOP 3, RESET 4, WS_SEL 5 (1 = slave),
//! WS_HALFPERIOD 14..6, MUTE 15 (DAO only). STATE (Table 1000): IRQ 0, DMAREQ1 1, DMAREQ2 2, RX_LEVEL 11..8,
//! TX_LEVEL 19..16.
use crate::pac;
use crate::reg::{rd, wr};

pub const STOP: u32 = 1 << 3;
pub const RESET: u32 = 1 << 4;
pub const MUTE: u32 = 1 << 15;

/// The board's slave set-up (spec 05 §3.2), DAO/DAI with stop, reset (and mute) set.
pub const SPEC05_DAO_CONFIG: u32 = 0x0000_87FB;
pub const SPEC05_DAI_CONFIG: u32 = 0x0000_07FB;
pub const SPEC05_TXMODE: u32 = 0x6;
pub const SPEC05_RXMODE: u32 = 0x0;

/// FIFO depth in words.
pub const FIFO_WORDS: u32 = 8;

/// FIFO-level request settings shared by the DMA1 and IRQ registers (UM10503 ch. 43): RX and
/// TX enables (bits 0, 1) and their FIFO depths (11..8, 19..16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FifoLevels {
    pub rx: bool,
    pub tx: bool,
    pub rx_depth: u32,
    pub tx_depth: u32,
}

impl FifoLevels {
    /// The DMA1 / IRQ register value.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn word(self) -> u32 {
        (self.rx as u32)
            | ((self.tx as u32) << 1)
            | ((self.rx_depth & 0xF) << 8)
            | ((self.tx_depth & 0xF) << 16)
    }
}

pub struct I2s {
    rb: &'static pac::i2s0::RegisterBlock,
}

impl I2s {
    /// Own I2S0.
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(_p: crate::periph::I2s0) -> Self {
        Self::unchecked()
    }
    /// [`I2s::own`] without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn i2s0() -> Self {
        crate::periph::I2s0::mark();
        Self::unchecked()
    }
    // TRLC-LINKS: REQ-SDK-010
    fn unchecked() -> Self {
        Self {
            // SAFETY: the PAC's fixed MMIO address of the block (UM10503 memory map, checked by lpc43xx-pac tests/layout.rs); shared references to its registers are sound, every access is volatile. Exclusive use of the peripheral is a convention of the caller (docs/unsafe-audit.md).
            rb: unsafe { &*pac::I2s0::ptr() },
        }
    }

    /// Configure as spec 05 §3.2 (stopped, in reset, muted), then release stop and reset
    /// of the receiver; the transmitter stays muted until [`unmute`](Self::unmute).
    // TRLC-LINKS: REQ-SDK-122, REQ-SDK-021
    pub fn init_spec05(&self) {
        wr(self.rb.dao(), SPEC05_DAO_CONFIG);
        wr(self.rb.dai(), SPEC05_DAI_CONFIG);
        wr(self.rb.txmode(), SPEC05_TXMODE);
        wr(self.rb.rxmode(), SPEC05_RXMODE);
        wr(self.rb.irq(), 0);
        wr(self.rb.dma1(), 0);
        wr(self.rb.dma2(), 0);
        wr(self.rb.txrate(), 0);
        wr(self.rb.rxrate(), 0);
        wr(self.rb.txbitrate(), 0);
        wr(self.rb.rxbitrate(), 0);
        wr(self.rb.dai(), SPEC05_DAI_CONFIG & !(STOP | RESET));
        wr(self.rb.dao(), SPEC05_DAO_CONFIG & !(STOP | RESET));
    }

    /// Unmute the transmitter (outputs muted until the firmware decides: REQ-SDK-021).
    // TRLC-LINKS: REQ-SDK-122, REQ-SDK-021
    pub fn unmute(&self) {
        wr(self.rb.dao(), SPEC05_DAO_CONFIG & !(STOP | RESET | MUTE));
    }

    // TRLC-LINKS: REQ-SDK-122, REQ-SDK-021
    pub fn mute(&self) {
        wr(self.rb.dao(), (SPEC05_DAO_CONFIG & !(STOP | RESET)) | MUTE);
    }

    /// Board note: I2S0's DMA requests share GPDMA peripheral lines 9 and 10 with SSP0
    /// (CREG DMAMUX, UM10503 Table 97), which the DSP 1 link uses (spec 02 §7). On this board
    /// I2S0 is therefore serviced from its FIFO interrupt (as spec 05 §3.2 says), not by GPDMA,
    /// while the DSP 1 link runs on DMA.
    ///
    /// DMA requests (DMA1 register, UM10503 ch. 43: RX_DMA1_ENABLE bit 0, TX_DMA1_ENABLE bit 1,
    /// RX_DEPTH_DMA1 11..8, TX_DEPTH_DMA1 19..16): request when the RX FIFO holds at least
    /// `rx_depth` words / the TX FIFO holds at most `tx_depth` words.
    // TRLC-LINKS: REQ-SDK-010
    pub fn enable_dma1(&self, l: FifoLevels) {
        wr(self.rb.dma1(), l.word());
    }

    /// FIFO-level interrupt (IRQ register, UM10503 ch. 43: RX_IRQ_ENABLE bit 0, TX_IRQ_ENABLE
    /// bit 1, RX_DEPTH_IRQ 11..8, TX_DEPTH_IRQ 19..16): the twin of [`Self::enable_dma1`], for
    /// boards where the I2S0 DMA lines are taken by SSP0 (see the module note).
    // TRLC-LINKS: REQ-SDK-010
    pub fn enable_irq(&self, l: FifoLevels) {
        wr(self.rb.irq(), l.word());
    }

    /// Disable both FIFO-level interrupts.
    // TRLC-LINKS: REQ-SDK-010
    pub fn disable_irq(&self) {
        wr(self.rb.irq(), 0);
    }

    /// Addresses of the FIFOs (for GPDMA).
    // TRLC-LINKS: REQ-SDK-010
    pub fn txfifo_addr(&self) -> u32 {
        self.rb.txfifo().as_ptr() as u32
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn rxfifo_addr(&self) -> u32 {
        self.rb.rxfifo().as_ptr() as u32
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn rx_level(&self) -> u32 {
        (rd(self.rb.state()) >> 8) & 0xF
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn tx_level(&self) -> u32 {
        (rd(self.rb.state()) >> 16) & 0xF
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn read(&self) -> u32 {
        rd(self.rb.rxfifo())
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn write(&self, w: u32) {
        wr(self.rb.txfifo(), w);
    }
}
