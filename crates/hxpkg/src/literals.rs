// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Interoperation literals: values the unit or its host software check, given verbatim.
//!
//! Every constant here is listed with its source in `docs/interop-literals.md`; add a row there
//! when adding one here.

/// IFF container id and form type (spec 01 §1).
pub const IFF_FORM: [u8; 4] = *b"FORM";
/// Form type of an update package (spec 01 §1).
pub const FORM_TYPE: [u8; 4] = *b"L6FF";
/// Chunk ids in the required order (spec 01 §1).
pub const CHUNK_HEAD: [u8; 4] = *b"HEAD";
pub const CHUNK_DINF: [u8; 4] = *b"dinf";
pub const CHUNK_DATA: [u8; 4] = *b"data";

/// `HEAD` body length and its four leading constant words (spec 01 §2).
pub const HEAD_LEN: usize = 52;
pub const HEAD_CONST: [u32; 4] = [0x0001_0000, 0x0201_0100, 0x0021_0004, 0x0000_0001];

/// `dinf` body length and its three leading constant words (spec 01 §1).
pub const DINF_LEN: usize = 16;
pub const DINF_CONST: [u32; 3] = [0x0000_0000, 0x0201_0100, 0x0000_0000];

/// Archive magic and the five header words after it (spec 01 §3).
pub const ARCHIVE_MAGIC: [u8; 4] = *b"L6IA";
pub const ARCHIVE_HEADER: [u32; 5] = [2, 1, 1, 0x40, 0x10];
pub const ARCHIVE_HEADER_LEN: usize = 0x18;

/// Record header length and its constant word at +0x0c (spec 01 §4).
pub const RECORD_HEADER_LEN: usize = 0x224;
pub const RECORD_WORD_0C: u32 = 4;

/// Storage header magic: first word of every partition header sector (spec 01 §4, spec 09 §2.1).
pub const STORAGE_MAGIC: u32 = 0x5611_2603;

/// Zero bytes between the 16-byte storage header and the image in a record header, and in the
/// partition header sector (spec 01 §4: 0x34..0x224).
pub const STORAGE_PAD: usize = 0x1f0;

/// Host image header magic and format (spec 02 §4.1, spec 01 §6).
pub const HOST_IMAGE_MAGIC: u32 = 0x230B_0C5E;
pub const HOST_IMAGE_FORMAT: u32 = 2;
/// Bytes of the host image header not covered by its CRC (spec 02 §4.1).
pub const HOST_IMAGE_HEADER_LEN: usize = 0x34;

/// Largest host image the unit's post-write image check accepts (spec 08 §7.4, cmd 9).
pub const HOST_IMAGE_MAX: usize = 4 << 20;

/// Panel image header magic and length (spec 06 §2.1).
pub const PANEL_IMAGE_MAGIC: u32 = 0x3132_3334;
pub const PANEL_IMAGE_HEADER_LEN: usize = 0x10;
/// Flash address of the panel MCU code-read-protection word, and the values that restrict
/// or disable its ROM bootloader (UM10562 / UM10470, "Code Read Protection").
pub const PANEL_CRP_ADDR: usize = 0x2FC;
pub const PANEL_CRP_VALUES: [(u32, &str); 4] = [
    (0x1234_5678, "CRP1"),
    (0x8765_4321, "CRP2"),
    (0x4321_8765, "CRP3"),
    (0x4E69_7370, "NO_ISP"),
];

/// Record kinds (spec 01 §5): host image, host image twin, plain data.
pub const KIND_HOST: u32 = 2;
pub const KIND_HOST_TWIN: u32 = 3;
pub const KIND_DATA: u32 = 6;
