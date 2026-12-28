// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! USB mass storage, block layer: Bulk-Only Transport (USB Mass Storage Class Bulk-Only
//! Transport rev 1.0 §5.1 CBW, 31 bytes; §5.2 CSW, 13 bytes) and the SCSI commands a PC needs for a removable disk (SPC/SBC: INQUIRY, TEST UNIT
//! READY, REQUEST SENSE, READ CAPACITY(10), READ(10), WRITE(10), MODE SENSE(6), PREVENT/ALLOW,
//! START STOP UNIT). Pure logic over [`BlockDevice`]; the USB driver moves the bulk packets.
//!
//! Every LBA range is checked against the device size before any access (`lba < blocks` and
//! `n ≤ blocks − lba`, u64), so a window device (e.g. `emmc_map::SectorWindow::USB_DRIVE`) can
//! never be left. The exposed region lies between the spec 09 §2.2 volumes (auxiliary A and B);
//! claiming and formatting it is the firmware's job.

pub const BLOCK: usize = 512;
pub const CBW_SIGNATURE: u32 = 0x4342_5355;
pub const CSW_SIGNATURE: u32 = 0x5342_5355;
/// Interface class/subclass/protocol: mass storage, SCSI transparent, bulk-only.
pub const CLASS: [u8; 3] = [0x08, 0x06, 0x50];

/// The storage behind the LUN.
pub trait BlockDevice {
    fn blocks(&self) -> u32;
    /// Read one block; `false` on a device error.
    fn read(&mut self, lba: u32, buf: &mut [u8; BLOCK]) -> bool;
    /// Write one block; `false` on a device error.
    fn write(&mut self, lba: u32, buf: &[u8; BLOCK]) -> bool;
    fn writable(&self) -> bool;
}

/// Command block wrapper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cbw {
    pub tag: u32,
    pub data_len: u32,
    pub dir_in: bool,
    pub lun: u8,
    pub cb: [u8; 16],
    pub cb_len: u8,
}

impl Cbw {
    // ENGMODEL-LINKS: DO-SDK-BSP-MSC-BLOCK
    // TRLC-LINKS: REQ-SDK-221
    pub fn parse(b: &[u8]) -> Option<Cbw> {
        if b.len() != 31 || u32::from_le_bytes([b[0], b[1], b[2], b[3]]) != CBW_SIGNATURE {
            return None;
        }
        let cb_len = b[14] & 0x1F;
        if cb_len == 0 || cb_len > 16 {
            return None;
        }
        let mut cb = [0u8; 16];
        cb.copy_from_slice(&b[15..31]);
        Some(Cbw {
            tag: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            data_len: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            dir_in: b[12] & 0x80 != 0,
            lun: b[13] & 0x0F,
            cb,
            cb_len,
        })
    }
}

/// Command status wrapper bytes.
// TRLC-LINKS: REQ-SDK-221
pub fn csw(tag: u32, residue: u32, status: u8) -> [u8; 13] {
    let mut c = [0u8; 13];
    c[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    c[4..8].copy_from_slice(&tag.to_le_bytes());
    c[8..12].copy_from_slice(&residue.to_le_bytes());
    c[12] = status;
    c
}

/// Sense data (key, ASC, ASCQ).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sense(pub u8, pub u8, pub u8);
pub const SENSE_OK: Sense = Sense(0, 0, 0);
pub const SENSE_INVALID_OPCODE: Sense = Sense(0x05, 0x20, 0x00);
pub const SENSE_LBA_OUT_OF_RANGE: Sense = Sense(0x05, 0x21, 0x00);
pub const SENSE_INVALID_FIELD: Sense = Sense(0x05, 0x24, 0x00);
pub const SENSE_WRITE_PROTECTED: Sense = Sense(0x07, 0x27, 0x00);
pub const SENSE_MEDIUM_ERROR: Sense = Sense(0x03, 0x11, 0x00);
pub const SENSE_NOT_PRESENT: Sense = Sense(0x02, 0x3A, 0x00);

/// What the transport does next for a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Send `n` bytes from the response buffer, then the CSW.
    DataIn(usize),
    /// Read blocks `lba..lba+n` one by one ([`Lun::read_block`]) and send each.
    ReadBlocks { lba: u32, n: u32 },
    /// Receive `n` blocks and write them ([`Lun::write_block`]) from `lba`.
    WriteBlocks { lba: u32, n: u32 },
    /// No data stage; send the CSW with the given status.
    Status(u8),
}

/// Big-endian 32-bit field of a command block at byte `o`.
// TRLC-LINKS: REQ-SDK-221
fn be32(cb: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([cb[o], cb[o + 1], cb[o + 2], cb[o + 3]])
}

/// Big-endian 16-bit field of a command block at byte `o`.
// TRLC-LINKS: REQ-SDK-221
fn be16(cb: &[u8], o: usize) -> u32 {
    u16::from_be_bytes([cb[o], cb[o + 1]]) as u32
}

/// One logical unit.
pub struct Lun<D: BlockDevice> {
    pub dev: D,
    pub sense: Sense,
    pub present: bool,
    /// The host asked to eject (START STOP UNIT with LoEj and Start = 0).
    pub ejected: bool,
    pub prevent_removal: bool,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
}

/// Check an LBA range against `blocks` (no 32-bit wrap).
// TRLC-LINKS: REQ-SDK-222
pub const fn range_ok(lba: u32, n: u32, blocks: u32) -> bool {
    (lba as u64) < blocks as u64 && n as u64 <= blocks as u64 - lba as u64
}

impl<D: BlockDevice> Lun<D> {
    // ENGMODEL-LINKS: SM-SDK-BSP-MSC, STATE-SDK-BSP-MSC-PRESENT
    // TRLC-LINKS: REQ-SDK-221
    pub fn new(dev: D) -> Self {
        Self {
            dev,
            sense: SENSE_OK,
            present: true,
            ejected: false,
            prevent_removal: false,
            vendor: *b"OPENHLX ",
            product: *b"Sound drive     ",
        }
    }

    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    fn fail(&mut self, s: Sense) -> Phase {
        self.sense = s;
        Phase::Status(1)
    }

    /// Decode a command; data for a data-in phase goes to `resp`.
    // ENGMODEL-LINKS: IF-SDK-BSP-USB-MSC, DO-SDK-BSP-MSC-BLOCK, FLOW-SDK-BSP-USB-DRIVE, EVT-SDK-BSP-MSC-MEDIUM-COMMAND, TR-SDK-BSP-MSC-SERVE, TR-SDK-BSP-MSC-NOT-PRESENT
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-223
    pub fn command(&mut self, cbw: &Cbw, resp: &mut [u8; 64]) -> Phase {
        if cbw.lun != 0 {
            return self.fail(SENSE_INVALID_FIELD);
        }
        let medium = self.present && !self.ejected;
        match cbw.cb[0] {
            0x03 | 0x12 | 0x1A => self.data_in(&cbw.cb, resp),
            0x1B | 0x1E => self.removal(&cbw.cb),
            0x00 | 0x25 | 0x28 | 0x2A | 0x2F | 0x35 if medium => self.medium_command(cbw, resp),
            0x00 | 0x25 | 0x28 | 0x2A | 0x2F | 0x35 => self.fail(SENSE_NOT_PRESENT),
            _ => self.fail(SENSE_INVALID_OPCODE),
        }
    }

    /// REQUEST SENSE, INQUIRY and MODE SENSE(6): data from the unit, with or without medium.
    // TRLC-LINKS: REQ-SDK-221
    fn data_in(&mut self, cb: &[u8], resp: &mut [u8; 64]) -> Phase {
        match cb[0] {
            0x03 => {
                // REQUEST SENSE (fixed format, 18 bytes)
                resp[..18].fill(0);
                resp[0] = 0x70;
                resp[2] = self.sense.0;
                resp[7] = 10;
                resp[12] = self.sense.1;
                resp[13] = self.sense.2;
                self.sense = SENSE_OK;
                Phase::DataIn(18.min(cb[4] as usize))
            }
            0x12 => {
                // INQUIRY (standard data, 36 bytes): direct access, removable, SPC-2.
                resp[..36].fill(0);
                resp[1] = 0x80;
                resp[2] = 0x04;
                resp[3] = 0x02;
                resp[4] = 31;
                resp[8..16].copy_from_slice(&self.vendor);
                resp[16..32].copy_from_slice(&self.product);
                resp[32..36].copy_from_slice(b"0.1 ");
                Phase::DataIn(36.min(be16(cb, 3) as usize))
            }
            _ => {
                // MODE SENSE(6): header only, write-protect bit from the device.
                resp[..4].copy_from_slice(&[3, 0, if self.dev.writable() { 0 } else { 0x80 }, 0]);
                Phase::DataIn(4.min(cb[4] as usize))
            }
        }
    }

    /// START STOP UNIT and PREVENT ALLOW MEDIUM REMOVAL.
    // ENGMODEL-LINKS: STATE-SDK-BSP-MSC-EJECTED, EVT-SDK-BSP-MSC-EJECT, EVT-SDK-BSP-MSC-LOAD, TR-SDK-BSP-MSC-EJECT, TR-SDK-BSP-MSC-LOAD
    // TRLC-LINKS: REQ-SDK-223
    fn removal(&mut self, cb: &[u8]) -> Phase {
        if cb[0] == 0x1E {
            self.prevent_removal = cb[4] & 1 != 0;
            return Phase::Status(0);
        }
        // START STOP UNIT: LoEj (bit 1) with Start (bit 0) = 0 ejects.
        if cb[4] & 0x02 != 0 {
            self.ejected = cb[4] & 0x01 == 0;
        }
        Phase::Status(0)
    }

    /// The commands that need the medium, with the medium present.
    // TRLC-LINKS: REQ-SDK-221
    fn medium_command(&mut self, cbw: &Cbw, resp: &mut [u8; 64]) -> Phase {
        match cbw.cb[0] {
            0x00 => {
                // TEST UNIT READY
                self.sense = SENSE_OK;
                Phase::Status(0)
            }
            0x25 => {
                // READ CAPACITY(10): last LBA, block length.
                let last = self.dev.blocks().saturating_sub(1);
                resp[0..4].copy_from_slice(&last.to_be_bytes());
                resp[4..8].copy_from_slice(&(BLOCK as u32).to_be_bytes());
                Phase::DataIn(8)
            }
            // VERIFY(10) and SYNCHRONIZE CACHE(10): a write is on the medium when it is reported
            0x2F | 0x35 => Phase::Status(0),
            _ => self.transfer(cbw),
        }
    }

    /// READ(10) / WRITE(10): range, transfer length and write permission checked.
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    fn transfer(&mut self, cbw: &Cbw) -> Phase {
        let cb = &cbw.cb;
        let (lba, n) = (be32(cb, 2), be16(cb, 7));
        if n == 0 {
            return Phase::Status(0);
        }
        if !range_ok(lba, n, self.dev.blocks()) {
            return self.fail(SENSE_LBA_OUT_OF_RANGE);
        }
        if n as u64 * BLOCK as u64 != cbw.data_len as u64 {
            return self.fail(SENSE_INVALID_FIELD);
        }
        if cb[0] == 0x28 {
            Phase::ReadBlocks { lba, n }
        } else if !self.dev.writable() {
            self.fail(SENSE_WRITE_PROTECTED)
        } else {
            Phase::WriteBlocks { lba, n }
        }
    }

    /// One block of a [`Phase::ReadBlocks`] (bounds re-checked).
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    pub fn read_block(&mut self, lba: u32, buf: &mut [u8; BLOCK]) -> bool {
        if !range_ok(lba, 1, self.dev.blocks()) || !self.dev.read(lba, buf) {
            self.sense = SENSE_MEDIUM_ERROR;
            return false;
        }
        true
    }

    /// One block of a [`Phase::WriteBlocks`] (bounds and write permission re-checked).
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222, REQ-SDK-214
    pub fn write_block(&mut self, lba: u32, buf: &[u8; BLOCK]) -> bool {
        if !self.dev.writable() {
            self.sense = SENSE_WRITE_PROTECTED;
            return false;
        }
        if !range_ok(lba, 1, self.dev.blocks()) || !self.dev.write(lba, buf) {
            self.sense = SENSE_MEDIUM_ERROR;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ram(Vec<[u8; BLOCK]>, bool);
    impl BlockDevice for Ram {
        fn blocks(&self) -> u32 {
            self.0.len() as u32
        }
        fn read(&mut self, lba: u32, buf: &mut [u8; BLOCK]) -> bool {
            *buf = self.0[lba as usize];
            true
        }
        fn write(&mut self, lba: u32, buf: &[u8; BLOCK]) -> bool {
            self.0[lba as usize] = *buf;
            true
        }
        fn writable(&self) -> bool {
            self.1
        }
    }

    /// The data stage of a command: direction and length.
    #[derive(Clone, Copy)]
    enum Data {
        In(u32),
        Out(u32),
    }

    fn cbw(tag: u32, data: Data, cb: &[u8]) -> Cbw {
        let (len, flags) = match data {
            Data::In(n) => (n, 0x80),
            Data::Out(n) => (n, 0),
        };
        let mut b = [0u8; 31];
        b[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        b[4..8].copy_from_slice(&tag.to_le_bytes());
        b[8..12].copy_from_slice(&len.to_le_bytes());
        b[12] = flags;
        b[14] = cb.len() as u8;
        b[15..15 + cb.len()].copy_from_slice(cb);
        Cbw::parse(&b).unwrap()
    }

    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    #[test]
    fn capacity_read_write_bounds() {
        let mut lun = Lun::new(Ram(vec![[0; BLOCK]; 16], true));
        let mut r = [0u8; 64];
        assert_eq!(
            lun.command(
                &cbw(1, Data::In(8), &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                &mut r
            ),
            Phase::DataIn(8)
        );
        assert_eq!(&r[..8], &[0, 0, 0, 15, 0, 0, 2, 0]);
        let w = cbw(2, Data::Out(1024), &[0x2A, 0, 0, 0, 0, 14, 0, 0, 2, 0]);
        assert_eq!(
            lun.command(&w, &mut r),
            Phase::WriteBlocks { lba: 14, n: 2 }
        );
        let over = cbw(3, Data::Out(1024), &[0x2A, 0, 0, 0, 0, 15, 0, 0, 2, 0]);
        assert_eq!(lun.command(&over, &mut r), Phase::Status(1));
        assert_eq!(lun.sense, SENSE_LBA_OUT_OF_RANGE);
        let wrap = cbw(
            4,
            Data::In(512 * 2),
            &[0x28, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 2, 0],
        );
        assert_eq!(lun.command(&wrap, &mut r), Phase::Status(1));
        for op in [0x2F, 0x35] {
            // VERIFY(10), SYNCHRONIZE CACHE(10)
            let c = cbw(5, Data::Out(0), &[op, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(lun.command(&c, &mut r), Phase::Status(0));
        }
        assert!(!lun.write_block(16, &[1; BLOCK]));
        assert!(lun.write_block(15, &[1; BLOCK]));
        let mut b = [0u8; BLOCK];
        assert!(lun.read_block(15, &mut b));
        assert_eq!(b[0], 1);
        assert_eq!(csw(7, 0, 0)[..8], [0x55, 0x53, 0x42, 0x53, 7, 0, 0, 0]);
    }

    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-223
    #[test]
    fn read_only_inquiry_eject() {
        let mut lun = Lun::new(Ram(vec![[0; BLOCK]; 4], false));
        let mut r = [0u8; 64];
        let w = cbw(1, Data::Out(512), &[0x2A, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
        assert_eq!(lun.command(&w, &mut r), Phase::Status(1));
        assert_eq!(lun.sense, SENSE_WRITE_PROTECTED);
        assert_eq!(
            lun.command(&cbw(2, Data::In(36), &[0x12, 0, 0, 0, 36, 0]), &mut r),
            Phase::DataIn(36)
        );
        assert_eq!(r[1], 0x80);
        lun.command(&cbw(3, Data::Out(0), &[0x1B, 0, 0, 0, 0x02, 0]), &mut r);
        assert!(lun.ejected);
        assert_eq!(
            lun.command(&cbw(4, Data::Out(0), &[0x00, 0, 0, 0, 0, 0]), &mut r),
            Phase::Status(1)
        );
        assert_eq!(
            lun.command(&cbw(5, Data::Out(0), &[0xFF, 0, 0, 0, 0, 0]), &mut r),
            Phase::Status(1)
        );
    }
}
