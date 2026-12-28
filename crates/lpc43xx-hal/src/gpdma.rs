// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! General-purpose DMA (UM10503 ch. 20): channel control words, linked-list items, start/stop.
//!
//! CONTROL (Table 346): TRANSFERSIZE 11..0, SBSIZE 14..12, DBSIZE 17..15, SWIDTH 20..18,
//! DWIDTH 23..21, S 24 (source master), D 25 (destination master), SI 26, DI 27, PROT 30..28,
//! I 31 (terminal-count interrupt). CONFIG (Table 347): E 0, SRCPERIPHERAL 5..1,
//! DESTPERIPHERAL 10..6, FLOWCNTRL 13..11, IE 14, ITC 15, L 16, A 17, H 18.
//! Only AHB master 1 can access peripherals (Table 346, S/D remark).
use crate::pac;
use crate::reg::{rd, wr};

/// Transfer width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Width {
    Byte = 0,
    Half = 1,
    Word = 2,
}

/// Burst size code: 0 = 1, 1 = 4, 2 = 8, 3 = 16, 4 = 32, 5 = 64, 6 = 128, 7 = 256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Burst {
    B1 = 0,
    B4 = 1,
    B8 = 2,
    B16 = 3,
}

/// Flow control (FLOWCNTRL, DMA is flow controller).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Flow {
    MemToMem = 0,
    MemToPeriph = 1,
    PeriphToMem = 2,
    PeriphToPeriph = 3,
}

/// Maximum TRANSFERSIZE (12 bits).
pub const MAX_TRANSFERS: u32 = 0xFFF;

/// Fields of a CONTROL word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Control {
    pub transfers: u16,
    pub sburst: Burst,
    pub dburst: Burst,
    pub swidth: Width,
    pub dwidth: Width,
    pub src_master1: bool,
    pub dst_master1: bool,
    pub src_inc: bool,
    pub dst_inc: bool,
    pub tc_irq: bool,
}

impl Control {
    // TRLC-LINKS: REQ-SDK-010
    pub const fn bits(&self) -> u32 {
        (self.transfers as u32 & MAX_TRANSFERS)
            | ((self.sburst as u32) << 12)
            | ((self.dburst as u32) << 15)
            | ((self.swidth as u32) << 18)
            | ((self.dwidth as u32) << 21)
            | ((self.src_master1 as u32) << 24)
            | ((self.dst_master1 as u32) << 25)
            | ((self.src_inc as u32) << 26)
            | ((self.dst_inc as u32) << 27)
            | ((self.tc_irq as u32) << 31)
    }

    /// Memory → peripheral, halfwords, burst 1 (SSP FIFO), peripheral on master 1.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn mem_to_periph16(transfers: u16, tc_irq: bool) -> Self {
        Self {
            transfers,
            sburst: Burst::B1,
            dburst: Burst::B1,
            swidth: Width::Half,
            dwidth: Width::Half,
            src_master1: false,
            dst_master1: true,
            src_inc: true,
            dst_inc: false,
            tc_irq,
        }
    }

    /// Peripheral → memory, halfwords.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn periph_to_mem16(transfers: u16, tc_irq: bool) -> Self {
        Self {
            transfers,
            sburst: Burst::B1,
            dburst: Burst::B1,
            swidth: Width::Half,
            dwidth: Width::Half,
            src_master1: true,
            dst_master1: false,
            src_inc: false,
            dst_inc: true,
            tc_irq,
        }
    }
}

/// Channel CONFIG settings: source and destination request lines, flow control, error and
/// terminal-count interrupt masks (IE, ITC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelConfig {
    pub src_periph: u8,
    pub dst_periph: u8,
    pub flow: Flow,
    pub ie: bool,
    pub itc: bool,
}

impl ChannelConfig {
    /// Peripheral request line `req` to memory, interrupts masked.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn periph_to_mem(req: u8) -> Self {
        Self {
            src_periph: req,
            dst_periph: 0,
            flow: Flow::PeriphToMem,
            ie: false,
            itc: false,
        }
    }
    /// Memory to peripheral request line `req`, interrupts masked.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn mem_to_periph(req: u8) -> Self {
        Self {
            src_periph: 0,
            dst_periph: req,
            flow: Flow::MemToPeriph,
            ie: false,
            itc: false,
        }
    }
}

/// CONFIG word.
// TRLC-LINKS: REQ-SDK-010
pub const fn config(c: ChannelConfig) -> u32 {
    1 | ((c.src_periph as u32 & 0x1F) << 1)
        | ((c.dst_periph as u32 & 0x1F) << 6)
        | ((c.flow as u32) << 11)
        | ((c.ie as u32) << 14)
        | ((c.itc as u32) << 15)
}

/// A linked-list item (UM10503 ch. 20: source, destination, next LLI, control). Must be
/// word aligned and in memory the DMA can read.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lli {
    pub src: u32,
    pub dst: u32,
    pub next: u32,
    pub control: u32,
}

/// The DMA controller.
pub struct Gpdma {
    rb: &'static pac::gpdma::RegisterBlock,
}

impl Gpdma {
    /// Own the controller and enable it (CONFIG.E = 1, little-endian masters).
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(_p: crate::periph::Gpdma) -> Self {
        Self::enable()
    }
    /// [`Gpdma::own`] without the token (marks it taken; exclusive use is the caller's
    /// convention).
    // TRLC-LINKS: REQ-SDK-010
    pub fn new() -> Self {
        crate::periph::Gpdma::mark();
        Self::enable()
    }
    // TRLC-LINKS: REQ-SDK-010
    fn enable() -> Self {
        // SAFETY: fixed MMIO block; the caller owns the DMA controller (token or convention).
        let rb = unsafe { &*pac::Gpdma::ptr() };
        wr(rb.config(), 1);
        Self { rb }
    }

    /// Start channel `ch` with the first item `first` (copied into the channel registers) and
    /// the given CONFIG. Clears pending interrupts of the channel first.
    // TRLC-LINKS: REQ-SDK-010
    pub fn start(&self, ch: usize, first: &Lli, cfg: u32) {
        assert!(ch < 8);
        let m = 1 << ch;
        self.stop(ch);
        wr(self.rb.inttcclear(), m);
        wr(self.rb.interrclr(), m);
        wr(self.rb.csrcaddr(ch), first.src);
        wr(self.rb.cdestaddr(ch), first.dst);
        wr(self.rb.clli(ch), first.next);
        wr(self.rb.ccontrol(ch), first.control);
        wr(self.rb.cconfig(ch), cfg);
    }

    /// Disable channel `ch` immediately (data in its FIFO may be lost).
    // TRLC-LINKS: REQ-SDK-010
    pub fn stop(&self, ch: usize) {
        let c = rd(self.rb.cconfig(ch));
        wr(self.rb.cconfig(ch), c & !1);
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn is_enabled(&self, ch: usize) -> bool {
        rd(self.rb.enbldchns()) & (1 << ch) != 0
    }

    /// Terminal-count status of channel `ch`, cleared when read as set.
    // TRLC-LINKS: REQ-SDK-010
    pub fn take_tc(&self, ch: usize) -> bool {
        let m = 1 << ch;
        if rd(self.rb.rawinttcstat()) & m != 0 {
            wr(self.rb.inttcclear(), m);
            true
        } else {
            false
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn take_error(&self, ch: usize) -> bool {
        let m = 1 << ch;
        if rd(self.rb.rawinterrstat()) & m != 0 {
            wr(self.rb.interrclr(), m);
            true
        } else {
            false
        }
    }

    /// Current source / destination address of a channel (progress of a running transfer).
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_src(&self, ch: usize) -> u32 {
        rd(self.rb.csrcaddr(ch))
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_dst(&self, ch: usize) -> u32 {
        rd(self.rb.cdestaddr(ch))
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_lli(&self, ch: usize) -> u32 {
        rd(self.rb.clli(ch))
    }
}

/// Read-only view of the channels' progress registers (CSRCADDR, CDESTADDR, CLLI): reading
/// them has no side effect, so no ownership is needed and any number of views may exist.
#[derive(Clone, Copy)]
pub struct Positions {
    rb: &'static pac::gpdma::RegisterBlock,
}

impl Positions {
    // TRLC-LINKS: REQ-SDK-010
    pub fn new() -> Self {
        Self {
            // SAFETY: the PAC's fixed MMIO block; only read, every access volatile.
            rb: unsafe { &*pac::Gpdma::ptr() },
        }
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_src(&self, ch: usize) -> u32 {
        rd(self.rb.csrcaddr(ch))
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_dst(&self, ch: usize) -> u32 {
        rd(self.rb.cdestaddr(ch))
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn current_lli(&self, ch: usize) -> u32 {
        rd(self.rb.clli(ch))
    }
}

impl core::fmt::Debug for Positions {
    // TRLC-LINKS: REQ-SDK-010
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Positions")
    }
}

impl Default for Positions {
    // TRLC-LINKS: REQ-SDK-010
    fn default() -> Self {
        Self::new()
    }
}

impl Default for Gpdma {
    // TRLC-LINKS: REQ-SDK-010
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn words() {
        let c = Control::mem_to_periph16(512, true).bits();
        assert_eq!(c & 0xFFF, 512);
        // SWIDTH and DWIDTH halfword.
        assert_eq!(((c >> 18) & 7, (c >> 21) & 7), (1, 1));
        // D (destination master 1), SI, I set.
        let flags = (1 << 25) | (1 << 26) | (1 << 31);
        assert_eq!(c & flags, flags);
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn config_word_and_lli_size() {
        // SSP0 TX request 10 (spec 02 §7), mem → periph.
        let cfg = config(ChannelConfig {
            itc: true,
            ..ChannelConfig::mem_to_periph(10)
        });
        assert_eq!(cfg, 1 | (10 << 6) | (1 << 11) | (1 << 15));
        assert_eq!(size_of::<Lli>(), 16);
    }
}
