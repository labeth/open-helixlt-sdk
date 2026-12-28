// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
//! The generated files match the table, and table values match the manuals.
#[path = "../gen/mod.rs"]
#[allow(dead_code)]
mod gen;

use adsp2146x_defs::{code, field, find_reg, reg, FIELDSETS, REGS};
use std::path::Path;

fn table() -> gen::Table {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    gen::load(&std::fs::read_to_string(dir.join("table/adsp2146x.toml")).unwrap()).unwrap()
}

// TRLC-LINKS: REQ-SDK-003
#[test]
fn generated_files_are_up_to_date() {
    let t = table();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (rel, want) in [
        ("include/adsp2146x.h", gen::render_h(&t)),
        ("include/adsp2146x.inc", gen::render_inc(&t)),
        ("src/generated.rs", gen::render_rs(&t)),
    ] {
        let have = std::fs::read_to_string(dir.join(rel)).unwrap();
        assert!(
            have == want,
            "{rel} is stale: run `cargo run -p adsp2146x-defs --features gen --bin gen`"
        );
    }
}

/// Each `(generated value, manual value, symbol)` must agree.
fn check(pairs: &[(u32, u32, &str)]) {
    for &(have, want, what) in pairs {
        assert_eq!(have, want, "{what}");
    }
}

/// Each `(register, reset value from the manual)` must agree with `REGS`.
fn check_resets(pairs: &[(&str, u32)]) {
    for &(name, want) in pairs {
        assert_eq!(find_reg(name).unwrap().reset, Some(want), "{name}");
    }
}

// TRLC-LINKS: REQ-SDK-003
#[test]
fn spot_checks_against_the_manuals() {
    check_resets(&[
        // HWR p. B-12: SPI registers.
        ("SPICTL", 0x400),
        ("SPIFLG", 0xF80),
        // HWR p. B-1: power management and system control.
        ("EPCTL", 0xF0),
        // HWR p. B-17: PICR0 reset.
        ("PICR0", 0x0A41_8820),
    ]);
    check(&[
        // HWR p. B-12: SPI registers.
        (reg::SPICTL, 0x1000, "SPICTL"),
        (reg::SPIFLG, 0x1001, "SPIFLG"),
        (reg::SPISTAT, 0x1002, "SPISTAT"),
        (reg::TXSPI, 0x1003, "TXSPI"),
        (reg::RXSPI, 0x1004, "RXSPI"),
        (reg::SPIBAUD, 0x1005, "SPIBAUD"),
        (reg::IISPI, 0x1080, "IISPI"),
        (reg::IMSPI, 0x1081, "IMSPI"),
        (reg::CSPI, 0x1082, "CSPI"),
        (reg::SPIDMAC, 0x1084, "SPIDMAC"),
        (reg::SPICTLB, 0x2800, "SPICTLB"),
        // HWR p. B-1: power management and system control.
        (reg::PMCTL, 0x2000, "PMCTL"),
        (reg::SYSCTL, 0x30024, "SYSCTL"),
        (reg::EPCTL, 0x1801, "EPCTL"),
        // HWR p. B-4/B-5: SPORT 0.
        (reg::SPCTL0, 0xC00, "SPCTL0"),
        (reg::DIV0, 0xC02, "DIV0"),
        (reg::TXSP0A, 0xC60, "TXSP0A"),
        (reg::RXSP0A, 0xC61, "RXSP0A"),
        // HWR p. B-17: PICR0.
        (reg::PICR0, 0x2200, "PICR0"),
    ]);
}

// TRLC-LINKS: REQ-SDK-003
#[test]
fn field_spot_checks_against_the_manuals() {
    check(&[
        // HWR Table A-115: SPICTL bits.
        (field::SPICTL_TIMOD, 0x3, "SPICTL_TIMOD"),
        (field::SPICTL_WL, 0x180, "SPICTL_WL"),
        (field::SPICTL_MSBF, 1 << 9, "SPICTL_MSBF"),
        (field::SPICTL_CPHASE, 1 << 10, "SPICTL_CPHASE"),
        (field::SPICTL_CLKPL, 1 << 11, "SPICTL_CLKPL"),
        (field::SPICTL_SPIMS, 1 << 12, "SPICTL_SPIMS"),
        (field::SPICTL_SPIEN, 1 << 14, "SPICTL_SPIEN"),
        // HWR Table A-84: SPCTLx.
        (field::SPCTL_SPEN_A, 1, "SPCTL_SPEN_A"),
        (field::SPCTL_SLEN, 0x1F << 4, "SPCTL_SLEN"),
        (field::SPCTL_SPTRAN, 1 << 25, "SPCTL_SPTRAN"),
        // HWR Figures A-61, A-67, A-74, A-86: SRU destination fields.
        (
            field::SRU_CLK0_SPORT1_CLK_I_SHIFT,
            5,
            "SRU_CLK0_SPORT1_CLK_I_SHIFT",
        ),
        (field::SRU_DAT0_SPORT0_DA_I, 0x3F, "SRU_DAT0_SPORT0_DA_I"),
        (field::SRU_FS0_SPORT0_FS_I, 0x1F, "SRU_FS0_SPORT0_FS_I"),
        (
            field::SRU_PIN0_DAI_PB02_I_SHIFT,
            7,
            "SRU_PIN0_DAI_PB02_I_SHIFT",
        ),
        (
            field::SRU_PBEN0_PBEN03_I_SHIFT,
            12,
            "SRU_PBEN0_PBEN03_I_SHIFT",
        ),
    ]);
}

// TRLC-LINKS: REQ-SDK-003
#[test]
fn code_spot_checks_against_the_manuals() {
    check(&[
        // HWR Tables A-76 to A-81: SRU source codes.
        (
            code::SRU_CLK_SRC_SPORT0_CLK_O,
            0x14,
            "SRU_CLK_SRC_SPORT0_CLK_O",
        ),
        (
            code::SRU_DAT_SRC_SPORT1_DA_O,
            0x16,
            "SRU_DAT_SRC_SPORT1_DA_O",
        ),
        (
            code::SRU_PIN_SRC_SPORT1_DA_O,
            0x16,
            "SRU_PIN_SRC_SPORT1_DA_O",
        ),
        (code::SRU_PBEN_SRC_HIGH, 1, "SRU_PBEN_SRC_HIGH"),
        // HWR Table A-6, PGR Table B-2, PGR Tables A-12/A-13.
        (code::PICR_SRC_SPIHI, 1, "PICR_SRC_SPIHI"),
        (code::IVN_P1I, 12, "IVN_P1I"),
        (field::IRPTL_P1I, 1 << 12, "IRPTL_P1I"),
        (field::LIRPTL_P6I, 1, "LIRPTL_P6I"),
        (field::FLAGS_FLG0O, 1 << 1, "FLAGS_FLG0O"),
        (field::MODE1_BR8, 1, "MODE1_BR8"),
    ]);
}

// TRLC-LINKS: REQ-SDK-003
#[test]
fn tables_are_consistent() {
    assert_eq!(REGS.len(), table().regs.len());
    for fs in FIELDSETS {
        let mut used = 0u64;
        for &(n, lsb, w) in fs.fields {
            let m = ((1u64 << w) - 1) << lsb;
            assert_eq!(used & m, 0, "{}.{}", fs.id, n);
            assert!(lsb + w <= 32);
            used |= m;
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for r in REGS {
        assert!(seen.insert(r.name), "{} twice", r.name);
    }
}

/// FNV-1a over `NAME=ADDRESS` of every register, in the order of the names.
fn addresses_sum(t: &gen::Table) -> u64 {
    let pairs: std::collections::BTreeSet<String> = t
        .regs
        .iter()
        .map(|r| format!("{}={:#x}\n", r.name, r.addr))
        .collect();
    let bytes = pairs.iter().flat_map(|p| p.bytes());
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The addresses as they were when `addresses_match_manual_text_when_available` last ran with the text
/// of the manual (HWR 82-000469-01 rev 1.1). The text cannot be in the repository, so a run without it
/// can only see that nothing has changed since.
const COMPARED_WITH_THE_MANUAL: u64 = 0xa38e_fffa_241a_bf4a;

// TRLC-LINKS: REQ-SDK-003
#[test]
fn addresses_are_those_compared_with_the_manual() {
    assert_eq!(
        addresses_sum(&table()),
        COMPARED_WITH_THE_MANUAL,
        "an address or a name has changed: run this test file with ADSP_HWR_TXT (the manual as text), then \
         enter the new sum"
    );
}

/// With `ADSP_HWR_TXT` pointing at a text rendering of the HWR (`pdftotext -layout`), every
/// register address in the table must appear next to its name in appendix B (errata excepted).
// TRLC-LINKS: REQ-SDK-003
#[test]
fn addresses_match_manual_text_when_available() {
    let Ok(path) = std::env::var("ADSP_HWR_TXT") else {
        eprintln!("skipped: ADSP_HWR_TXT is not set; only the sum of the addresses is compared");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let t = table();
    let pairs: std::collections::BTreeSet<(String, String)> = text
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            Some((w.next()?.to_string(), w.next()?.to_ascii_uppercase()))
        })
        .collect();
    let missing: Vec<&str> = t
        .regs
        .iter()
        .filter(|r| r.erratum.is_none())
        .filter(|r| !pairs.contains(&(r.name.clone(), format!("0X{:X}", r.addr))))
        .map(|r| r.name.as_str())
        .collect();
    assert!(missing.is_empty(), "not found in manual text: {missing:?}");
}
