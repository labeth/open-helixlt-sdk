// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
//! Generator: reads `table/adsp2146x.toml` and renders the C/assembler header, the assembler
//! include and the Rust constants. Shared by the `gen` binary and the up-to-date test.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Deserialize)]
pub struct Table {
    pub meta: Meta,
    #[serde(rename = "reg")]
    pub regs: Vec<Reg>,
    #[serde(rename = "fieldset")]
    pub fieldsets: Vec<FieldSet>,
    #[serde(rename = "sysreg")]
    pub sysregs: Vec<FieldSet>,
    #[serde(rename = "sru_group")]
    pub sru_groups: Vec<SruGroup>,
    pub irq_sources: Vec<IrqSources>,
    pub core_vectors: Vec<CoreVectors>,
}

#[derive(Deserialize)]
pub struct Meta {
    pub source: String,
}

#[derive(Deserialize)]
pub struct Reg {
    pub name: String,
    pub addr: u32,
    pub reset: String,
    pub group: String,
    pub desc: String,
    pub cite: String,
    #[serde(default)]
    pub erratum: Option<String>,
}

#[derive(Deserialize)]
pub struct FieldSet {
    pub id: String,
    pub regs: Vec<String>,
    pub cite: String,
    #[serde(default)]
    pub access: String,
    pub fields: Vec<Field>,
}

#[derive(Deserialize)]
pub struct Field {
    pub name: String,
    pub lsb: u32,
    pub width: u32,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub desc: String,
}

#[derive(Deserialize)]
pub struct SruGroup {
    pub group: String,
    pub prefix: String,
    pub cite: String,
    pub codes: Vec<Code>,
}

#[derive(Deserialize)]
pub struct Code {
    pub name: String,
    pub code: u32,
}

#[derive(Deserialize)]
pub struct IrqSources {
    pub cite: String,
    pub sources: Vec<IrqSource>,
}

#[derive(Deserialize)]
pub struct IrqSource {
    pub name: String,
    pub code: u32,
    pub default: String,
}

#[derive(Deserialize)]
pub struct CoreVectors {
    pub cite: String,
    pub vectors: Vec<Vector>,
}

#[derive(Deserialize)]
pub struct Vector {
    pub name: String,
    pub number: u32,
    pub latch: String,
    pub bit: i32,
}

// TRLC-LINKS: REQ-SDK-003
pub fn load(text: &str) -> Result<Table, String> {
    let t: Table = toml::from_str(text).map_err(|e| e.to_string())?;
    validate(&t)?;
    Ok(t)
}

/// Parse a reset value; `None` when the manual gives none or "hardware dependent".
// TRLC-LINKS: REQ-SDK-003
pub fn reset_value(s: &str) -> Option<u32> {
    let s = s.replace(' ', "");
    if let Some(h) = s.strip_prefix("0x") {
        u32::from_str_radix(h, 16).ok()
    } else {
        s.parse().ok()
    }
}

// TRLC-LINKS: REQ-SDK-003
fn mask(lsb: u32, width: u32) -> u32 {
    (((1u64 << width) - 1) << lsb) as u32
}

/// Checks the table: unique names, fields inside 32 bits and not overlapping, fieldsets naming
/// existing registers, no two generated symbols with the same name.
// TRLC-LINKS: REQ-SDK-003
pub fn validate(t: &Table) -> Result<(), String> {
    let regs = unique_regs(t)?;
    for fs in t.fieldsets.iter().chain(&t.sysregs) {
        check_fields(fs)?;
    }
    for fs in &t.fieldsets {
        check_regs_exist(fs, &regs)?;
    }
    check_unique_symbols(t)
}

/// Register name → address; an error on the first repeated name.
// TRLC-LINKS: REQ-SDK-003
fn unique_regs(t: &Table) -> Result<BTreeMap<&str, u32>, String> {
    let mut regs = BTreeMap::new();
    for r in &t.regs {
        if regs.insert(r.name.as_str(), r.addr).is_some() {
            return Err(format!("register {} twice", r.name));
        }
    }
    Ok(regs)
}

/// Every field of `fs` inside 32 bits and not overlapping an earlier one.
// TRLC-LINKS: REQ-SDK-003
fn check_fields(fs: &FieldSet) -> Result<(), String> {
    let mut used = 0u32;
    for f in &fs.fields {
        if f.width == 0 || f.lsb + f.width > 32 {
            return Err(format!("{}.{}: outside 32 bits", fs.id, f.name));
        }
        let m = mask(f.lsb, f.width);
        if used & m != 0 {
            return Err(format!("{}.{}: overlaps", fs.id, f.name));
        }
        used |= m;
    }
    Ok(())
}

/// Every register `fs` names exists in the table.
// TRLC-LINKS: REQ-SDK-003
fn check_regs_exist(fs: &FieldSet, regs: &BTreeMap<&str, u32>) -> Result<(), String> {
    match fs.regs.iter().find(|r| !regs.contains_key(r.as_str())) {
        Some(r) => Err(format!("fieldset {}: no register {r}", fs.id)),
        None => Ok(()),
    }
}

/// No generated symbol name appears twice.
// TRLC-LINKS: REQ-SDK-003
fn check_unique_symbols(t: &Table) -> Result<(), String> {
    let mut syms = std::collections::BTreeSet::new();
    for (name, _, _) in symbols(t) {
        if !syms.insert(name.clone()) {
            return Err(format!("symbol {name} generated twice"));
        }
    }
    Ok(())
}

/// Symbol category.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Reg,
    Field,
    Code,
}

/// Every integer symbol the generator emits, in output order: (name, value).
// TRLC-LINKS: REQ-SDK-003
pub fn symbols(t: &Table) -> Vec<(String, u32, Kind)> {
    let mut v: Vec<_> = t
        .regs
        .iter()
        .map(|r| (r.name.clone(), r.addr, Kind::Reg))
        .collect();
    for fs in t.fieldsets.iter().chain(&t.sysregs) {
        push_field_symbols(&mut v, fs);
    }
    v.extend(t.sru_groups.iter().flat_map(|g| {
        g.codes
            .iter()
            .map(move |c| (format!("{}_{}", g.prefix, c.name), c.code, Kind::Code))
    }));
    v.extend(t.irq_sources.iter().flat_map(|s| {
        s.sources
            .iter()
            .map(|x| (format!("PICR_SRC_{}", x.name), x.code, Kind::Code))
    }));
    v.extend(t.core_vectors.iter().flat_map(|s| {
        s.vectors
            .iter()
            .map(|x| (format!("IVN_{}", x.name), x.number, Kind::Code))
    }));
    v
}

/// Mask, shift and (multi-bit fields) width symbols of every field name and alias in `fs`.
// TRLC-LINKS: REQ-SDK-003
fn push_field_symbols(v: &mut Vec<(String, u32, Kind)>, fs: &FieldSet) {
    for f in &fs.fields {
        for n in std::iter::once(&f.name).chain(&f.aliases) {
            push_field(v, format!("{}_{}", fs.id, n), f);
        }
    }
}

/// The symbols of one field under the name `base`.
// TRLC-LINKS: REQ-SDK-003
fn push_field(v: &mut Vec<(String, u32, Kind)>, base: String, f: &Field) {
    v.push((base.clone(), mask(f.lsb, f.width), Kind::Field));
    v.push((format!("{base}_SHIFT"), f.lsb, Kind::Field));
    if f.width > 1 {
        v.push((format!("{base}_WIDTH"), f.width, Kind::Field));
    }
}

const BANNER: &str = "Generated by `cargo run -p adsp2146x-defs --features gen --bin gen` from \
table/adsp2146x.toml. Do not edit.";

/// `include/adsp2146x.h`: usable from sharc-cc and sharc-as (both preprocess it).
// TRLC-LINKS: REQ-SDK-003
pub fn render_h(t: &Table) -> String {
    let mut o = String::new();
    h_preamble(&mut o, t);
    h_regs(&mut o, t);
    o.push_str("\n/* ---- bit fields ---- */\n");
    for fs in t.fieldsets.iter().chain(&t.sysregs) {
        h_fieldset(&mut o, fs);
    }
    h_sru_codes(&mut o, t);
    h_irq_sources(&mut o, t);
    h_core_vectors(&mut o, t);
    h_c_access(&mut o, t);
    o
}

/// Banner comment, include guard and the register section heading.
// TRLC-LINKS: REQ-SDK-003
fn h_preamble(o: &mut String, t: &Table) {
    let _ = writeln!(o, "/* ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS");
    let _ = writeln!(o, " * ADSP-2146x register definitions. {BANNER}");
    let _ = writeln!(
        o,
        " * Source: {}; SHARC Processor Programming Reference rev 2.4.",
        t.meta.source
    );
    let _ = writeln!(
        o,
        " * Fields: REG_FIELD is the mask, REG_FIELD_SHIFT the lsb, REG_FIELD_WIDTH the width"
    );
    let _ = writeln!(
        o,
        " * (multi-bit fields). SRU_<group>_SRC_* are SRU source codes, PICR_SRC_* PICR source"
    );
    let _ = writeln!(
        o,
        " * codes, IVN_* core interrupt vector numbers (vector address = IVT base + 4 * IVN). */"
    );
    o.push_str("#ifndef ADSP2146X_DEFS_H\n#define ADSP2146X_DEFS_H\n\n");
    o.push_str("/* ---- memory-mapped IOP registers (address, HWR appendix B) ---- */\n");
}

/// One `#define` per register address, with a comment line at each new group.
// TRLC-LINKS: REQ-SDK-003
fn h_regs(o: &mut String, t: &Table) {
    let mut group = "";
    for r in &t.regs {
        if r.group != group {
            group = &r.group;
            let _ = writeln!(o, "/* {group} */");
        }
        let fix = if r.erratum.is_some() {
            "; address corrected, see table erratum"
        } else {
            ""
        };
        let _ = writeln!(
            o,
            "#define {:<24} 0x{:05X} /* {}; reset {}; {}{fix} */",
            r.name,
            r.addr,
            esc(&r.desc),
            nz(&r.reset),
            r.cite
        );
    }
}

/// A field set's comment line and the mask/shift/width defines of every field name and alias.
// TRLC-LINKS: REQ-SDK-003
fn h_fieldset(o: &mut String, fs: &FieldSet) {
    let acc = if fs.access.is_empty() {
        String::new()
    } else {
        format!(", {}", fs.access)
    };
    let _ = writeln!(
        o,
        "/* {} ({}): {}{acc} */",
        fs.id,
        fs.regs.join(", "),
        fs.cite
    );
    for f in &fs.fields {
        for n in std::iter::once(&f.name).chain(&f.aliases) {
            h_field(o, &format!("{}_{}", fs.id, n), f);
        }
    }
}

/// The defines of one field under the symbol name `base`.
// TRLC-LINKS: REQ-SDK-003
fn h_field(o: &mut String, base: &str, f: &Field) {
    let d = if f.desc.is_empty() {
        String::new()
    } else {
        format!(" /* {} */", esc(&f.desc))
    };
    let _ = writeln!(o, "#define {:<32} 0x{:08X}{d}", base, mask(f.lsb, f.width));
    let _ = writeln!(o, "#define {:<32} {}", format!("{base}_SHIFT"), f.lsb);
    if f.width > 1 {
        let _ = writeln!(o, "#define {:<32} {}", format!("{base}_WIDTH"), f.width);
    }
}

/// SRU source code defines, one comment line per group.
// TRLC-LINKS: REQ-SDK-003
fn h_sru_codes(o: &mut String, t: &Table) {
    o.push_str("\n/* ---- SRU source codes ---- */\n");
    for g in &t.sru_groups {
        let _ = writeln!(o, "/* group {}: {} */", g.group, g.cite);
        for c in &g.codes {
            let _ = writeln!(
                o,
                "#define {:<40} 0x{:02X}",
                format!("{}_{}", g.prefix, c.name),
                c.code
            );
        }
    }
}

/// PICR interrupt source code defines.
// TRLC-LINKS: REQ-SDK-003
fn h_irq_sources(o: &mut String, t: &Table) {
    for s in &t.irq_sources {
        let _ = writeln!(
            o,
            "\n/* ---- PICR interrupt source codes: {} ---- */",
            s.cite
        );
        for x in &s.sources {
            h_irq_source(o, x);
        }
    }
}

/// One PICR source code define, with its default assignment when the table gives one.
// TRLC-LINKS: REQ-SDK-003
fn h_irq_source(o: &mut String, x: &IrqSource) {
    let d = if x.default.is_empty() {
        String::new()
    } else {
        format!(" /* default {} */", x.default)
    };
    let _ = writeln!(
        o,
        "#define {:<32} 0x{:02X}{d}",
        format!("PICR_SRC_{}", x.name),
        x.code
    );
}

/// Core interrupt vector number defines.
// TRLC-LINKS: REQ-SDK-003
fn h_core_vectors(o: &mut String, t: &Table) {
    for s in &t.core_vectors {
        let _ = writeln!(
            o,
            "\n/* ---- core interrupt vector numbers: {} ---- */",
            s.cite
        );
        for x in &s.vectors {
            let _ = writeln!(
                o,
                "#define {:<16} {:<3} /* latch {} bit {} */",
                format!("IVN_{}", x.name),
                x.number,
                x.latch,
                x.bit
            );
        }
    }
}

/// The C-only volatile pointer defines, the field helper macro and the include guard end.
// TRLC-LINKS: REQ-SDK-003
fn h_c_access(o: &mut String, t: &Table) {
    o.push_str("\n#ifndef __ASSEMBLER__\n/* C access: one volatile 32-bit DM access per use. */\n");
    for r in &t.regs {
        let _ = writeln!(
            o,
            "#define p{:<23} ((volatile unsigned int *)0x{:05X})",
            r.name, r.addr
        );
    }
    o.push_str(
        "#define ADSP_FIELD_VAL(mask, shift, v) (((unsigned int)(v) << (shift)) & (mask))\n",
    );
    o.push_str("#endif /* __ASSEMBLER__ */\n\n#endif /* ADSP2146X_DEFS_H */\n");
}

/// `include/adsp2146x.inc`: `.equ` form for assemblers without a preprocessor pass.
// TRLC-LINKS: REQ-SDK-003
pub fn render_inc(t: &Table) -> String {
    let mut o =
        format!("// ADSP-2146x register definitions. {BANNER}\n// Same symbols as adsp2146x.h.\n");
    for (n, v, _) in symbols(t) {
        let _ = writeln!(o, ".equ {n}, 0x{v:X}");
    }
    o
}

/// `src/generated.rs`: Rust constants and the table as static data.
// TRLC-LINKS: REQ-SDK-003
pub fn render_rs(t: &Table) -> String {
    let mut o = format!("// {BANNER}\n// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS\n// Names are the manuals' mnemonics, kept verbatim.\n#![allow(non_upper_case_globals)]\n\n");
    rs_consts(&mut o, t);
    rs_regs_static(&mut o, t);
    rs_fieldsets_static(&mut o, t);
    o
}

/// The `reg`, `field` and `code` constant modules.
// TRLC-LINKS: REQ-SDK-003
fn rs_consts(o: &mut String, t: &Table) {
    o.push_str("/// Memory-mapped IOP register addresses (HWR appendix B).\npub mod reg {\n");
    for r in &t.regs {
        let _ = writeln!(
            o,
            "    /// {} ({})\n    pub const {}: u32 = 0x{:05X};",
            esc(&r.desc),
            r.cite,
            r.name,
            r.addr
        );
    }
    o.push_str("}\n\n/// Bit-field masks (`REG_FIELD`), shifts (`_SHIFT`) and widths (`_WIDTH`).\npub mod field {\n");
    for (n, v, _) in symbols(t).into_iter().filter(|s| s.2 == Kind::Field) {
        let _ = writeln!(o, "    pub const {n}: u32 = 0x{v:X};");
    }
    o.push_str(
        "}\n\n/// SRU source codes, PICR source codes and core vector numbers.\npub mod code {\n",
    );
    for (n, v, _) in symbols(t).into_iter().filter(|s| s.2 == Kind::Code) {
        let _ = writeln!(o, "    pub const {n}: u32 = 0x{v:X};");
    }
}

/// The `REGS` static: every register with its reset value.
// TRLC-LINKS: REQ-SDK-003
fn rs_regs_static(o: &mut String, t: &Table) {
    o.push_str(
        "}\n\n/// Every register with its reset value (`None`: not given or hardware dependent).\n",
    );
    o.push_str("pub static REGS: &[crate::RegInfo] = &[\n");
    for r in &t.regs {
        let reset = match reset_value(&r.reset) {
            Some(v) => format!("Some(0x{v:X})"),
            None => "None".into(),
        };
        let _ = writeln!(
            o,
            "    crate::RegInfo {{ name: \"{}\", addr: 0x{:05X}, reset: {reset}, desc: \"{}\", cite: \"{}\" }},",
            r.name,
            r.addr,
            esc(&r.desc),
            r.cite
        );
    }
}

/// The `FIELDSETS` static: every field set with its registers and fields.
// TRLC-LINKS: REQ-SDK-003
fn rs_fieldsets_static(o: &mut String, t: &Table) {
    o.push_str("];\n\n/// Every field set: (id, registers, cite, fields (name, lsb, width)).\n");
    o.push_str("pub static FIELDSETS: &[crate::FieldSetInfo] = &[\n");
    for fs in t.fieldsets.iter().chain(&t.sysregs) {
        let regs: Vec<String> = fs.regs.iter().map(|r| format!("\"{r}\"")).collect();
        let fields: Vec<String> = fs
            .fields
            .iter()
            .map(|f| format!("(\"{}\", {}, {})", f.name, f.lsb, f.width))
            .collect();
        let _ = writeln!(
            o,
            "    crate::FieldSetInfo {{ id: \"{}\", regs: &[{}], cite: \"{}\", fields: &[{}] }},",
            fs.id,
            regs.join(", "),
            fs.cite,
            fields.join(", ")
        );
    }
    o.push_str("];\n");
}

// TRLC-LINKS: REQ-SDK-003
fn nz(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

// TRLC-LINKS: REQ-SDK-003
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("*/", "* /")
}
