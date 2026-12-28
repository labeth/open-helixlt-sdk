// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Fixed eMMC partition map of the firmware records (spec 09 §2.1).

/// Sector size in bytes (spec 09 §1).
pub const SECTOR: u64 = 512;

/// One record partition: a header sector followed by the data area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    pub record: u32,
    /// Record kind the partition holds (spec 01 §5).
    pub kind: u32,
    pub header_lba: u64,
    pub data_lba: u64,
    /// Data capacity in sectors; a partition is valid only if `size <= capacity * 512`
    /// (spec 09 §2.1).
    pub capacity: u64,
    /// Sectors the maker's firmware reads from the data area regardless of the image size,
    /// if more than the capacity (spec 09 §2.1: record 9 is read as 0x8000 sectors).
    pub read_extent: Option<u64>,
}

impl Partition {
    /// The longest image that may be put here: it ends before the next area. The listed capacity of
    /// record 12 reaches the header of record 11, that of record 14 auxiliary volume A (spec 09
    /// §2.1).
    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-529
    pub fn max_image_bytes(&self) -> u64 {
        let next = MAP.iter().map(|p| p.header_lba).chain([AUX_A_FIRST]);
        let next = next.filter(|&lba| lba > self.header_lba);
        let room = next
            .min()
            .map_or(self.capacity, |lba| lba.saturating_sub(self.data_lba));
        self.capacity.min(room).saturating_mul(SECTOR)
    }

    /// The listed capacity in bytes, by which the unit judges a stored header (spec 09 §2.1).
    // TRLC-LINKS: REQ-SDK-042
    pub fn listed_bytes(&self) -> u64 {
        self.capacity * SECTOR
    }

    /// Sectors from the data LBA that firmware may touch.
    // TRLC-LINKS: REQ-SDK-042
    pub fn extent(&self) -> u64 {
        self.read_extent.unwrap_or(self.capacity).max(self.capacity)
    }
}

/// A data partition (kind 6, read exactly to its capacity); see [`Partition::kind`] and
/// [`Partition::read_to`] for the others.
// TRLC-LINKS: REQ-SDK-042
const fn p(record: u32, header_lba: u64, capacity: u64) -> Partition {
    Partition {
        record,
        kind: 6,
        header_lba,
        data_lba: header_lba + 1,
        capacity,
        read_extent: None,
    }
}

impl Partition {
    /// The same partition holding record kind `kind`.
    // TRLC-LINKS: REQ-SDK-042
    const fn kind(self, kind: u32) -> Partition {
        Partition { kind, ..self }
    }

    /// The same partition, read as `extent` sectors regardless of the image size.
    // TRLC-LINKS: REQ-SDK-042
    const fn read_to(self, extent: u64) -> Partition {
        Partition {
            read_extent: Some(extent),
            ..self
        }
    }
}

/// The map in eMMC order (spec 09 §2.1).
pub const MAP: [Partition; 16] = [
    p(0, 0x000000, 0x4001).kind(2),
    p(1, 0x004003, 0x4001).kind(3),
    p(2, 0x008006, 0x0400),
    p(3, 0x008809, 0x0080),
    p(4, 0x00890C, 0x0800),
    p(5, 0x00910F, 0x7BF8),
    p(8, 0x0130E8, 0x0080),
    p(9, 0x01327B, 0x6000).read_to(0x8000),
    p(6, 0x01CFBC, 0x0020),
    p(7, 0x01CFFD, 0x0040),
    p(10, 0x11F5C8, 0x1202),
    p(13, 0x1207CB, 0x00A0),
    p(12, 0x12086C, 0x00A0),
    p(11, 0x12090C, 0x80400),
    p(14, 0x1A134D, 0x80400),
    p(15, 0x2A3C06, 0x113A00),
];

/// First sector of the user-data volumes (spec 09 §2.2); the update path must never write
/// at or above it except inside a record partition.
pub const USER_DATA_FIRST: u64 = 0x01DA80;

/// First sector of auxiliary volume A (spec 09 §2.2).
pub const AUX_A_FIRST: u64 = 0x22_174A;

// TRLC-LINKS: REQ-SDK-042
pub fn for_record(index: u32) -> Option<&'static Partition> {
    MAP.iter().find(|p| p.record == index)
}

/// Sectors an image of `bytes` bytes occupies in the data area.
// TRLC-LINKS: REQ-SDK-042
pub fn sectors_for(bytes: u64) -> u64 {
    bytes.div_ceil(SECTOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn every_record_once() {
        let mut r: Vec<u32> = MAP.iter().map(|p| p.record).collect();
        r.sort_unstable();
        assert_eq!(r, (0..16).collect::<Vec<_>>());
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn data_areas_do_not_collide_with_headers() {
        // Spec 09 §2.1 notes record 12's listed data area reaches record 11's header, while
        // the image itself is short; check with the 3.80.0 size (0x6d54 bytes) there and the
        // full capacity / read extent everywhere else.
        let mut s = MAP.to_vec();
        s.sort_by_key(|p| p.header_lba);
        for w in s.windows(2) {
            let (a, b) = (w[0], w[1]);
            let used = if a.record == 12 {
                sectors_for(0x6d54)
            } else {
                a.extent()
            };
            assert!(
                a.data_lba + used <= b.header_lba,
                "record {} data reaches record {} header",
                a.record,
                b.record
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-529
    #[test]
    fn no_image_reaches_the_next_area() {
        for p in &MAP {
            let end = p.data_lba + p.max_image_bytes() / SECTOR;
            let mut starts = MAP.iter().map(|q| q.header_lba).chain([AUX_A_FIRST]);
            assert!(!starts.any(|s| p.header_lba < s && s < end), "{p:x?}");
        }
        let room = |r| for_record(r).unwrap().max_image_bytes() / SECTOR;
        assert_eq!((room(12), room(14), room(13)), (0x9F, 0x803FC, 0xA0));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn record9_read_extent_stays_in_gap() {
        let r9 = for_record(9).unwrap();
        assert_eq!(r9.data_lba + r9.extent(), 0x1B27C);
        assert!(r9.data_lba + r9.extent() <= for_record(6).unwrap().header_lba);
    }
}
